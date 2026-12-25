//! Who may set and take off the protection of sheets. The engine holds the locks for everyone
//! (`sheetlocks.rs` in the core); this decides by role, and handles the optional password.
//!
//! The password exists for files that go to and come from other spreadsheets. It never stands in
//! for a role: a viewer cannot unprotect a sheet with it, and an owner does not need it. An
//! editor may take a sheet's protection off with it.

use std::collections::HashMap;
use std::sync::Mutex;

use alephgrid_core::{LockedSheet, SheetLocks, SheetPassword, Workbook};
use anyhow::Result;
use serde_json::Value;

use crate::auth::{bad_request, now_ms, refused, Cap, Principal, Space, SpaceRole};
use crate::state::Shared;

/// Longest password the file format takes.
const MAX_PASSWORD: usize = 255;
/// Wrong passwords one person may try on a workbook before a wait.
const TRIES: u32 = 5;
const WAIT_MS: u64 = 15 * 60 * 1000;

/// Wrong tries by person and workbook, since when.
#[allow(clippy::type_complexity)]
static WRONG: Mutex<Option<HashMap<(String, String), (u32, u64)>>> = Mutex::new(None);

fn keyed(state: &Shared, workbook: &str, password: &str) -> String {
    state.auth.store.hash(&format!("sheet:{workbook}:{password}"))
}

/// The locks an owner sets, with their password worked out and the people in them known to be
/// people this owner may name.
pub fn checked(state: &Shared, space: &Space, p: &Principal, workbook: &str, mut locks: SheetLocks, password: Option<String>) -> Result<SheetLocks> {
    locks.password = None;
    if let Some(text) = password {
        locks.has_password = false;
        if text.encode_utf16().count() > MAX_PASSWORD {
            return Err(bad_request(format!("a password takes at most {MAX_PASSWORD} characters")));
        }
        if !text.is_empty() {
            let mut salt = [0u8; 16];
            getrandom::fill(&mut salt).map_err(|e| anyhow::anyhow!("random source: {e}"))?;
            locks.password = Some(SheetPassword::new(&text, &salt, keyed(state, workbook, &text)));
        }
    }
    if locks.editable.iter().any(|e| !e.people.is_empty()) {
        let known = crate::integrations::mentions::people(state, space, p)?;
        for e in &mut locks.editable {
            for who in &mut e.people {
                *who = who.strip_prefix("user:").unwrap_or(who).to_string();
                if !known.iter().any(|k| k.id.strip_prefix("user:") == Some(who)) {
                    return Err(bad_request("someone named here cannot open this workbook"));
                }
            }
        }
    }
    Ok(locks)
}

/// Refuse who may not take the protection off: anyone but an owner, or an editor with the password.
#[allow(clippy::too_many_arguments)]
pub fn expect_may_unprotect(wb: &Workbook, state: &Shared, space: &Space, role: SpaceRole, actor: &str, workbook: &str, sheet: u32, password: Option<&str>) -> Result<()> {
    if space.allows(role, Cap::ManageSpace) {
        return Ok(());
    }
    if role.allows(Cap::Edit) && !wb.sheet_locks(sheet)?.sheet {
        return Err(bad_request("this sheet is not protected"));
    }
    let Some(text) = password.filter(|_| role.allows(Cap::Edit) && wb.sheet_locks(sheet).is_ok_and(|l| l.password.is_some())) else {
        return Err(refused("an owner of the workbook can unprotect this sheet, or an editor who knows its password if it has one"));
    };
    let key = (actor.to_string(), workbook.to_string());
    let t = now_ms();
    {
        let mut held = WRONG.lock().unwrap_or_else(|e| e.into_inner());
        let tries = held.get_or_insert_with(HashMap::new);
        tries.retain(|_, (_, since)| since.saturating_add(WAIT_MS) > t);
        if tries.get(&key).is_some_and(|(n, _)| *n >= TRIES) {
            return Err(refused("too many wrong passwords: try again in 15 minutes, or ask an owner"));
        }
    }
    if text.encode_utf16().count() <= MAX_PASSWORD && wb.sheet_password_opens(sheet, text, &keyed(state, workbook, text))? {
        return Ok(());
    }
    let mut held = WRONG.lock().unwrap_or_else(|e| e.into_inner());
    held.get_or_insert_with(HashMap::new).entry(key).or_insert((0, t)).0 += 1;
    Err(refused("this is not the password of the sheet"))
}

/// The locks as `actor` may see them: only an owner sees whom a range is open to.
pub fn locks_for(mut sheets: Vec<LockedSheet>, role: SpaceRole, actor: &str) -> Vec<LockedSheet> {
    if role < SpaceRole::Owner {
        let me = actor.strip_prefix("user:").unwrap_or("");
        for e in sheets.iter_mut().flat_map(|s| &mut s.locks.editable) {
            e.people.retain(|p| p == me);
        }
    }
    sheets
}

/// Every formula in a reply, replaced: for lists that do not say which cell a text is of.
pub fn without_formulas(v: &mut Value) {
    match v {
        Value::String(s) if s.starts_with('=') => *s = "a hidden formula".into(),
        Value::Array(a) => a.iter_mut().for_each(without_formulas),
        Value::Object(o) => o.values_mut().for_each(without_formulas),
        _ => {}
    }
}
