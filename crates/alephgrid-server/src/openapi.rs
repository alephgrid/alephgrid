//! The HTTP API description (backlog E2.5.2), served at `/api/openapi.json`.
//!
//! The route table below mirrors the router in `http.rs`; a test checks that every route of
//! the router is listed. Each entry says
//! who may call it (`none`, `session` = a signed-in person or service token, `agent` = an
//! agent connection) and its risk class, the same classes as `ops::Risk` plus `decide`.
//! The WebSocket operations and MCP tools are listed under `x-websocket` and `x-mcp-tools`.

use serde_json::{json, Map, Value};

/// `(method, path, tag, summary, auth, risk)`.
pub const ROUTES: &[(&str, &str, &str, &str, &str, &str)] = &[
    ("GET", "/api/me", "me", "Me", "session", "read"),
    ("POST", "/api/me/password", "me", "Change password", "session", "write"),
    ("GET", "/api/me/sessions", "me", "My sessions", "session", "read"),
    ("DELETE", "/api/me/sessions", "me", "End other sessions", "session", "write"),
    ("DELETE", "/api/me/sessions/{id}", "me", "End session", "session", "write"),
    ("DELETE", "/api/users/{id}/sessions", "users", "End user sessions", "session", "write"),
    ("POST", "/api/auth/reauth", "auth", "Reauth", "session", "write"),
    ("GET", "/api/workbooks", "workbooks", "List workbooks", "session", "read"),
    ("POST", "/api/workbooks", "workbooks", "Create workbook", "session", "write"),
    ("GET", "/api/workbooks/{id}", "workbooks", "Get workbook", "session", "read"),
    ("PATCH", "/api/workbooks/{id}", "workbooks", "Update workbook", "session", "write"),
    ("DELETE", "/api/workbooks/{id}", "workbooks", "Delete workbook", "session", "write"),
    ("POST", "/api/workbooks/{id}/duplicate", "workbooks", "Duplicate workbook", "session", "write"),
    ("GET", "/api/workbooks/{id}/versions", "workbooks", "The saved versions of a workbook, and what one more would take", "session", "read"),
    ("POST", "/api/workbooks/{id}/versions", "workbooks", "Save the workbook as a named version", "session", "write"),
    ("DELETE", "/api/workbooks/{id}/versions/{version}", "workbooks", "Delete a version", "session", "write"),
    ("POST", "/api/workbooks/{id}/versions/{version}/restore", "workbooks", "Restore a version, as one step that can be undone", "session", "write"),
    ("POST", "/api/workbooks/{id}/template", "workbooks", "Save the workbook as a template of one's own", "session", "write"),
    ("GET", "/api/templates", "templates", "The built-in templates and one's own", "session", "read"),
    ("POST", "/api/templates/{template}", "templates", "Make a workbook from a template", "session", "write"),
    ("DELETE", "/api/templates/{template}", "templates", "Delete a template of one's own", "session", "write"),
    ("GET", "/api/workbooks/{id}/links", "workbooks", "The links that open a workbook (owners)", "session", "read"),
    ("POST", "/api/workbooks/{id}/links", "workbooks", "Make a link that opens a workbook with a role until a date; its address is shown once", "session", "write"),
    ("DELETE", "/api/workbooks/{id}/links/{link}", "workbooks", "Stop a link", "session", "write"),
    ("POST", "/api/workbooks/{id}/links/open", "workbooks", "Open a workbook by link: sets the cookie its holder uses", "none", "write"),
    ("GET", "/api/mentions", "mentions", "Comments that name you", "session", "read"),
    ("POST", "/api/mentions/seen", "mentions", "Mark mentions as seen", "session", "write"),
    ("GET", "/api/workbooks/{id}/thumbnail", "workbooks", "The first cells of the first sheet, for the home screen; null when there is none (never opens the workbook)", "session", "read"),
    ("GET", "/api/workbooks/{id}/export.xlsx", "workbooks", "Export xlsx (sheets with formulas; ?tables=1 adds every table as a sheet)", "session", "read"),
    ("GET", "/api/workbooks/{id}/export.ods", "workbooks", "Export ods (as export.xlsx, in the OpenDocument format)", "session", "read"),
    ("GET", "/api/trash", "trash", "List trash", "session", "read"),
    ("DELETE", "/api/trash", "trash", "Empty trash", "session", "write"),
    ("DELETE", "/api/trash/{id}", "trash", "Purge workbook", "session", "write"),
    ("POST", "/api/trash/{id}/restore", "trash", "Restore workbook", "session", "write"),
    ("GET", "/api/spaces", "spaces", "List spaces", "session", "read"),
    ("POST", "/api/spaces", "spaces", "Create space", "session", "write"),
    ("PATCH", "/api/spaces/{id}", "spaces", "Rename space", "session", "write"),
    ("DELETE", "/api/spaces/{id}", "spaces", "Delete space", "session", "write"),
    ("GET", "/api/spaces/{id}/members", "spaces", "Space members", "session", "read"),
    ("PUT", "/api/spaces/{id}/members", "spaces", "Set space member", "session", "write"),
    ("DELETE", "/api/spaces/{id}/members/{kind}/{principal}", "spaces", "Remove space member", "session", "write"),
    ("GET", "/api/spaces/{id}/tokens", "spaces", "List tokens", "session", "read"),
    ("POST", "/api/spaces/{id}/tokens", "spaces", "Create token", "session", "write"),
    ("DELETE", "/api/spaces/{id}/tokens/{token}", "spaces", "Revoke token", "session", "write"),
    ("GET", "/api/spaces/{id}/lake", "spaces", "List", "session", "read"),
    ("GET", "/api/spaces/{id}/policy", "spaces", "Approval rules", "session", "read"),
    ("PUT", "/api/spaces/{id}/policy", "spaces", "Replace approval rules (owners; receipt)", "session", "write"),
    ("GET", "/api/spaces/{id}/trust", "spaces", "Overwrite guard and trust settings", "session", "read"),
    ("GET", "/api/spaces/{id}/hooks", "integrations", "Gateway hooks of a space (owners)", "session", "read"),
    ("POST", "/api/spaces/{id}/hooks", "integrations", "Make a gateway hook and its agent connection (owners, recent sign-in; secret shown once)", "session", "write"),
    ("PUT", "/api/spaces/{id}/hooks/{hook}", "integrations", "Replace a gateway hook's rules (owners, recent sign-in)", "session", "write"),
    ("DELETE", "/api/spaces/{id}/hooks/{hook}", "integrations", "Revoke a gateway hook and its connection", "session", "write"),
    ("GET", "/api/spaces/{id}/issuers", "integrations", "Identity issuers a space trusts for agent tokens, with their mappings (owners)", "session", "read"),
    ("POST", "/api/spaces/{id}/issuers", "integrations", "Trust an identity issuer (owners, recent sign-in; keys found by discovery)", "session", "write"),
    ("DELETE", "/api/spaces/{id}/issuers/{issuer}", "integrations", "Stop trusting an issuer; tokens exchanged through it end", "session", "write"),
    ("POST", "/api/spaces/{id}/issuers/{issuer}/mappings", "integrations", "Map an outside identity (claims) to an agent connection (owners, recent sign-in)", "session", "write"),
    ("DELETE", "/api/spaces/{id}/issuers/{issuer}/mappings/{mapping}", "integrations", "Remove a mapping; tokens it got end", "session", "write"),
    ("GET", "/api/spaces/{id}/approvals", "integrations", "Approval channels of a space (Slack, Teams, email, push approval); no secrets", "session", "read"),
    ("PUT", "/api/spaces/{id}/approvals", "integrations", "Set approval channels (owners, recent sign-in)", "session", "write"),
    ("GET", "/api/approval-requests", "integrations", "Push approval requests waiting for the signed-in person", "session", "read"),
    ("GET", "/api/approval-requests/{id}", "integrations", "One push approval request (its person only)", "session", "read"),
    ("POST", "/api/approval-requests/{id}/decline", "integrations", "Decline a push approval request (the changeset stays pending)", "session", "write"),
    ("PUT", "/api/spaces/{id}/trust", "spaces", "Set the overwrite guard, decay and window (owners; receipt)", "session", "write"),
    ("GET", "/api/spaces/{id}/approvers", "spaces", "Approver scorecards: decisions, approvals later reverted or overwritten (owners, auditors)", "session", "read"),
    ("GET", "/api/spaces/{id}/people/{user}/exposure", "spaces", "Exposure budgets of a person agents act for, with what all their agents used", "session", "read"),
    ("PUT", "/api/spaces/{id}/people/{user}/exposure", "spaces", "Set a person's exposure budgets (owners; receipt)", "session", "write"),
    ("POST", "/api/spaces/{id}/lake", "spaces", "Create", "session", "write"),
    ("POST", "/api/spaces/{id}/lake/test", "spaces", "Try a connection's settings; nothing is stored (owners)", "session", "write"),
    ("DELETE", "/api/spaces/{id}/lake/{conn}", "spaces", "Revoke", "session", "write"),
    ("POST", "/api/spaces/{id}/lake/{conn}/test", "spaces", "Test", "session", "write"),
    ("PUT", "/api/spaces/{id}/lake/{conn}/write-credential", "spaces", "Set or remove a linked connection's write credential (owners; sealed, never shown)", "session", "write"),
    ("POST", "/api/spaces/{id}/lake/{conn}/oauth/start", "spaces", "Start connecting a Google or Microsoft account to a connection (owners; the refresh token is sealed)", "session", "write"),
    ("GET", "/api/lake/oauth/callback", "spaces", "Where the account provider sends the owner back; seals the refresh token", "session", "write"),
    ("GET", "/api/spaces/{id}/lake/{conn}/labels", "spaces", "Column labels of a lake connection (masks for agents' reads)", "session", "read"),
    ("PUT", "/api/spaces/{id}/lake/{conn}/labels", "spaces", "Set a lake connection's column labels (owners; receipt)", "session", "write"),
    ("GET", "/api/workbooks/{id}/sources", "workbooks", "Linked tables with freshness, write-back and schedule", "session", "read"),
    ("POST", "/api/workbooks/{id}/sources", "workbooks", "Link a source's table, view or files, or the result of a query, as a table (read receipt)", "session", "write"),
    ("GET", "/api/workbooks/{id}/sources/connections", "workbooks", "Connections a table can be linked from", "session", "read"),
    ("GET", "/api/workbooks/{id}/sources/browse", "workbooks", "Tables and views a connection's read credential may select", "session", "read"),
    ("POST", "/api/workbooks/{id}/sources/preview", "workbooks", "The first rows and the columns of a source's table, files or query; nothing is added", "session", "write"),
    ("DELETE", "/api/workbooks/{id}/sources/{link}", "workbooks", "Unlink a table (the table stays)", "session", "write"),
    ("POST", "/api/workbooks/{id}/sources/{link}/refresh", "workbooks", "Read a linked table again and merge it by key", "session", "write"),
    ("PUT", "/api/workbooks/{id}/sources/{link}/writeback", "workbooks", "Turn write-back to the source on or off (owners; receipt)", "session", "decide"),
    ("GET", "/api/workbooks/{id}/sources/{link}/writeback", "workbooks", "What is missing before write-back can be turned on (owners)", "session", "decide"),
    ("POST", "/api/workbooks/{id}/sources/{link}/marker", "workbooks", "Make the marker table at a Postgres source (owners, recent sign-in)", "session", "decide"),
    ("POST", "/api/workbooks/{id}/sources/{link}/send", "workbooks", "Send the changes that wait for a table to its source (people who may decide; digest of what was reviewed)", "session", "decide"),
    ("POST", "/api/workbooks/{id}/sources/{link}/cancel", "workbooks", "Stop the refresh that runs now; nothing is changed", "session", "write"),
    ("PUT", "/api/workbooks/{id}/sources/{link}/schedule", "workbooks", "Schedule refreshes of a linked table", "session", "write"),
    ("DELETE", "/api/workbooks/{id}/sources/{link}/drift", "workbooks", "Dismiss the flag that rows changed at the source outside the ledger", "session", "write"),
    ("GET", "/api/orgs", "orgs", "List orgs", "session", "read"),
    ("POST", "/api/orgs", "orgs", "Create org", "session", "write"),
    ("PATCH", "/api/orgs/{id}", "orgs", "Rename org", "session", "write"),
    ("GET", "/api/orgs/{id}/members", "orgs", "Org members", "session", "read"),
    ("PATCH", "/api/orgs/{id}/members/{user}", "orgs", "Set org role", "session", "write"),
    ("DELETE", "/api/orgs/{id}/members/{user}", "orgs", "Remove org member", "session", "write"),
    ("GET", "/api/orgs/{id}/invites", "orgs", "List invites", "session", "read"),
    ("POST", "/api/orgs/{id}/invites", "orgs", "Create invite", "session", "write"),
    ("DELETE", "/api/orgs/{id}/invites/{invite}", "orgs", "Revoke invite", "session", "write"),
    ("GET", "/api/orgs/{id}/audit", "orgs", "Org audit", "session", "read"),
    ("GET", "/api/orgs/{id}/usage", "orgs", "Org usage", "session", "read"),
    ("PUT", "/api/spaces/{id}/quota", "spaces", "Set space quota", "session", "write"),
    ("PUT", "/api/spaces/{id}/profiles", "spaces", "Set space profiles", "session", "write"),
    ("GET", "/api/workbooks/{id}/profiles", "workbooks", "Workbook profiles", "session", "read"),
    ("GET", "/api/admin/usage", "admin", "Instance usage", "session", "read"),
    ("GET", "/api/spaces/{id}/library", "spaces", "List", "session", "read"),
    ("POST", "/api/spaces/{id}/library", "spaces", "Publish entry", "session", "write"),
    ("GET", "/api/spaces/{id}/library/{entry}", "spaces", "Entry", "session", "read"),
    ("PATCH", "/api/spaces/{id}/library/{entry}", "spaces", "Change entry", "session", "write"),
    ("POST", "/api/workbooks/{id}/library", "workbooks", "Use entry", "session", "write"),
    ("GET", "/api/workbooks/{id}/shareable", "workbooks", "Shareable", "session", "read"),
    ("PATCH", "/api/users/{id}", "users", "Update user", "session", "write"),
    ("GET", "/api/workbooks/{id}/export", "workbooks", "Export", "session", "read"),
    ("GET", "/api/workbooks/{id}/downloads/{download}", "workbooks", "Download", "session", "read"),
    ("DELETE", "/api/workbooks/{id}/uploads/{upload}", "workbooks", "Cancel upload", "session", "write"),
    ("POST", "/api/workbooks/{id}/uploads/{upload}/preview", "workbooks", "Preview upload", "session", "write"),
    ("POST", "/api/workbooks/{id}/uploads/{upload}/import", "workbooks", "Import upload", "session", "write"),
    ("GET", "/api/workbooks/{id}/jobs/{job}", "workbooks", "Job status", "session", "read"),
    ("DELETE", "/api/workbooks/{id}/jobs/{job}", "workbooks", "Cancel job", "session", "write"),
    ("GET", "/api/workbooks/{id}/runtime", "workbooks", "Runtime status handler", "session", "read"),
    ("POST", "/api/workbooks/{id}/runtime", "workbooks", "Runtime action", "session", "write"),
    ("GET", "/api/admin/resources", "admin", "Resources", "session", "read"),
    ("GET", "/api/admin/sessions", "admin", "Sessions", "session", "read"),
    ("POST", "/api/admin/backups", "admin", "Create backup", "session", "write"),
    ("GET", "/api/admin/backups", "admin", "List backups", "session", "read"),
    ("DELETE", "/api/admin/backups/{name}", "admin", "Delete backup", "session", "write"),
    ("GET", "/api/admin/backups/status", "admin", "Backup schedule and the last attempt", "session", "read"),
    ("GET", "/api/admin/backups/{name}/verify", "admin", "Check a backup against its manifest", "session", "read"),
    ("GET", "/api/admin/controls", "admin", "Controls report: members and roles, agent connections, service tokens, configuration changes, backups (instance admins)", "session", "read"),
    ("GET", "/api/orgs/{id}/controls", "orgs", "Controls report of one organization (organization admins)", "session", "read"),
    ("GET", "/api/workbooks/{id}/evidence", "workbooks", "Evidence pack of a workbook over a period (owners and auditors)", "session", "read"),
    ("GET", "/api/spaces/{id}/evidence", "spaces", "Evidence pack of a space over a period (owners and auditors)", "session", "read"),
    ("GET", "/api/spaces/{id}/assurance", "spaces", "Agent Change Assurance Report of a space over a period: signed HTML (owners and auditors)", "session", "read"),
    ("GET", "/api/admin/audit", "admin", "Instance audit", "session", "read"),
    ("GET", "/api/admin/diagnostics", "admin", "Endpoint", "session", "read"),
    ("GET", "/api/assistant", "agents", "The caller's assistant settings: whether a key is set and how it ends, the model, the providers offered", "session", "read"),
    ("PUT", "/api/assistant/keys/{provider}", "agents", "Save the caller's own provider key (sealed, never returned)", "session", "write"),
    ("DELETE", "/api/assistant/keys/{provider}", "agents", "Remove the caller's provider key", "session", "write"),
    ("PUT", "/api/assistant/model", "agents", "Choose the assistant's model", "session", "write"),
    ("GET", "/api/agents", "agents", "List", "session", "read"),
    ("POST", "/api/agents", "agents", "Create", "session", "write"),
    ("POST", "/api/agents/key-clients", "agents", "Create", "session", "write"),
    ("DELETE", "/api/agents/{id}", "agents", "Revoke", "session", "write"),
    ("PATCH", "/api/agents/{id}", "agents", "Change label and read budget", "session", "write"),
    ("GET", "/api/agents/{id}/activity", "agents", "Activity", "session", "read"),
    ("GET", "/api/agents/{id}/usage", "agents", "Read usage against budget", "session", "read"),
    ("GET", "/api/agents/{id}/exposure", "agents", "Exposure budgets and what the connection used of each", "session", "read"),
    ("PUT", "/api/agents/{id}/exposure", "agents", "Replace exposure budgets (receipt)", "session", "write"),
    ("GET", "/api/agents/{id}/trust", "agents", "Earned record per column (kept, rejected, reverted, overwritten)", "session", "read"),
    ("GET", "/api/agents/{id}/proposals", "agents", "Proposals", "session", "read"),
    ("POST", "/api/agents/{id}/proposals/{proposal}", "agents", "Decide", "session", "decide"),
    ("GET", "/api/changesets", "changesets", "Inbox: changes waiting for this person; ?state=decided lists the changes decided most recently", "session", "read"),
    ("POST", "/api/tour/sample", "tour", "Sample agent change for the guided tour (people; pending, never applied)", "session", "write"),
    ("POST", "/api/changesets/approve", "changesets", "Approve several changesets in one sign-off", "session", "decide"),
    ("POST", "/api/runs/revert/plan", "changesets", "The applied changesets of an agent run, newest first, with their revert plans", "session", "read"),
    ("POST", "/api/runs/revert", "changesets", "Revert an agent run as one reviewed operation, newest first, stopping at the first conflict", "session", "write"),
    ("POST", "/api/publish/{id}", "publish", "Decide", "session", "decide"),
    ("GET", "/api/oauth/requests/{id}", "oauth", "Request info", "session", "read"),
    ("POST", "/api/oauth/consent", "oauth", "Consent", "session", "write"),
    ("GET", "/api/passkeys", "passkeys", "List", "session", "read"),
    ("DELETE", "/api/passkeys/{id}", "passkeys", "Remove", "session", "write"),
    ("POST", "/api/passkeys/register/start", "passkeys", "Register start", "session", "write"),
    ("POST", "/api/passkeys/register/finish", "passkeys", "Register finish", "session", "write"),
    ("POST", "/api/passkeys/decision-challenge", "passkeys", "Decision challenge", "session", "write"),
    ("POST", "/api/passkeys/batch-challenge", "passkeys", "Batch decision challenge", "session", "write"),
    ("GET", "/api/admin/receipts", "admin", "Admin receipts", "session", "read"),
    ("GET", "/api/receipt-feeds", "integrations", "Receipt feeds the caller manages", "session", "read"),
    ("POST", "/api/receipt-feeds", "integrations", "Make a receipt feed of a space (owners) or of every receipt (instance admins); token and signing secret shown once", "session", "write"),
    ("DELETE", "/api/receipt-feeds/{id}", "integrations", "Revoke a receipt feed", "session", "write"),
    ("GET", "/api/admin/receipts/{seq}/proof", "admin", "Proof bundle of any receipt: inclusion proof, checkpoint, keys (instance admins)", "session", "read"),
    ("GET", "/api/admin/log", "admin", "Receipt log: checkpoints, witnesses, anchors, keys, self-verification (instance admins)", "session", "read"),
    ("POST", "/api/admin/log/verify", "admin", "Verify the receipts, log, signatures and anchors now, from the first receipt (instance admins)", "session", "write"),
    ("POST", "/api/admin/keys/rotate", "admin", "Rotate key", "session", "write"),
    ("GET", "/api/workbooks/{id}/changesets", "workbooks", "List", "session", "read"),
    ("GET", "/api/workbooks/{id}/checks", "workbooks", "List tie-out checks", "session", "read"),
    ("POST", "/api/workbooks/{id}/checks", "workbooks", "Add a tie-out check", "session", "write"),
    ("POST", "/api/workbooks/{id}/checks/run", "workbooks", "Run the tie-out checks on the data now", "session", "read"),
    ("PUT", "/api/workbooks/{id}/checks/{check}", "workbooks", "Change a tie-out check", "session", "write"),
    ("DELETE", "/api/workbooks/{id}/checks/{check}", "workbooks", "Remove a tie-out check", "session", "write"),
    ("GET", "/api/workbooks/{id}/locks", "workbooks", "List period locks", "session", "read"),
    ("POST", "/api/workbooks/{id}/locks", "workbooks", "Lock a period (receipt with its proof)", "session", "decide"),
    ("DELETE", "/api/workbooks/{id}/locks/{lock}", "workbooks", "Remove a period lock", "session", "decide"),
    ("GET", "/api/workbooks/{id}/locks/{lock}/verify", "workbooks", "Verify a period lock's proof", "session", "read"),
    ("GET", "/api/workbooks/{id}/figures", "workbooks", "List key figures with their values now", "session", "read"),
    ("POST", "/api/workbooks/{id}/figures", "workbooks", "Pin a key figure (receipt)", "session", "decide"),
    ("GET", "/api/workbooks/{id}/figures/ai-off", "workbooks", "Key figures without the changes agents applied in a period (nothing written)", "session", "read"),
    ("PUT", "/api/workbooks/{id}/figures/{figure}", "workbooks", "Change a key figure (receipt)", "session", "decide"),
    ("DELETE", "/api/workbooks/{id}/figures/{figure}", "workbooks", "Unpin a key figure (receipt)", "session", "decide"),
    ("GET", "/api/workbooks/{id}/figures/{figure}/explain", "workbooks", "Split a key figure's move in a period by writer (nothing written)", "session", "read"),
    ("GET", "/api/workbooks/{id}/descriptions", "workbooks", "Get", "session", "read"),
    ("PUT", "/api/workbooks/{id}/descriptions", "workbooks", "Put", "session", "write"),
    ("POST", "/api/workbooks/{id}/descriptions/dbt", "workbooks", "Dbt", "session", "write"),
    ("GET", "/api/workbooks/{id}/labels", "workbooks", "Column labels", "session", "read"),
    ("PUT", "/api/workbooks/{id}/labels", "workbooks", "Set column labels", "session", "write"),
    ("GET", "/api/workbooks/{id}/sheet-labels", "workbooks", "Labelled sheet ranges (masked for agents above their label)", "session", "read"),
    ("PUT", "/api/workbooks/{id}/sheet-labels", "workbooks", "Label a sheet range (editors)", "session", "write"),
    ("GET", "/api/workbooks/{id}/regions", "workbooks", "List", "session", "read"),
    ("POST", "/api/workbooks/{id}/regions", "workbooks", "Add", "session", "write"),
    ("PATCH", "/api/workbooks/{id}/regions/{region}", "workbooks", "Update", "session", "write"),
    ("DELETE", "/api/workbooks/{id}/regions/{region}", "workbooks", "Remove", "session", "write"),
    ("GET", "/api/workbooks/{id}/changesets/{changeset}", "workbooks", "Get", "session", "read"),
    ("POST", "/api/workbooks/{id}/changesets/{changeset}/decide", "workbooks", "Decide", "session", "decide"),
    ("POST", "/api/workbooks/{id}/changesets/{changeset}/revert", "workbooks", "Revert (with plan_digest: only the rows later work left untouched)", "session", "write"),
    ("GET", "/api/workbooks/{id}/changesets/{changeset}/revert-plan", "workbooks", "Three-way revert plan: untouched rows and conflicts per cell", "session", "read"),
    ("GET", "/api/workbooks/{id}/changesets/{changeset}/receipt", "workbooks", "Proof bundle of a change's receipt (which=change|revert): inclusion proof, checkpoint, keys", "session", "read"),
    ("POST", "/api/workbooks/{id}/changesets/{changeset}/sample", "workbooks", "Draw the sample of a sampled sign-off (seed committed first)", "session", "decide"),
    ("PUT", "/api/workbooks/{id}/changesets/{changeset}/sample", "workbooks", "Mark sampled rows correct or wrong", "session", "decide"),
    ("GET", "/api/workbooks/{id}/changesets/{changeset}/reads", "workbooks", "Read proof: the leaves, Merkle root, inclusion proofs and row ids the agent read", "session", "read"),
    ("POST", "/api/workbooks/{id}/changesets/{changeset}/sample/expand", "workbooks", "Draw the next look of a sequential sample (same seed, more rows)", "session", "decide"),
    ("GET", "/ws/{id}", "ws", "Websocket", "session", "read"),
    ("GET", "/api/config", "config", "Config", "none", "read"),
    ("GET", "/healthz", "healthz", "Healthz", "none", "read"),
    ("GET", "/readyz", "readyz", "Readyz", "none", "read"),
    ("GET", "/metrics", "metrics", "Endpoint", "none", "read"),
    ("POST", "/api/auth/setup", "auth", "Setup", "none", "write"),
    ("POST", "/api/auth/login", "auth", "Login", "none", "write"),
    ("POST", "/api/auth/local/redeem", "auth", "Redeem local", "none", "write"),
    ("GET", "/.well-known/alephgrid/receipts.pub", "well-known", "Receipts pub", "none", "read"),
    ("GET", "/feeds/receipts", "integrations", "Pull receipts after a sequence number, with the cursor to ask from next (feed token)", "feed", "read"),
    ("GET", "/.well-known/alephgrid/log.pub", "well-known", "Checkpoint keys of the receipt log (C2SP verifier key, ML-DSA-65, SLH-DSA) and witnesses", "none", "read"),
    ("GET", "/.well-known/alephgrid/evidence.pub", "well-known", "The key that signs evidence pack and backup manifests", "none", "read"),
    ("GET", "/.well-known/alephgrid/signing-keys.json", "well-known", "Every signing key and its use, signed by the root key (SLH-DSA), with retired keys", "none", "read"),
    ("GET", "/log/checkpoint", "log", "The published checkpoint of the receipt log (C2SP signed note with witness cosignatures)", "none", "read"),
    ("GET", "/api/verify/{hash}", "verify", "A public receipt (changes and decisions only) in plain words, with its log entry, proofs, checkpoints, witnesses and anchors; no names unless the space shows them; 60 a minute per client", "none", "read"),
    ("GET", "/verify/r/{hash}", "verify", "The public receipt page: checks a receipt against the log in the browser", "none", "read"),
    ("GET", "/log/tile/{*path}", "log", "A hash tile of the receipt log (C2SP tlog-tiles); entry bundles for instance admins", "none", "read"),
    ("GET", "/log/proof/inclusion", "log", "Inclusion proof of leaf index in the tree of size", "none", "read"),
    ("GET", "/log/proof/consistency", "log", "Consistency proof from the tree of old to the tree of new", "none", "read"),
    ("POST", "/log/cosign", "log", "A polling witness's cosignature of a checkpoint (a signed note); only configured witness keys count", "none", "write"),
    ("GET", "/.well-known/jwks.json", "well-known", "Jwks", "none", "read"),
    ("GET", "/.well-known/oauth-authorization-server", "well-known", "As metadata", "none", "read"),
    ("GET", "/.well-known/oauth-protected-resource", "well-known", "Resource metadata", "none", "read"),
    ("GET", "/.well-known/oauth-protected-resource/mcp", "well-known", "Resource metadata", "none", "read"),
    ("POST", "/mcp", "agents", "MCP endpoint (JSON-RPC; tools listed under x-mcp-tools)", "agent", "read"),
    ("GET", "/mcp", "agents", "MCP server-sent stream (not offered: 405)", "agent", "read"),
    ("DELETE", "/mcp", "agents", "MCP session end (stateless: 405)", "agent", "read"),
    ("POST", "/hooks/{id}", "integrations", "Pre-execution hook: a gateway asks before a tool runs; a write becomes a pending changeset (the hook's own credential)", "hook", "propose"),
    ("POST", "/hooks/{id}/{phase}", "integrations", "Pre-execution hook at a per-phase path (only pre decides)", "hook", "propose"),
    ("GET", "/hooks/{id}/{phase}", "integrations", "Health answer for gateways that poll one", "none", "read"),
    ("POST", "/wrap/v1/tools", "integrations", "alephgrid wrap: how each of a wrapped MCP server's tools is treated (a wrap hook's token); runs nothing", "hook", "read"),
    ("POST", "/wrap/v1/call", "integrations", "alephgrid wrap: the decision for one tool call; a write becomes a pending changeset (a wrap hook's token)", "hook", "propose"),
    ("POST", "/wrap/v1/status", "integrations", "alephgrid wrap: a changeset the wrap hook proposed (a wrap hook's token)", "hook", "read"),
    ("GET", "/oauth/authorize", "oauth", "Authorize", "none", "read"),
    ("POST", "/oauth/token", "oauth", "Token", "none", "write"),
    ("POST", "/oauth/revoke", "oauth", "Revoke", "none", "write"),
    ("POST", "/oauth/bc-authorize", "oauth", "Push approval request (OpenID CIBA, poll mode): an agent asks a named person to decide on its changeset", "agent", "propose"),
    ("POST", "/api/auth/logout", "auth", "Logout", "none", "write"),
    ("GET", "/api/auth/oidc/start", "auth", "Oidc start", "none", "read"),
    ("GET", "/api/auth/oidc/callback", "auth", "Oidc callback", "none", "read"),
    ("POST", "/api/invites/lookup", "invites", "Lookup invite", "none", "write"),
    ("POST", "/api/invites/accept", "invites", "Accept invite", "none", "write"),
    ("POST", "/api/admin/scim/token", "admin", "New SCIM token", "session", "write"),
    ("GET", "/scim/v2/ServiceProviderConfig", "scim", "Service provider config", "scim", "read"),
    ("GET", "/scim/v2/ResourceTypes", "scim", "Resource types", "scim", "read"),
    ("GET", "/scim/v2/Schemas", "scim", "Schemas", "scim", "read"),
    ("GET", "/scim/v2/Users", "scim", "List users", "scim", "read"),
    ("POST", "/scim/v2/Users", "scim", "Create user", "scim", "write"),
    ("GET", "/scim/v2/Users/{id}", "scim", "Get user", "scim", "read"),
    ("PUT", "/scim/v2/Users/{id}", "scim", "Replace user", "scim", "write"),
    ("PATCH", "/scim/v2/Users/{id}", "scim", "Patch user", "scim", "write"),
    ("DELETE", "/scim/v2/Users/{id}", "scim", "Deactivate user", "scim", "write"),
    ("GET", "/scim/v2/Groups", "scim", "List groups", "scim", "read"),
    ("POST", "/scim/v2/Groups", "scim", "Create group", "scim", "write"),
    ("GET", "/scim/v2/Groups/{id}", "scim", "Get group", "scim", "read"),
    ("PUT", "/scim/v2/Groups/{id}", "scim", "Replace group", "scim", "write"),
    ("PATCH", "/scim/v2/Groups/{id}", "scim", "Patch group", "scim", "write"),
    ("DELETE", "/scim/v2/Groups/{id}", "scim", "Delete group", "scim", "write"),
    ("GET", "/api/workbooks/{id}/regions/{region}/rows", "workbooks", "Region rows", "session", "read"),
    ("POST", "/api/workbooks/{id}/regions/{region}/refresh", "workbooks", "Refresh lake region", "session", "write"),
    ("GET", "/.well-known/alephgrid/keys.json", "well-known", "Ticket keys", "none", "read"),
    ("POST", "/internal/cluster/epoch", "cluster", "Peer epoch", "ticket", "write"),
    ("GET", "/api/admin/sso", "admin", "Single sign-on settings", "session", "read"),
    ("PUT", "/api/admin/sso", "admin", "Save single sign-on", "session", "write"),
    ("DELETE", "/api/admin/sso", "admin", "Remove saved single sign-on", "session", "write"),
    // The realms module (EA.8): listed only when the server is built with it.
    ("GET", "/api/admin/realms", "admin", "List realms", "session", "read"),
    ("POST", "/api/admin/realms", "admin", "Create a realm", "session", "write"),
    ("POST", "/api/admin/realms/{slug}/state", "admin", "Disable or enable a realm", "session", "write"),
    ("POST", "/api/admin/realms/move-org", "admin", "Move an organization to another realm", "session", "write"),
    ("ANY", "/realms/{slug}", "realms", "A realm's own API and pages (every route of this document, under /realms/{slug})", "none", "read"),
    ("ANY", "/realms/{slug}/{*rest}", "realms", "A realm's own API and pages (every route of this document, under /realms/{slug})", "none", "read"),
    ("GET", "/.well-known/oauth-authorization-server/realms/{slug}", "well-known", "A realm's authorization server metadata", "none", "read"),
    ("GET", "/.well-known/oauth-protected-resource/realms/{slug}/mcp", "well-known", "A realm's protected resource metadata", "none", "read"),
];

