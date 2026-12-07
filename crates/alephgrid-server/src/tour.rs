//! The sample agent change of the guided tour (docs/LAUNCH.md, "The guided tour").
//!
//! Without an agent of their own, a person taking the tour has nothing to review.
//! `POST /api/tour/sample` makes a small workbook ("Sample: invoices", with an `invoices` and a
//! `payments` table) and has a built-in connection named "Sample agent" propose one change to
//! it through the normal changeset path ([`crate::governance::changesets::propose`]): the
//! change is previewed and waits, pending, for a person to sign it off. Nothing here applies
//! or commits it.
//!
//! The sample agent's token is never shown or kept (only its keyed hash is stored, as for any
//! connection), and the connection is revoked as soon as it has proposed, so nothing can use
//! it and it never counts as a connected agent.
//!
//! One sample per person: the workbook is made once and reused (`tour_workbook:<person>` in
//! the settings). Taking the tour again returns the pending sample change when there is one;
//! when it was decided, the sample tables are put back as they were and the sample agent
//! proposes again in the same workbook. A new workbook is made only when the old one is gone
//! or the person can no longer decide in it.
//!
//! Who may sign it off: in local mode the person at the machine, as always. With accounts,
//! the sample agent acts for the person who asked for it, and another person decides on such
//! changes unless the space allows self-approval. So the sample goes into a space of that
//! person's own ("Sample space of …", made once and reused), which allows self-approval; their
//! other spaces keep their own settings. The response says so, and the tour's text repeats it.

use anyhow::{anyhow, Result};
use axum::extract::State;
use axum::{Extension, Json};
use serde_json::{json, Value};

use crate::auth::{Cap, Principal, Space, SpaceRole, Store};
use crate::http::{blocking, ApiResult};
use crate::sched::Class;
use crate::state::Shared;

/// The built-in connection's name, as reviewers read it.
pub const SAMPLE_AGENT: &str = "Sample agent";

const WORKBOOK: &str = "Sample: invoices";

const INVOICES: &str = "SELECT * FROM (VALUES
  ('INV-1041', 'Halvorsen Bikes',     DATE '2026-10-02', DATE '2026-11-01', 1240.00::DECIMAL(10,2), 'paid',    DATE '2026-10-29'),
  ('INV-1042', 'Lindqvist Dental',    DATE '2026-10-05', DATE '2026-11-04',  860.00, 'paid',    DATE '2026-11-03'),
  ('INV-1043', 'Okafor & Daughters',  DATE '2026-10-09', DATE '2026-11-08', 2315.50, 'overdue', NULL),
  ('INV-1044', 'Bright Harbor Books', DATE '2026-10-12', DATE '2026-11-11',  412.80, 'paid',    DATE '2026-11-10'),
  ('INV-1045', 'Marisol Catering',    DATE '2026-10-16', DATE '2026-11-15', 3780.00, 'overdue', NULL),
  ('INV-1046', 'Tanaka Woodworks',    DATE '2026-10-20', DATE '2026-11-19', 1195.00, 'paid',    DATE '2026-11-18'),
  ('INV-1047', 'Northgate Florists',  DATE '2026-10-23', DATE '2026-11-22',  645.25, 'overdue', NULL),
  ('INV-1048', 'Ferreira Imports',    DATE '2026-10-27', DATE '2026-11-26', 5420.00, 'paid',    DATE '2026-11-24'),
  ('INV-1049', 'Blue Fern Yoga',      DATE '2026-10-30', DATE '2026-11-29',  299.00, 'overdue', NULL),
  ('INV-1050', 'Achebe Legal',        DATE '2026-11-02', DATE '2026-12-02', 4100.00, 'overdue', NULL),
  ('INV-1051', 'Rosewood Pharmacy',   DATE '2026-11-04', DATE '2026-12-04', 1873.40, 'overdue', NULL),
  ('INV-1052', 'Halvorsen Bikes',     DATE '2026-11-06', DATE '2026-12-06',  980.00, 'open',    NULL),
  ('INV-1053', 'Kestrel Analytics',   DATE '2026-11-09', DATE '2026-12-09', 2640.00, 'open',    NULL),
  ('INV-1054', 'Lindqvist Dental',    DATE '2026-11-12', DATE '2026-12-12',  860.00, 'open',    NULL),
  ('INV-1055', 'Okafor & Daughters',  DATE '2026-11-13', DATE '2026-12-13', 1710.00, 'open',    NULL),
  ('INV-1056', 'Marisol Catering',    DATE '2026-11-16', DATE '2026-12-16', 2250.00, 'open',    NULL),
  ('INV-1057', 'Bright Harbor Books', DATE '2026-11-18', DATE '2026-12-18',  388.60, 'open',    NULL),
  ('INV-1058', 'Tanaka Woodworks',    DATE '2026-11-20', DATE '2026-12-20', 1435.00, 'open',    NULL),
  ('INV-1059', 'Ferreira Imports',    DATE '2026-11-23', DATE '2026-12-23', 6080.00, 'open',    NULL),
  ('INV-1060', 'Northgate Florists',  DATE '2026-11-25', DATE '2026-12-25',  720.00, 'open',    NULL)
) AS v(invoice, customer, issued, due, amount_usd, status, paid_on)";

