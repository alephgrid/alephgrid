//! Copies of workbooks that are kept: the versions people name, and their own templates.
//!
//! Each is a whole workbook in a directory of its own, marked in its `workbook.json` ([`Kept`]),
//! so it opens like any other. It is in no list of workbooks, and nobody can change it:
//! [`AppState::require_workbook`] gives everyone the role of a viewer there, at most.
//!
//! * A version is seen by who can open its workbook, wherever that is now. It goes to the trash
//!   and away with it. Restoring one is a single step of the workbook that can be undone; the
//!   engine refuses it while a sheet is locked, the sheets are protected or a period is closed.
//! * A template is seen by the person who saved it, while they can still see the space it came from.
//!
//! A copy takes as much room as the workbook had, so both are few, and count for the space's
//! storage limit.

use alephgrid_core::{Hiding, Mutation};
use anyhow::{Context, Result};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::{Extension, Json};
use serde::{Deserialize, Serialize};
use serde_json::json;
use ts_rs::TS;

use crate::auth::{bad_request, not_found, refused, Cap, Principal, Space, SpaceRole};
use crate::http::{blocking, http_job, ApiResult};
use crate::sched::Class;
use crate::state::{dir_size, read_meta, AppState, ReadFor, Shared, Work, WorkbookMeta, DB_FILE, EXPORTS};
use crate::templates::{BuiltInTemplate, BUILT_IN};

/// Versions of one workbook.
pub const MAX_VERSIONS: usize = 20;
/// Templates of one person.
pub const MAX_TEMPLATES: usize = 20;
const MAX_NAME: usize = 100;
const MAX_NOTE: usize = 1000;

/// What a kept copy is, in its `workbook.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct Kept {
    /// The workbook it is a version of; absent for a template.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub version_of: Option<String>,
    /// The workbook a template was saved from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub template_of: Option<String>,
    #[serde(default)]
    pub note: String,
    /// Who saved it, as the history names them.
    pub by: String,
    /// The revision the workbook had.
    #[ts(type = "number")]
    pub revision: u64,
}

/// A named version, or a template of one's own, as lists show it.
#[derive(Debug, Clone, Serialize, TS)]
pub struct KeptCopy {
    pub id: String,
    pub name: String,
    pub note: String,
    pub by: String,
    /// The name of who saved it, when the asking person may see it.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub by_name: Option<String>,
    #[ts(type = "number")]
    pub at: u64,
    #[ts(type = "number")]
    pub revision: u64,
    #[ts(type = "number")]
    pub size_bytes: u64,
    /// The asking person may delete it.
    pub yours: bool,
}

/// What a copy of an almost empty workbook takes.
const SMALLEST: u64 = 1_500_000;

#[derive(Debug, Clone, Serialize, TS)]
pub struct Versions {
    pub versions: Vec<KeptCopy>,
    /// What saving one now would take, about.
    #[ts(type = "number")]
    pub next_bytes: u64,
    pub most: usize,
}

#[derive(Debug, Clone, Serialize, TS)]
pub struct Templates {
    pub built_in: Vec<BuiltInTemplate>,
    pub own: Vec<KeptCopy>,
    pub most: usize,
}

#[derive(Deserialize)]
pub struct Named {
    name: String,
    #[serde(default)]
    note: String,
}

impl Named {
    fn checked(self) -> Result<(String, String)> {
        let (name, note) = (self.name.trim().to_string(), self.note.trim().to_string());
        if name.is_empty() || name.chars().count() > MAX_NAME {
            return Err(bad_request(format!("a name has 1 to {MAX_NAME} characters")));
        }
        if note.chars().count() > MAX_NOTE {
            return Err(bad_request(format!("a note has at most {MAX_NOTE} characters")));
        }
        Ok((name, note))
    }
}

