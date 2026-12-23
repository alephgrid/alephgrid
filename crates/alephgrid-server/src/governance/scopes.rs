//! Agent scopes (docs/AUTH_ARCHITECTURE.md §7.2, backlog EA.4.3).
//!
//! An agent's authority is the intersection of:
//! 1. this allow-list: the tools each scope opens (`read`, `propose`); nothing else, ever:
//!    no audit log, members, tokens, connections, diagnostics or governance objects;
//! 2. the workbooks its connection lists (or every workbook of its space);
//! 3. the current role of the person it acts for, checked on every call
//!    ([`agent_authority`]): a person who is disabled or lost the space suspends the agent.
//!
//! There is no `write` scope. `propose` opens the tools that change a workbook; whether a change
//! applies at once or waits for a person is the policy's decision (`direct.rs`), and only for an
//! agent whose person may edit ([`person_role`]).

use anyhow::Result;

use crate::auth::store::AgentConnection;
use crate::auth::{Auth, AuthMode, Principal, SpaceRole};

/// The scope a tool needs, or `None` for a tool agents may never call.
pub fn tool_scope(tool: &str) -> Option<&'static str> {
    Some(match tool {
        "list_lake_connections" | "browse_lake" | "query_lake" | "list_workbooks" | "search_catalog" | "describe_workbook" | "preview_table" | "read_range" | "read_sheet" | "run_query" | "explain_query" | "run_saved_query" | "run_analysis" | "fetch_result" | "verify_result" | "job_status" | "cancel_job" | "list_controls" => "read",
        "write_cells" | "format_range" | "add_sheet" | "add_column" | "set_view" | "create_chart" | "update_chart" | "create_summary" | "delete_rows" | "delete_columns" | "delete_sheet" | "undo_step" => "propose",
        "propose_publish" | "propose_table_from_lake" | "propose_saved_query" | "proposal_status" | "propose_table_from_query" | "propose_sql_change" | "propose_append_rows" | "propose_descriptions" | "changeset_status" | "list_changesets" | "withdraw_changeset" | "request_approval" => "propose",
        _ => return None,
    })
}

/// Why an agent may not act now, or the role it acts with (always at most `viewer`: reads, and
/// changes that [`super::direct`] lets through or a person decides on).
pub fn agent_authority(auth: &Auth, conn: &AgentConnection) -> Result<SpaceRole> {
    Ok(person_role(auth, conn)?.min(SpaceRole::Viewer))
}

/// The role, now, of the person an agent works for; the agent itself never holds it.
pub fn person_role(auth: &Auth, conn: &AgentConnection) -> Result<SpaceRole> {
    let refuse = |reason: &str| -> anyhow::Error {
        if conn.suspended_reason.as_deref() != Some(reason) {
            let _ = auth.store.suspend_agent(&conn.id, Some(reason));
            // Drops this connection from the verified token cache (EA.5.6).
            auth.bump();
        }
        anyhow::Error::new(crate::auth::Denied::Refused(format!("this agent connection is suspended ({reason}); ask a space owner to revoke it or restore its person's access")))
    };
    if let Some(r) = &conn.suspended_reason {
        // A suspension lifts when its cause is gone (the person regained access).
        if r != "person_disabled" && r != "person_lost_access" {
            return Err(anyhow::Error::new(crate::auth::Denied::Refused(format!("this agent connection is suspended ({r})"))));
        }
    }
    let space = auth.store.space(&conn.space_id)?.ok_or(crate::auth::Denied::Unauthenticated)?;
    let role = match &conn.on_behalf_of {
        Some(person) => {
            let Some(user) = auth.store.user(person)? else { return Err(refuse("person_disabled")) };
            if user.disabled {
                return Err(refuse("person_disabled"));
            }
            let p = Principal::User { user: std::sync::Arc::new(user), session: String::new(), expires_at: u64::MAX };
            match auth.space_role(&p, &space)? {
                Some(r) => r,
                None => return Err(refuse("person_lost_access")),
            }
        }
        // Made in local mode: no person to act for once accounts are on (EA.4.5).
        None if auth.mode() == AuthMode::Accounts => return Err(refuse("needs_person")),
        None => SpaceRole::Owner,
    };
    if conn.suspended_reason.is_some() {
        let _ = auth.store.suspend_agent(&conn.id, None);
        auth.bump();
    }
    Ok(role)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tool that tools/list shows but no scope opens is refused as unknown on every call.
    #[test]
    fn every_listed_tool_has_a_scope() {
        for t in crate::mcp::tool_list() {
            let name = t["name"].as_str().unwrap();
            assert!(tool_scope(name).is_some(), "{name} is listed but no scope opens it");
        }
    }

    #[test]
    fn every_scope_is_read_or_propose() {
        for t in ["list_workbooks", "run_query", "fetch_result", "cancel_job"] {
            assert_eq!(tool_scope(t), Some("read"), "{t}");
        }
        for t in ["propose_saved_query", "proposal_status", "propose_sql_change", "write_cells", "delete_sheet", "undo_step"] {
            assert_eq!(tool_scope(t), Some("propose"), "{t}");
        }
        for t in ["audit_log", "list_members", "create_token", "decide", ""] {
            assert_eq!(tool_scope(t), None, "{t}");
        }
    }
}