const PAYMENTS: &str = "SELECT * FROM (VALUES
  (DATE '2026-12-04', 'INV-1043',    'Okafor & Daughters Ltd', 2315.50::DECIMAL(10,2)),
  (DATE '2026-12-04', 'INV-1047',    'Northgate Florists',      645.25),
  (DATE '2026-12-04', 'INV 1052',    'Halvorsen Bikes AS',      980.00),
  (DATE '2026-12-04', 'INV-1058',    'Tanaka Woodworks',       1435.00),
  (DATE '2026-12-04', 'Order 77812', 'Kestrel Analytics',      1980.00)
) AS v(booked, reference, payer, amount_usd)";

const CHANGE: &str = "UPDATE invoices SET status = 'paid', paid_on = DATE '2026-12-04'\nWHERE invoice IN ('INV-1043', 'INV-1047', 'INV-1052', 'INV-1058') AND status <> 'paid'";

const TITLE: &str = "Mark 4 invoices paid from the 4 Dec bank statement";

const RATIONALE: &str = "Four lines of the 4 Dec statement in payments match unpaid invoices by reference and amount: INV-1043, INV-1047, INV-1052 and INV-1058. This marks them paid on 4 Dec. The payment of 1,980.00 from Kestrel Analytics names no invoice and matches none, so it is left for a person. (This is the tour's built-in sample agent.)";