impl AppState {
    /// What `id` is a kept copy of, if it is one.
    pub fn kept(&self, id: &str) -> Option<Kept> {
        if let Some(h) = self.controller.handle(id) {
            return h.meta.lock().unwrap().kept.clone();
        }
        read_meta(&self.workbook_dir(id)).ok()?.kept
    }

    /// The role `p` has in a kept copy whose space gives it `role`.
    pub(crate) fn role_in_kept(&self, p: &Principal, kept: &Kept, role: SpaceRole, cap: Cap) -> Result<SpaceRole> {
        let seen = match &kept.version_of {
            Some(of) => self.workbook_is_here(of),
            None => kept.by == p.actor(),
        };
        if !seen {
            return Err(not_found("workbook not found"));
        }
        if !matches!(cap, Cap::View | Cap::Query | Cap::Export) {
            return Err(refused("a saved copy cannot be changed: make a copy of it, or restore the version"));
        }
        Ok(role.min(SpaceRole::Viewer))
    }

    /// Which formulas are kept back from `p`, who reads `id` with `role`. A version has the
    /// protection of the day it was saved. For those who only read its workbook, it shows no
    /// formula at all once the workbook hides one: no more than they see today.
    ///
    /// It can run while a reader of the version is held, and waits for one of its workbook. That
    /// is safe in this order only: see [`Self::expect_as_protected`].
    pub(crate) fn hiding_from(&self, p: &Principal, id: &str, role: SpaceRole) -> Result<Hiding> {
        if !role.read_only() {
            return Ok(Hiding::Nothing);
        }
        let Some(of) = self.kept(id).and_then(|k| k.version_of) else { return Ok(Hiding::Hidden) };
        if !self.require_workbook(p, &of, Cap::View)?.1.read_only() {
            return Ok(Hiding::Hidden);
        }
        let hides = self.get(&of)?.read_blocking(ReadFor::person(self), |r| Ok(r.has_hidden_formulas()))?;
        Ok(if hides { Hiding::Every } else { Hiding::Hidden })
    }

    /// Read `id` as `p` may see it ([`Self::hiding_from`]).
    pub(crate) fn read_as<T>(&self, p: &Principal, id: &str, role: SpaceRole, r: &alephgrid_core::Reader, f: impl FnOnce(&alephgrid_core::Reader) -> Result<T>) -> Result<T> {
        let hiding = self.hiding_from(p, id, role)?;
        // Cells that show the text of a formula were worked out when nothing was hidden.
        if hiding == Hiding::Every && r.tells_formulas() {
            return Err(not_found("workbook not found"));
        }
        r.hiding(hiding, f)
    }

    /// Refuse to make a workbook of the earlier copy `id` when the workbook it was saved from
    /// masks or hides something since that the copy does not.
    ///
    /// Readers of two workbooks are held at once, always the copy's first. So who holds a reader
    /// and waits for another waits for an older workbook, never the other way, and no two can
    /// wait for each other.
    pub(crate) fn expect_as_protected(&self, id: &str) -> Result<()> {
        let Some(of) = self.kept(id).and_then(|k| k.version_of.or(k.template_of)).filter(|of| self.workbook_is_here(of)) else { return Ok(()) };
        let (live, copy) = (self.get(&of)?, self.get(id)?);
        let of = ReadFor::person(self);
        if copy.read_blocking(of.clone(), |copy| live.read_blocking(of, |live| copy.protects_less_than(live)))? {
            return Err(refused("the workbook this was saved from masks or hides more since, and a copy would show it. Nothing was made. Save it again, or open the version and copy what you need"));
        }
        Ok(())
    }

    /// Every kept copy: its data and its size.
    pub fn kept_copies(&self) -> Result<Vec<(WorkbookMeta, u64)>> {
        Ok(self.list_all()?.into_iter().filter(|w| w.meta.kept.is_some()).map(|w| (w.meta, w.size_bytes)).collect())
    }