fn parameters(path: &str) -> Vec<Value> {
    path.split('/')
        .filter_map(|s| s.strip_prefix('{').and_then(|s| s.strip_suffix('}')).map(|s| s.trim_start_matches('*')))
        .map(|name| json!({ "name": name, "in": "path", "required": true, "schema": { "type": "string" } }))
        .collect()
}

/// Query parameters of the routes that take them.
fn query_parameters(path: &str) -> Vec<Value> {
    let q = |name: &str, kind: &str, description: &str| json!({ "name": name, "in": "query", "required": false, "schema": { "type": kind }, "description": description });
    let period = || {
        vec![
            q("from", "integer", "Start of the period, ms since the epoch (inclusive). Default: 90 days before `to`."),
            q("to", "integer", "End of the period, ms since the epoch (inclusive). Default: now."),
        ]
    };
    if path.ends_with("/evidence") {
        period()
    } else if path.ends_with("/assurance") {
        let mut v = period();
        v.push(q("origin", "string", "The public address for verify links, when the server has none configured."));
        v
    } else if path == "/feeds/receipts" {
        vec![q("after", "integer", "Receipts after this sequence number (default: where the feed starts)."), q("limit", "integer", "At most this many (1 to 500, default 100).")]
    } else if path == "/log/proof/inclusion" {
        vec![q("index", "integer", "The leaf (receipt number minus one)."), q("size", "integer", "The tree size (a checkpoint's).")]
    } else if path == "/log/proof/consistency" {
        vec![q("old", "integer", "The smaller tree size."), q("new", "integer", "The larger tree size.")]
    } else if path.ends_with("/receipt") {
        vec![q("which", "string", "`change` (default) or `revert`.")]
    } else if path.ends_with("/controls") {
        let mut v = vec![q("format", "string", "`json` (default) or `csv`."), q("section", "string", "With csv: spaces, members, agents, tokens, changes or backups.")];
        v.extend(period());
        v
    } else {
        Vec::new()
    }
}