/// The space the sample goes into, and whether self-approval applies there because of it.
fn sample_space(state: &Shared, p: &Principal) -> Result<(Space, bool)> {
    let Principal::User { user, .. } = p else {
        // Local mode: the space a new workbook would go to; the person there decides.
        let default = state.auth.store.setting("default_space")?;
        let mut spaces = state.auth.visible_spaces(p)?.into_iter().filter(|(_, r)| r.allows(Cap::CreateWorkbook)).map(|(s, _)| s).collect::<Vec<_>>();
        spaces.sort_by_key(|s| Some(&s.id) != default.as_ref());
        let space = spaces.into_iter().next().ok_or_else(|| crate::auth::forbidden("create the tour sample: you cannot add workbooks to any space"))?;
        return Ok((space, false));
    };
    let key = format!("tour_space:{}", user.id);
    // The space made for an earlier sample, while this person still owns it.
    if let Some(id) = state.auth.store.setting(&key)? {
        if let Ok((space, SpaceRole::Owner)) = state.auth.require_space(p, &id, Cap::CreateWorkbook) {
            if space.allow_self_approval {
                return Ok((space, true));
            }
        }
    }
    // A new space of this person's own, in an organization they belong to (as "New space").
    let default = state.auth.store.setting("default_org")?;
    let orgs: Vec<String> = if user.instance_admin {
        state.auth.store.orgs()?.into_iter().map(|o| o.id).collect()
    } else {
        state.auth.store.orgs_of(&user.id)?.into_iter().map(|(o, _)| o.id).collect()
    };
    let org = match default.filter(|d| orgs.contains(d)) {
        Some(d) => d,
        None => orgs.into_iter().next().ok_or_else(|| crate::auth::forbidden("create the tour sample: you are not a member of any organization"))?,
    };
    let who = if user.name.trim().is_empty() { user.email.clone() } else { user.name.trim().to_string() };
    let mut made = None;
    for n in 1..=9 {
        let name = if n == 1 { format!("Sample space of {who}") } else { format!("Sample space of {who} ({n})") };
        match state.create_space(&org, &name, Some(&user.id)) {
            Ok(s) => {
                made = Some(s);
                break;
            }
            Err(e) if format!("{e:#}").contains("already exists") => continue,
            Err(e) => return Err(e),
        }
    }
    let space = made.ok_or_else(|| crate::auth::conflict("create the tour sample: rename or delete one of your sample spaces first"))?;
    state.auth.store.set_space_decisions(&space.id, None, Some(true))?;
    state.auth.store.txn(|c| Store::set_setting(c, &key, &space.id))?;
    state.auth.bump();
    state.auth.audit(p, "space_created", Some(&org), Some(&space.id), None, json!({ "name": space.name, "tour_sample": true }));
    state.auth.audit(p, "space_decisions_changed", Some(&org), Some(&space.id), None, json!({ "allow_self_approval": true, "tour_sample": true }));
    let space = state.auth.store.space(&space.id)?.ok_or_else(|| anyhow!("space vanished"))?;
    Ok((space, true))
}

/// The settings key of a person's sample workbook.
fn tour_key(p: &Principal) -> String {
    match p {
        Principal::User { user, .. } => format!("tour_workbook:{}", user.id),
        _ => "tour_workbook:local".to_string(),
    }
}

/// The reply for a sample change.
fn reply(wb: &str, space: &Space, self_approval: bool, changeset: &Value, state: &Value, reused: bool) -> Value {
    json!({
        "workbook": wb,
        "workbook_name": WORKBOOK,
        "space": space.id,
        "space_name": space.name,
        "changeset": changeset,
        "state": state,
        "agent": SAMPLE_AGENT,
        "self_approval": self_approval,
        "reused": reused,
        "review_path": format!("/review/{}/{}", wb, changeset.as_str().unwrap_or("")),
    })
}