    fn versions_of(&self, id: &str) -> Result<Vec<(WorkbookMeta, u64)>> {
        Ok(self.kept_copies()?.into_iter().filter(|(m, _)| m.kept.as_ref().is_some_and(|k| k.version_of.as_deref() == Some(id))).collect())
    }

    /// Keep a copy of `id` as it is now.
    fn keep(&self, id: &str, space: &Space, name: String, kept: Kept) -> Result<WorkbookMeta> {
        self.check_storage(&space.id, dir_size(&self.workbook_dir(id)))?;
        let meta = self.copy_of(id, |src, revision| WorkbookMeta { name, kept: Some(Kept { revision, ..kept }), ..src })?;
        self.quota.forget(&space.id);
        Ok(meta)
    }

    /// Delete a kept copy for good.
    fn forget_kept(&self, id: &str) -> Result<()> {
        if self.kept(id).is_none() {
            return Err(not_found("not found"));
        }
        // Through the trash: whoever has it open is told that it is gone.
        self.delete(id)?;
        self.purge(Some(id))
    }

    /// The versions of a workbook that is deleted for good go with it.
    pub(crate) fn forget_versions_of(&self, id: &str) {
        for (m, _) in self.versions_of(id).unwrap_or_default() {
            if let Err(e) = self.forget_kept(&m.id) {
                tracing::warn!("could not delete version {} of workbook {id}: {e:#}", m.id);
            }
        }
    }

    /// Versions move with their workbook to another space.
    pub(crate) fn move_versions(&self, id: &str, space: &str) {
        for (m, _) in self.versions_of(id).unwrap_or_default() {
            let moved = self.edit_meta(&m.id, |meta| {
                meta.space = space.to_string();
                Ok(())
            });
            match moved {
                Ok(_) => self.controller.moved(&m.id, space),
                Err(e) => tracing::warn!("could not move version {} of workbook {id}: {e:#}", m.id),
            }
        }
    }

    /// Templates saved from a space go with it.
    pub(crate) fn forget_templates_of(&self, space: &str) -> Result<()> {
        for (m, _) in self.kept_copies()?.into_iter().filter(|(m, _)| m.space == space) {
            self.forget_kept(&m.id)?;
        }
        Ok(())
    }
}

/// Only a person keeps copies: a token or the holder of a link does not.
fn person(p: &Principal) -> Result<()> {
    if matches!(p, Principal::Local | Principal::User { .. }) {
        return Ok(());
    }
    Err(refused("only a signed-in person can do this"))
}

fn copies(list: Vec<(WorkbookMeta, u64)>, p: &Principal, owner: bool, names: &[crate::integrations::mentions::Person]) -> Vec<KeptCopy> {
    let mut out: Vec<KeptCopy> = list
        .into_iter()
        .filter_map(|(m, size_bytes)| {
            let k = m.kept?;
            Some(KeptCopy {
                yours: owner || k.by == p.actor(),
                by_name: names.iter().find(|n| n.id == k.by).map(|n| n.name.clone()),
                id: m.id,
                name: m.name,
                note: k.note,
                by: k.by,
                at: m.created_at,
                revision: k.revision,
                size_bytes,
            })
        })
        .collect();
    out.sort_by_key(|c| std::cmp::Reverse(c.at));
    out
}

pub async fn versions(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>) -> ApiResult<Json<Versions>> {
    Ok(Json(
        blocking(move || {
            let (space, role) = state.require_workbook(&p, &id, Cap::View)?;
            let names = crate::integrations::mentions::people(&state, &space, &p)?;
            let kept = state.versions_of(&id)?;
            // The file of a small workbook that is open is not written out yet: its copy is larger.
            let last = kept.iter().max_by_key(|(m, _)| m.created_at).map_or(SMALLEST, |(_, size)| *size);
            Ok(Versions {
                versions: copies(kept, &p, role == SpaceRole::Owner && person(&p).is_ok(), &names),
                next_bytes: dir_size(&state.workbook_dir(&id)).max(last),
                most: MAX_VERSIONS,
            })
        })
        .await?,
    ))
}