/// The OpenAPI 3.1 document for a server at `base`.
pub fn document(base: &str) -> Value {
    let mut paths = Map::new();
    for (method, path, tag, summary, auth, risk) in ROUTES {
        if !cfg!(feature = "realms") && path.contains("realms") {
            continue;
        }
        let entry = paths.entry(path.to_string()).or_insert_with(|| json!({}));
        let security = match *auth {
            "none" => json!([]),
            "agent" => json!([{ "agentToken": [] }, { "oauth": ["read"] }]),
            "scim" => json!([{ "scimToken": [] }]),
            "ticket" => json!([{ "ticket": [] }]),
            "hook" => json!([{ "hookSecret": [] }, { "hookSignature": [] }]),
            "feed" => json!([{ "feedToken": [] }]),
            _ => json!([{ "session": [] }, { "serviceToken": [] }]),
        };
        let mut op = json!({
            "tags": [tag],
            "summary": summary,
            "operationId": format!("{}_{}", method.to_lowercase(), path.trim_matches('/').replace(['/', '{', '}', '.', '-', '*'], "_")),
            "security": security,
            "x-risk": risk,
            "responses": {
                "200": { "description": "OK" },
                "204": { "description": "Done" },
                "400": { "description": "Bad request", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } } },
                "401": { "description": "Sign in" },
                "404": { "description": "Not found (also when the caller may not see it)" }
            }
        });
        let mut params = parameters(path);
        params.extend(query_parameters(path));
        if !params.is_empty() {
            op["parameters"] = Value::Array(params);
        }
        if path.ends_with("/evidence") {
            op["responses"]["200"] = json!({ "description": "The evidence pack: a zip archive with a README on how to verify it", "content": { "application/zip": { "schema": { "type": "string", "format": "binary" } } } });
        } else if path.ends_with("/assurance") {
            op["responses"]["200"] = json!({ "description": "The report: one HTML file, signed by the evidence key; check it with alephgrid assurance verify", "content": { "text/html": { "schema": { "type": "string" } } } });
        } else if path.ends_with("/controls") {
            op["responses"]["200"] = json!({ "description": "The controls report", "content": { "application/json": { "schema": { "type": "object" } }, "text/csv": { "schema": { "type": "string" } } } });
        }
        if matches!(*method, "POST" | "PUT" | "PATCH") {
            op["requestBody"] = json!({ "content": { "application/json": { "schema": { "type": "object" } } } });
        }
        if *method == "ANY" {
            for m in ["get", "post", "put", "patch", "delete"] {
                let mut o = op.clone();
                o["operationId"] = json!(format!("{m}_{}", path.trim_matches('/').replace(['/', '{', '}', '.', '-', '*'], "_")));
                entry[m] = o;
            }
        } else {
            entry[method.to_lowercase()] = op;
        }
    }
    json!({
        "openapi": "3.1.0",
        "info": {
            "title": "Alephgrid",
            "version": env!("CARGO_PKG_VERSION"),
            "description": "Agents propose, people decide. Every operation is authorized in one place (capabilities and risk); service tokens and agents only read or propose."
        },
        "servers": [{ "url": base }],
        "paths": paths,
        "components": {
            "securitySchemes": {
                "session": { "type": "apiKey", "in": "cookie", "name": "__Host-alephgrid_session", "description": "A person's browser session; changes also need the X-Alephgrid-CSRF header." },
                "serviceToken": { "type": "http", "scheme": "bearer", "description": "agt_… service token (read-only)." },
                "ticket": { "type": "http", "scheme": "bearer", "description": "A PASETO v4.public ticket from a trusted node (keys at /.well-known/alephgrid/keys.json)." },
                "scimToken": { "type": "http", "scheme": "bearer", "description": "ags_… SCIM provisioning token (POST /api/admin/scim/token)." },
                "hookSecret": { "type": "http", "scheme": "bearer", "description": "A gateway hook's bearer secret (or ?key= for gateways that send no headers)." },
                "feedToken": { "type": "http", "scheme": "bearer", "description": "agf_… receipt feed token (POST /api/receipt-feeds)." },
                "hookSignature": { "type": "apiKey", "in": "header", "name": "X-Alephgrid-Signature", "description": "An HMAC-SHA256 of the body with the hook's secret, in the gateway's own signature header (https://github.com/alephgrid/alephgrid/blob/main/docs/INTEGRATIONS.md)." },
                "agentToken": { "type": "http", "scheme": "bearer", "description": "agc_… agent connection (loopback only unless allowed), or ago_… OAuth access token." },
                "oauth": {
                    "type": "oauth2",
                    "flows": {
                        "authorizationCode": { "authorizationUrl": format!("{base}/oauth/authorize"), "tokenUrl": format!("{base}/oauth/token"), "scopes": { "read": "Read workbooks and lake data", "propose": "Propose changes for a person to decide" } },
                        "clientCredentials": { "tokenUrl": format!("{base}/oauth/token"), "scopes": { "read": "Read", "propose": "Propose" }, "x-also": "urn:ietf:params:oauth:grant-type:token-exchange (RFC 8693) for agent identities from trusted issuers" }
                    }
                }
            },
            "schemas": {
                "Error": { "type": "object", "properties": { "error": { "type": "string" } }, "required": ["error"] }
            }
        },
        "x-websocket": { "path": "/ws/{id}", "description": "Workbook operations (web/src/protocol.ts); each is authorized by ops::authorize with its capabilities and risk." },
        "x-mcp-tools": crate::mcp::tool_list(),
    })
}

/// `GET /api/openapi.json`
pub async fn endpoint(axum::extract::State(state): axum::extract::State<crate::state::Shared>) -> axum::Json<Value> {
    let base = state.auth.config.public_url.clone().unwrap_or_default();
    axum::Json(document(&base))
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_route_is_described() {
        let src = include_str!("http.rs");
        let mut missing = Vec::new();
        for line in src.lines() {
            let Some(rest) = line.trim().strip_prefix(".route(\"") else { continue };
            let path = &rest[..rest.find('"').unwrap()];
            if path == "/api/openapi.json" {
                continue;
            }
            if !super::ROUTES.iter().any(|r| r.1 == path) {
                missing.push(path.to_string());
            }
        }
        assert!(missing.is_empty(), "routes missing from openapi.rs: {missing:?}");
    }
}