/// `POST /api/tour/sample`: the person's sample workbook (made once, then reused) and a pending
/// change from the sample agent.
pub async fn sample(State(state): State<Shared>, Extension(p): Extension<Principal>) -> ApiResult<Json<Value>> {
    if !p.is_person() {
        return Err(crate::auth::forbidden("create the tour sample: only a person can").into());
    }
    // The sample made before, while it exists and this person may still decide in it.
    let key = tour_key(&p);
    let (s, pp, k) = (state.clone(), p.clone(), key.clone());
    let earlier = blocking(move || -> anyhow::Result<Option<(Space, bool, String)>> {
        let Some(w) = s.auth.store.setting(&k)? else { return Ok(None) };
        if s.get(&w).is_err() {
            return Ok(None);
        }
        Ok(s.require_workbook(&pp, &w, Cap::Decide).ok().map(|(space, _)| {
            let own = matches!(&pp, Principal::User { .. }) && space.allow_self_approval;
            (space, own, w)
        }))
    })
    .await?;
    let (space, self_approval, wb, reused) = match earlier {
        Some((space, own, wb)) => {
            // A sample change still waiting: show it again.
            let w2 = wb.clone();
            let waiting = crate::governance::changesets::on_workbook(&state, &wb, Class::Interactive, move |w| Ok(w.changesets(Some("pending"), None)?.into_iter().find(|c| c.title == TITLE))).await?;
            if let Some(cs) = waiting {
                return Ok(Json(reply(&w2, &space, own, &json!(cs.id), &json!(cs.state), true)));
            }
            // Decided: put the sample tables back as they were, in the same workbook.
            crate::governance::changesets::on_workbook(&state, &wb, Class::Bulk, |w| {
                let names: Vec<String> = w.list_tables()?.into_iter().map(|t| t.name).collect();
                for t in ["invoices", "payments"] {
                    if names.iter().any(|n| n == t) {
                        w.drop_table(t)?;
                    }
                }
                w.create_table_from_query("invoices", INVOICES)?;
                w.create_table_from_query("payments", PAYMENTS)?;
                Ok(())
            })
            .await?;
            (space, own, wb, true)
        }
        None => {
            // Authorized like workbook creation: the person adds a workbook to a space they may add to.
            let (s, pp, k) = (state.clone(), p.clone(), key.clone());
            let (space, self_approval, wb) = blocking(move || {
                let (space, self_approval) = sample_space(&s, &pp)?;
                s.auth.require_space(&pp, &space.id, Cap::CreateWorkbook)?;
                let h = s.create(WORKBOOK, &space.id)?;
                let meta = h.meta.lock().unwrap().clone();
                s.auth.audit_workbook(&pp, "workbook_created", &space, &meta.id, json!({ "name": meta.name, "tour_sample": true }));
                s.auth.store.txn(|c| Store::set_setting(c, &k, &meta.id))?;
                Ok((space, self_approval, meta.id))
            })
            .await?;
            crate::governance::changesets::on_workbook(&state, &wb, Class::Bulk, |w| {
                w.create_table_from_query("invoices", INVOICES)?;
                w.create_table_from_query("payments", PAYMENTS)?;
                Ok(())
            })
            .await?;
            (space, self_approval, wb, false)
        }
    };
    // The library lists its tables and rows.
    let (s, w) = (state.clone(), wb.clone());
    blocking(move || s.get(&w)?.refresh_summary()).await?;
    // The built-in connection: it reads this workbook only and proposes; its token is never
    // shown or kept.
    let (s, pp, sp, w) = (state.clone(), p.clone(), space.clone(), wb.clone());
    let conn = blocking(move || {
        let id = crate::auth::random_id();
        let hash = s.auth.store.hash(&crate::auth::secret());
        let conn = s.auth.store.create_agent_scoped(&id, &hash, SAMPLE_AGENT, &sp.id, Some(std::slice::from_ref(&w)), &pp.actor(), crate::auth::now_ms() + 86_400_000, &["read", "propose"])?;
        s.auth.audit(&pp, "agent_connection_created", Some(&sp.org_id), Some(&sp.id), None, json!({ "connection": id, "name": SAMPLE_AGENT, "workbooks": [w], "tour_sample": true }));
        Ok(conn)
    })
    .await?;
    let proposal = crate::governance::changesets::Proposal {
        op: alephgrid_core::ChangeOp::SqlChange { sql: CHANGE.to_string(), params: vec![] },
        title: TITLE.to_string(),
        rationale: RATIONALE.to_string(),
        operation_id: None,
        supersedes: None,
        run: None,
        taint: vec![],
        because: vec![],
    };
    let proposed = crate::governance::changesets::propose(&state, &conn, &wb, proposal).await;
    // Whatever happened, the connection is done: revoke it so nothing can use it.
    let (s, id, w, ok, changeset) = (state.clone(), conn.id.clone(), wb.clone(), proposed.is_ok(), proposed.as_ref().ok().and_then(|v| v["changeset"].as_str().map(str::to_string)));
    blocking(move || {
        let _ = s.auth.store.log_agent(&id, "propose_sql_change", Some(&w), ok, &json!({ "sql": CHANGE, "changeset": changeset, "note": "the tour's built-in sample agent" }));
        s.auth.store.revoke_agent(&id)?;
        s.auth.bump();
        Ok(())
    })
    .await?;
    let v = proposed?;
    Ok(Json(reply(&wb, &space, self_approval, &v["changeset"], &v["state"], reused)))
}