pub async fn save_version(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>, Json(b): Json<Named>) -> ApiResult<Json<WorkbookMeta>> {
    Ok(Json(
        blocking(move || {
            let (space, _) = state.require_workbook(&p, &id, Cap::Edit)?;
            person(&p)?;
            let (name, note) = b.checked()?;
            // One at a time, or two at once would pass the limit.
            let _one = state.keeping.lock().unwrap_or_else(|e| e.into_inner());
            if state.versions_of(&id)?.len() >= MAX_VERSIONS {
                return Err(refused(format!("a workbook keeps at most {MAX_VERSIONS} versions: delete one first")));
            }
            let meta = state.keep(&id, &space, name, Kept { version_of: Some(id.clone()), template_of: None, note, by: p.actor(), revision: 0 })?;
            state.auth.audit_workbook(&p, "version_saved", &space, &id, json!({ "version": meta.id, "name": meta.name }));
            Ok(meta)
        })
        .await?,
    ))
}

/// The version `v` of workbook `id`, for someone who may do `cap` with the workbook.
fn version(state: &Shared, p: &Principal, id: &str, v: &str, cap: Cap) -> Result<(Space, SpaceRole, WorkbookMeta, Kept)> {
    let (space, role) = state.require_workbook(p, id, cap)?;
    person(p)?;
    let missing = || not_found("version not found");
    if !state.workbook_is_here(v) {
        return Err(missing());
    }
    let meta = read_meta(&state.workbook_dir(v)).map_err(|_| missing())?;
    let kept = meta.kept.clone().filter(|k| k.version_of.as_deref() == Some(id)).ok_or_else(missing)?;
    Ok((space, role, meta, kept))
}

pub async fn delete_version(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((id, v)): Path<(String, String)>) -> ApiResult<StatusCode> {
    blocking(move || {
        let (space, role, meta, kept) = version(&state, &p, &id, &v, Cap::Edit)?;
        if role != SpaceRole::Owner && kept.by != p.actor() {
            return Err(refused("an owner of the workbook, or who saved the version, can delete it"));
        }
        state.forget_kept(&v)?;
        state.quota.forget(&space.id);
        state.auth.audit_workbook(&p, "version_deleted", &space, &id, json!({ "version": v, "name": meta.name }));
        Ok(())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn restore_version(State(state): State<Shared>, Extension(p): Extension<Principal>, Path((id, v)): Path<(String, String)>) -> ApiResult<Json<serde_json::Value>> {
    let (s, pp, i, vv) = (state.clone(), p.clone(), id.clone(), v.clone());
    let (space, role, meta, file) = blocking(move || {
        let (space, role, meta, _) = version(&s, &pp, &i, &vv, Cap::Edit)?;
        s.check_workbook_size(&i)?;
        s.check_storage(&space.id, dir_size(&s.workbook_dir(&vv)))?;
        let scratch = s.scratch_dir(EXPORTS, &i)?;
        let staged = scratch.join(DB_FILE);
        let ready = (|| -> Result<()> {
            let open = s.get(&vv)?;
            s.snapshot_to(&open, &vv, &staged, ReadFor::person(&s).long())?;
            alephgrid_core::versions::revision_of(&staged, &alephgrid_core::storage::Lockdown::default()).context("reading the version")?;
            Ok(())
        })();
        if let Err(e) = ready {
            let _ = std::fs::remove_dir_all(&scratch);
            return Err(e);
        }
        Ok((space, role, meta, staged))
    })
    .await?;
    let (actor, summary, path) = (p.actor(), format!("Restored the version {:?}", meta.name), file.clone());
    let done = async {
        let _slot = state.job_slot(&space.id)?;
        let s = state.clone();
        let i = id.clone();
        let h = tokio::task::spawn_blocking(move || s.get(&i)).await??;
        let events = h.clone();
        h.run(
            http_job(Class::Bulk, &state),
            None,
            None,
            Work::Write(Box::new(move |wb: &mut alephgrid_core::Workbook| {
                let done = wb.with_role(role.as_str(), |wb| wb.restore_version(&path, Mutation { id: None, op: "restore_version", actor: Some(&actor), summary }))?;
                let _ = events.events.send(crate::ws::Event::Resync { revision: Some(done.revision) });
                Ok(done.revision)
            })),
        )
        .await
    }
    .await;
    if let Some(dir) = file.parent() {
        let _ = std::fs::remove_dir_all(dir);
    }
    let revision = done?;
    state.quota.forget(&space.id);
    let s = state.clone();
    let i = id.clone();
    if let Ok(h) = blocking(move || s.get(&i)).await {
        let _ = h.renew_summary().await;
    }
    state.auth.record(&p, "version_restored", &space, &id, json!({ "version": v, "name": meta.name, "revision": revision }));
    Ok(Json(json!({ "revision": revision })))
}

pub async fn templates(State(state): State<Shared>, Extension(p): Extension<Principal>) -> ApiResult<Json<Templates>> {
    Ok(Json(blocking(move || Ok(Templates { built_in: BUILT_IN.to_vec(), own: copies(own_templates(&state, &p)?, &p, false, &[]), most: MAX_TEMPLATES })).await?))
}

/// The space of a template of one's own.
fn own_template(state: &Shared, p: &Principal, id: &str) -> Result<Space> {
    let missing = || not_found("template not found");
    let (space, _) = state.require_workbook(p, id, Cap::View).map_err(|_| missing())?;
    state.kept(id).filter(|k| k.version_of.is_none()).map(|_| space).ok_or_else(missing)
}

fn own_templates(state: &Shared, p: &Principal) -> Result<Vec<(WorkbookMeta, u64)>> {
    Ok(state.kept_copies()?.into_iter().filter(|(m, _)| m.kept.as_ref().is_some_and(|k| k.version_of.is_none()) && state.require_workbook(p, &m.id, Cap::View).is_ok()).collect())
}

pub async fn save_template(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(id): Path<String>, Json(b): Json<Named>) -> ApiResult<Json<WorkbookMeta>> {
    Ok(Json(
        blocking(move || {
            // A copy with everything in it, so whoever may make a copy may do this.
            let (space, role) = state.require_workbook(&p, &id, Cap::CreateWorkbook)?;
            person(&p)?;
            if role.read_only() {
                return Err(crate::auth::forbidden(Cap::CreateWorkbook.describe()));
            }
            let (name, note) = b.checked()?;
            let _one = state.keeping.lock().unwrap_or_else(|e| e.into_inner());
            if own_templates(&state, &p)?.len() >= MAX_TEMPLATES {
                return Err(refused(format!("you can keep {MAX_TEMPLATES} templates: delete one first")));
            }
            let meta = state.keep(&id, &space, name, Kept { version_of: None, template_of: Some(id.clone()), note, by: p.actor(), revision: 0 })?;
            state.auth.audit_workbook(&p, "template_saved", &space, &id, json!({ "template": meta.id, "name": meta.name }));
            Ok(meta)
        })
        .await?,
    ))
}

pub async fn delete_template(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(t): Path<String>) -> ApiResult<StatusCode> {
    blocking(move || {
        let space = own_template(&state, &p, &t)?;
        state.forget_kept(&t)?;
        state.quota.forget(&space.id);
        state.auth.audit_workbook(&p, "template_deleted", &space, &t, json!({}));
        Ok(())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct Use {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    space: Option<String>,
}

/// Make a workbook from a template: a built-in one by its name, or one of the person's own.
pub async fn use_template(State(state): State<Shared>, Extension(p): Extension<Principal>, Path(t): Path<String>, Json(b): Json<Use>) -> ApiResult<Json<WorkbookMeta>> {
    let given = b.name.map(|n| n.trim().to_string()).filter(|n| !n.is_empty());
    if let Some(built_in) = BUILT_IN.iter().find(|x| x.id == t) {
        let (s, pp, name) = (state.clone(), p.clone(), given.unwrap_or_else(|| built_in.name.to_string()));
        let (space, meta) = blocking(move || {
            let space = crate::http::space_for_new(&s, &pp, b.space)?;
            let h = s.create(&name, &space.id)?;
            let meta = h.meta.lock().unwrap().clone();
            Ok((space, meta))
        })
        .await?;
        let actor = p.actor();
        let made = crate::governance::changesets::on_workbook(&state, &meta.id, Class::Interactive, move |wb| crate::templates::build(wb, built_in.id, &actor)).await;
        let (s, id) = (state.clone(), meta.id.clone());
        if let Err(e) = made {
            // Nobody has seen it yet: half a template is no use.
            let _ = blocking(move || s.delete(&id).and_then(|_| s.purge(Some(&id)))).await;
            return Err(e.into());
        }
        if let Ok(h) = blocking(move || s.get(&id)).await {
            let _ = h.renew_summary().await;
        }
        state.auth.record(&p, "workbook_created", &space, &meta.id, json!({ "name": meta.name, "template": t }));
        return Ok(Json(meta));
    }
    Ok(Json(
        blocking(move || {
            let source = own_template(&state, &p, &t)?;
            // It takes the data of its space along, so it needs what making a copy there needs,
            // now and not only when it was saved.
            state.auth.require_space(&p, &source.id, Cap::CreateWorkbook)?;
            let named = b.space.filter(|s| !s.is_empty()).unwrap_or_else(|| source.id.clone());
            let space = crate::http::space_for_new(&state, &p, Some(named))?;
            if space.org_id != source.org_id {
                return Err(bad_request("a template can be used only in spaces of the organization it was saved in"));
            }
            state.expect_as_protected(&t)?;
            state.check_new_workbook(&space.id, dir_size(&state.workbook_dir(&t)))?;
            let meta = state.copy_of(&t, |src, _| WorkbookMeta { name: given.unwrap_or_else(|| src.name.clone()), space: space.id.clone(), kept: None, ..src })?;
            state.auth.audit_workbook(&p, "workbook_created", &space, &meta.id, json!({ "name": meta.name, "template": t }));
            // Where the data came from, for those who look after that space.
            state.auth.audit_workbook(&p, "template_used", &source, &t, json!({ "workbook": meta.id, "space": space.id }));
            Ok(meta)
        })
        .await?,
    ))
}

/// Whether the directory `from` of a moved workbook brought versions (see
/// [`AppState::move_workbook_out`]).
pub const MOVED: &str = ".versions";

/// Take the versions of a workbook along when its directory moves out of this data directory.
pub(crate) fn carry_out(state: &AppState, id: &str, to: &std::path::Path) -> Result<()> {
    for (m, _) in state.versions_of(id)? {
        let dir = to.join(MOVED);
        std::fs::create_dir_all(&dir)?;
        state.controller.stop(&m.id, "move", crate::runtime::controller::StopReason::Deleted)?;
        std::fs::rename(state.workbook_dir(&m.id), dir.join(&m.id))?;
        state.unplace_local(&m.id);
    }
    Ok(())
}

/// Put the versions that came with a workbook in this data directory.
pub(crate) fn carry_in(state: &AppState, dir: &std::path::Path) -> Result<()> {
    let from = dir.join(MOVED);
    let Ok(entries) = std::fs::read_dir(&from) else { return Ok(()) };
    for e in entries.flatten() {
        let v = e.file_name().to_string_lossy().to_string();
        if crate::state::valid_id(&v) && !state.workbook_dir(&v).exists() {
            std::fs::rename(e.path(), state.workbook_dir(&v))?;
            state.place_local(&v);
        }
    }
    let _ = std::fs::remove_dir(&from);
    Ok(())
}
