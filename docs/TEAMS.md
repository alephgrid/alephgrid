# Teams: organizations, spaces, sign-in and roles

Code: `crates/alephgrid-server/src/auth/` (store, roles, OIDC,
routes), the guards in `http.rs` and the per-operation check in `ws.rs`. Tests:
`crates/alephgrid-server/tests/teams.rs`, `web/e2e/teams.spec.ts`.

## Objects

| Object | Lives in | Notes |
|---|---|---|
| Organization | control database | Members are `admin` or `member`. The first start creates the *Default organization*. |
| Space | control database | Belongs to one organization; holds workbooks; grants roles. The first start creates *General*. |
| Workbook | its directory | `workbook.json` names its `space`. Its data never enters the control database. |
| User | control database | Email (unique, case-insensitive), name, Argon2id password hash and/or an identity-provider identity (issuer + subject), the groups of the last sign-in. |
| Session | control database | Keyed hash of the cookie secret, user, expiry. |
| Service token | control database | One space, read-only (`viewer`), an expiry (at most 366 days); keyed hash of its secret. |
| Invitation | control database | Organization role, optionally a space role, an email, an expiry (1–30 days); keyed hash of its secret. |
| Audit event | control database | Actor, action, organization/space/workbook, outcome, detail. |

The control database is `<data-dir>/.control/control.duckdb`. Backups (`backup.rs`, format 2) copy
it from one transaction after the workbooks, with its checksum in the manifest; restore verifies it.

## Migration from workspaces

At every start `state::migrate_to_spaces` makes sure each workbook belongs to a space; once done
it changes nothing:

1. Create the default organization and its *General* space if they do not exist.
2. Each workspace of `workspaces.json` becomes a space with the same id (a clashing name gets a
   ` (2)` suffix).
3. Each workbook, live or in the trash, without a known space joins its former workspace's
   space, otherwise *General*.
4. `workspaces.json` moves to `.control/workspaces.json.migrated`.

Every step can be repeated, so a crash midway is finished by the next start. A format-1 backup
(made before spaces) restores `workspaces.json`, and the next start migrates it.

## Who is asking

`--auth local` (default) has no sign-in: every request is the *local* principal, with every right.
The server refuses to bind a non-loopback interface in this mode unless `--unsafe-no-auth`.

`--auth accounts` requires a principal on every route except `/api/config`, `/api/auth/*` and the
invitation lookup/accept routes:

* **Session cookie** `alephgrid_session`: `HttpOnly`, `SameSite=Lax`, `Secure` when `--public-url`
  is https, lasting `--session-hours` (default 12). Signing out deletes the session.
* **Service token** `Authorization: Bearer agt_<id>_<secret>`, header only. A token in a URL
  is never accepted. The scheme is matched in any case; a request whose `Authorization` header
  uses another scheme is refused, not answered from its session cookie. A token works only while
  the person who made it is enabled: disabling them (an administrator or SCIM) refuses their
  tokens at once and ends connections that use them, and enabling them again lets the tokens
  work again, unless they expired or were revoked. The space's token list marks such tokens; to
  end one for good, revoke it. Before someone leaves, have another owner make the tokens that
  must go on.
* **Only people change data and decide.** A service token reads: whatever role it was made
  with, it acts as a viewer, and deciding on what an agent proposes needs a signed-in person.
  Tokens made as `editor` before 0.5.0 keep writing only while the server runs with
  `--legacy-writing-tokens` (for one release). Each change they make is recorded in the audit log
  with `"unreviewed_automation": true`, and the server warns at start.

Setup: with no user, the server prints a one-time setup code at start (on its own console), and
`/setup` asks for it to create the **instance admin**, who is an admin of every organization and
the only one allowed to use `/api/admin/*`, create organizations or disable users. Deployments can
instead set `ALEPHGRID_BOOTSTRAP_EMAIL` and `ALEPHGRID_BOOTSTRAP_PASSWORD`.

Password sign-in gives the same answer for a wrong email and a wrong password, takes as long for
both, and refuses an email for 15 minutes after 5 failures. Passwords have at least 10
characters. The audit log records those failures and the first refusal after them, not each
later refusal, and nothing for text that is not an email address.

Changing who may do what needs a recent sign-in (`--step-up-minutes`, 60 by default), as deciding
does: organization roles and removals, space roles and removals, who decides in a space,
disabling or enabling a person, and an invitation as an organization admin or with a space role
that may decide. An older session is asked to confirm the password, or to sign in again at the
identity provider.

## Roles

A principal's role in a space is the highest of:

* `owner` for an admin of the space's organization (and for the instance admin);
* its direct role in the space;
* the roles the space grants to identity-provider groups the user was in at their last sign-in.

Only members of the space's organization receive the last two. A service token is a viewer in
its own space and has nothing elsewhere (see Sign-in for `--legacy-writing-tokens`).

| Capability | viewer | auditor | editor | owner |
|---|---|---|---|---|
| view: see the space, open and read its workbooks, their history and changesets | ✓ | ✓ | ✓ | ✓ |
| query: run read-only SQL (still `--disable-sql`, the SQL policy) | ✓ | ✓ | ✓ | ✓ |
| export: table, query and XLSX downloads | ✓ | ✓ | ✓ | ✓ |
| audit: evidence packs of a workbook or the space: receipts, changesets, decisions ([SECURITY.md](SECURITY.md#evidence-packs)) | | ✓ | | ✓ |
| edit: cells, tables, sheets, saved queries/views/analyses, imports, recalculation, stop a workbook | | | ✓ | ✓ |
| publish: function versions and pins | | | ✓ | ✓ |
| choose compute: resize a workbook to a profile granted to the space | | | | ✓ |
| create workbooks here, duplicate, rename, star, move in | | | ✓ | ✓ |
| delete workbooks (to the trash) and restore them | | | ✓ | ✓ |
| purge trashed workbooks | | | | ✓ |
| move workbooks to another space | | | | ✓ |
| decide on what agents propose (the space's deciding role, owner by default) | | | (✓) | ✓ |
| manage members, service tokens and agent connections | | | | ✓ |
| rename or delete the space | | | | ✓ |
| protect sheets and the workbook's structure, share by link | | | | ✓ |

There is one more role, commenter: it reads like a viewer and adds comments. A member or a group can
have it, and it is what a link that comments gives.

**Auditor.** A read-only role for someone who checks the work rather than does it: an internal
or external auditor, or a reviewer for a compliance team. An auditor opens workbooks, their
history and changesets, sees who has access, and exports evidence packs. An auditor never
changes data, decides on a changeset, creates agent connections or tokens, or changes a
setting: each of those needs editor or owner, and every HTTP route and WebSocket operation
checks it. Workbooks of spaces where they have no role stay "not found". Roles rank viewer,
auditor, editor, owner, and a person's highest grant wins, so someone who is both an auditor
(directly) and an editor (through a group) is an editor and does not export evidence; keep
auditors out of the groups that edit. The deciding and publishing roles, and the role an
approval rule requires, cannot be auditor or viewer, and a service token cannot be an auditor or a
commenter.
An auditor sees checks, period locks and approval rules, may run the checks and verify a lock,
and finds all of them in an evidence pack; changing them needs editor or owner.

Rules:

* A workbook inherits its space's roles; there are no per-workbook grants. Share a workbook by
  putting it in a space.
* Moving a workbook to another space needs *owner* where it is and *create* where it goes, within
  one organization. The space's owners set its locks and limits, so an editor cannot carry it to
  a space of their own to take them off.
* A proposal to publish to the lake can be decided only while the workbook is in the space that
  owns the lake connection.
* A space can be deleted only when it holds no workbooks, the trash included.
* Organization admins invite people (organization role and optionally a space role) and manage
  organization membership. Space owners grant roles to existing organization members and groups.
  An organization always keeps at least one enabled admin.
* Any organization member may create a space and becomes its owner.
* Starring is shared by everyone who can change the workbook; it is not per user yet.

### Deciding on what agents propose

People can be told where they work: a space's approval channels post notices to Slack, Teams or
email, and an agent may ask a named person to look now (push approval). Every link opens the
review page; approving happens there, under the rules below ([INTEGRATIONS.md](INTEGRATIONS.md#approvals-where-people-are)).

Agents propose changes; people decide (docs/MCP.md). By default one person with the space's
deciding role (owner, or editor when the owner allows it) approves each change, and never the
person the agent acts for unless an owner allows self-approval.

* **The guided tour's sample** (`POST /api/tour/sample`, docs/DESIGN.md "Guided tour"): its
  built-in Sample agent acts for the person taking the tour, so the sample workbook goes into a
  space of their own, "Sample space of …", made on their first sample with self-approval
  allowed and reused afterwards. Their other spaces keep their settings. An owner can turn
  self-approval off there (`PATCH /api/spaces/{id}` with `"allow_self_approval": false`; a
  later sample then makes a new space) or delete the space once it is empty.

* **Approval rules** (owners, *Settings → Approval rules*, `GET/PUT /api/spaces/{id}/policy`): an
  ordered list kept in the control database, so every node of a cluster applies the same one. The
  first rule that matches a change (its tables, kinds of change, row count, changed columns,
  taint, proposing agent) decides: `require` N approvals from different people of at least a role
  (never the person the agent acts for; the change applies on the Nth, and the review page shows
  the approvals so far), `auto_approve` (approval in advance for agents that earned it: the rule
  names a kept rate and a least number of outcomes the agent's record must meet on every column
  the change touches; never deletes, tainted runs, failing checks, or more than its row ceiling,
  1,000 by default), or `block` (refused). Rules can also match evidence that moved since the
  agent read it, and changes to rows the agent never read (read proof); a `require` rule can
  refuse those. No match: one person decides. Saving rules needs a recent sign-in and leaves a
  receipt with each rule's digest; an automatic approval's receipt names the rule, its digest,
  the bar and the records it relied on.
* **Approver scorecards** (owners and auditors, *Settings → Approver scorecards…*,
  `GET /api/spaces/{id}/approvers`): per person who decides, the changes they decided, how often
  what they approved held (not reverted, not overwritten by a person within the window), how
  often they checked a sample first, and how many approvals came within a minute.
* **Sampled check** (a `require` rule's option): above a row count, the change is approved after
  a person marks each row of a random sample correct or wrong. The seed is made after the change
  was proposed and committed in the receipt ledger first; agents never see the sample. The marks
  decide: approval, a full review the approver confirms, or rejection. The decision receipt holds
  the seed, the rows and the math.
* **Earned trust and the overwrite guard** (owners, *Settings → Overwrite guard…*,
  `GET/PUT /api/spaces/{id}/trust`): each writer earns a record per column from what happened to
  what it wrote (kept, rejected, reverted, overwritten by a person within 30 days). With the guard
  on, a change that would overwrite values a better-kept writer set is flagged on its review page
  or refused at proposal. The review page and Agent connections show the records.
* **Tie-out checks** (editors) and **period locks** (people who decide, recent sign-in), per
  workbook under *Checks and locks…*: checks must pass for a change to apply; locked periods
  cannot be changed by anyone until the lock is removed. Locks leave receipts with a proof.
* **Batch approval**: the review inbox approves several changes in one sign-off, applied in the
  order they were proposed, one receipt each; it stops at the first that cannot apply and says
  which. A passkey signs the whole list once.

## Enforcement

* Every HTTP route names the capability it needs (`http.rs`, `auth/routes.rs`), checked before any
  work. Every WebSocket operation is listed in `ws::required_caps` without a catch-all, so a new
  operation cannot compile without a decision.
* An object of a space the principal cannot see is reported as **not found** with the same message
  as a missing one: a workbook id, a space id or a token id from elsewhere reveals nothing. A
  visible object the principal lacks the capability for is **403**.
* A workbook's change history (`history`) names who made each change by principal: `local`,
  `user:<id>` or `token:<id>`.
* Uploads, downloads and jobs are scoped to their workbook, and their workbook's access is checked
  on each request.
* Open WebSocket connections recheck access whenever identities, roles, sessions, tokens or a
  workbook's space change (`Auth::bump`), and when their credential expires. Losing access sends
  `access_revoked` and closes the connection; a changed role sends `role_changed` and applies to
  the next request. Each request also checks expiry itself.

## Browser and network protections

* Requests carrying proxy identity headers (`X-Forwarded-User`, `X-Remote-User`, `Remote-User`,
  `X-Auth-Request-User`/`-Email`, `X-Forwarded-Email`, `X-Forwarded-Preferred-Username`,
  `X-Webauth-User`) are refused with 400. Alephgrid never trusts identities asserted by proxies;
  use OIDC.
* The `Host` header must be a loopback name, or the host of `--public-url`, unless the server is
  bound to a non-loopback interface without `--public-url` (DNS rebinding); other hosts get 421.
* A request that changes something, and every WebSocket upgrade, is refused if its `Origin` is not
  this server. A change sent with a session cookie and no `Authorization` must carry `Origin` or
  `Sec-Fetch-Site: same-origin`.
* For a refused `Host` or `Origin` the log has a warning with the address that came, the addresses
  this server accepts, and the option that sets them (`--public-url`). Each address is logged at
  most once in 10 minutes. The reply names no address.
* No secret is placed in a URL: sessions are cookies, tokens are headers, invitation links carry
  their code in the fragment (`/invite#<code>`), which browsers send neither to servers nor in
  `Referer`. The setup code is shown only on the server's console. Only hashes are stored: each secret
  as `HMAC-SHA256(pepper, SHA-256(secret))`, where the pepper is derived from the master key
  (`.control/keys/master.key`, `--master-key-file` or `ALEPHGRID_MASTER_KEY`). The control
  database alone, or a backup, cannot be used to check a guessed secret or to plant one; see
  OPERATIONS.md, Backups.
* Errors and the admin session list never contain cookies, tokens or hashes; error messages have
  the data directory redacted.

## Single sign-on

OpenID Connect authorization code flow with PKCE (S256), `state` and `nonce`
(`auth/oidc.rs`). Configure `--public-url`, `--oidc-issuer`, `--oidc-client-id` and, for a
confidential client, `ALEPHGRID_OIDC_CLIENT_SECRET`; register
`<public-url>/api/auth/oidc/callback` as the redirect URI. Discovery must report exactly the
configured issuer; endpoints must be https (http only for loopback, for tests).

Without those flags, an instance admin can set single sign-on up in Administration → Single
sign-on (`PUT /api/admin/sso`): the issuer's discovery document is read first, the client
secret is sealed under the `enc` key (and sealed again when `enc` or the master key rotates),
and the new provider is used at once. Flags, when given, win at every start. Each realm sets
up its own provider the same way.

The ID token must be signed with an asymmetric algorithm (RS/PS 256–512, ES256/384, EdDSA) by a key
in the issuer's JWKS (refetched once for an unknown key), and its `iss`, `aud`, `azp` (when
several audiences), `exp` (60 s leeway) and `nonce` must match. The sign-in in progress (`state`, nonce
and PKCE verifier) lives in a short-lived signed cookie of the browser that started it, for 10
minutes; the callback requires that cookie, so a callback link cannot sign in another browser.

Claim mapping:

| Claim | Use |
|---|---|
| `iss` + `sub` | The identity. A user is found only by this pair, never by email. |
| `email` + `email_verified` | Needed to create a user; matched against open invitations. Unverified emails are ignored. |
| `name` or `preferred_username` | Display name of a new user. |
| `--oidc-groups-claim` (default `groups`) | Group names (array or one string), replaced at every sign-in. |

* An existing identity signs in (unless disabled). A new one needs a verified email with an open
  invitation, or `--oidc-join any` (then it joins the default organization as a member with no
  space roles until granted). A verified email that already has a password account is refused:
  emails do not link accounts.
* Invitations for the verified email are applied at every sign-in.

Revocation: disabling a user deletes their sessions and closes their connections immediately.
Removing someone from the identity provider, or from a group, takes effect at their next sign-in
(groups are re-read then) and at the latest when their session expires (`--session-hours`);
Alephgrid does not poll the identity provider. Removing an organization member or a space role
takes effect immediately.

## Provisioning with SCIM

An identity provider can create, update and deactivate people, and keep group memberships in
step, through SCIM 2.0 at `<public-url>/scim/v2`. An instance admin makes the token once
(`POST /api/admin/scim/token`, recent sign-in; making a new one stops the old) and gives the
base URL and token to the identity provider.

- `userName` (or the primary email) is the email; `displayName` the name; `externalId` is
  kept. New people join the default organization as members with no space roles.
- `active: false` and `DELETE` disable the person: their sessions end and their agents are
  suspended, and service tokens they made are refused. Nothing is erased; history and receipts
  keep naming them.
- `active` may be a boolean or the text `true` or `false` in any case, in a `PUT`, or in a
  `PATCH` with or without a path. Any other form is answered with an error (400) and changes
  nothing. A `PUT` or `PATCH` that leaves `active` out neither disables nor enables the person.
- A SCIM group's `displayName` is a group name, the same names group grants use. A person SCIM
  manages keeps the groups SCIM gives them; single sign-on does not overwrite them.
- Filters: `attribute eq "value"` on `userName`, `externalId`, `id` and group `displayName`.

## Sharing: space libraries

Saved queries, saved views and function versions are shared within a space through its library
(`library.rs`, *Library…* on a space). Entries live in the control database, so they outlive the
workbook they came from; their versions never change.

| Permission | Who | Route |
|---|---|---|
| publish an entry or a new version of it | the space's publish role (`editor` by default, `owner` if the space says *only owners publish*), and viewing the source workbook, which must be in the space | `POST /api/spaces/{id}/library` |
| read entries and their versions (SQL, view spec, function source) | any role in the space | `GET /api/spaces/{id}/library[/{entry}]` |
| use one: copy it into a workbook of the space, to run or adapt | `edit` on that workbook; for a function, `publish` there (it becomes that workbook's next version) | `POST /api/workbooks/{id}/library` |
| rename or retire an entry | its publisher, or an owner | `PATCH /api/spaces/{id}/library/{entry}` |

The publish role also governs `publish_function`, `pin_functions`, `rename_function` and
`delete_function` in the space's workbooks, so
publication stays separate from editing; owners set it with `PATCH /api/spaces/{id}`
(`publish_role`). Executing a function needs only the right to read the workbook its formulas are
in. Libraries do not cross spaces: publishing from, or using in, a workbook of another space is
refused. Publishing, using, changing entries and the publish role are audited.

## Share by link

An owner can make a link that opens one workbook for whoever has it, without an account.

- **Where:** *Share*, then *Share by link*. A link lets people view, view and comment, or edit, for 1 to
  90 days. Making one needs a recent sign-in.
- The link is shown once. The server keeps only a keyed hash of its secret. The secret stands after
  `#` in the address, so browsers do not send it in a request line or a referrer. Opening the link
  trades it for a cookie that scripts cannot read.
- **What it opens:** the workbook, its live connection, and its XLSX and ODS export. No other route
  takes it. Its holder runs no SQL, publishes and decides nothing, manages nothing, and does not see
  the history, the agents or the people of the workbook. It can undo its own changes and sees no
  others. Comments show what was said, and "Someone else" in place of a name. Hidden formulas stay
  hidden from a link that views or comments.
- **When it stops:** at its end, with *Turn off link*, when the workbook goes to the trash or to another
  space, and when the person who made it is disabled or no longer owns the space. Whoever has the
  workbook open by it is out at once. After that the link is "not found", like one that never was.
  Someone who is signed in and opens a link is out when their account is disabled, too.
- Owners see the list of links. The audit log has `share_link_created`, `share_link_opened` and
  `share_link_stopped`. Changes made by link are recorded as `link:<id>`, or as the person when they
  are signed in.
- Without accounts there is nobody to share with. The command says so.

## Versions and templates

A version or a template is a full copy of a workbook, with its labels, locks and hidden formulas.

- **Who opens a version:** the people who can open its workbook, to read it. Agents do not: a version
  has the masks of the day it was saved. For them it is "not found".
- **Hidden formulas:** when the workbook hides any formula today, its versions show no formula to those
  who only view or comment. A version whose cells show the text of a formula (`FORMULATEXT`) is then
  "not found" for them. Editors see formulas, as in the workbook.
- **Who uses a template:** the person who saved it, as long as they can create workbooks in the space it
  came from. The new workbook goes to a space of the same organization. The audit log of the space it
  came from has `template_used`, with the new workbook and its space.
- **Protection added later:** when the workbook got a label or hid a formula after the copy was saved,
  no workbook is made from the template or the version. Save it again.

## Quotas

Each space has five limits (`quota.rs`). A limit is the space's own override, set by an
organization admin (`PUT /api/spaces/{id}/quota`; owners cannot raise their own), or else the server
default (`--space-storage`, `--space-workbooks`, `--space-jobs`, `--space-open-workbooks`,
`--space-compute-memory`); none
means unlimited.

| Limit | Counts | Refused when reached | Status / code |
|---|---|---|---|
| storage | bytes of the space's workbook directories, trash included | new, duplicated or moved-in workbooks; uploads (checked before and while they stream); staged imports; bulk changes (query tables, copies, transforms, refreshes) | 507 / `quota` |
| workbooks | workbooks outside the trash | create, duplicate, move in, restore | 507 |
| jobs | bulk requests (queries, exports, imports, copies) queued or running | the next bulk request of the space; other spaces are unaffected | 429 / `quota` |
| open workbooks | live allocations of the space's workbooks, starts (and starts waiting in line) included | opening (or creating) another one | 429 / `quota` |
| compute memory | memory those allocations are guaranteed, summed: `standard` counts `--min-workbook-memory`, other profiles their size | opening or resizing a workbook past it | 429 / `quota` |

Both compute limits are checked and reserved by the runtime controller under the lock that records
the allocation, so concurrent starts cannot pass them. Organization admins also grant **compute
profiles** to a space (`PUT /api/spaces/{id}/profiles`); its owners choose among them per workbook,
and dedicated profiles need an organization admin (docs/COMPUTE.md). Grants are audited
(`space_profiles_changed`).

Small interactive edits still work over the storage limit, so people can delete data to get under
it. Storage totals are measured from the files, cached for 2 seconds and remeasured after imports
and bulk changes, so a burst of uploads can pass the limit by at most what arrives within that
time. Usage with the limits in force: `GET /api/orgs/{id}/usage` (admins; *Usage and limits…* in
the account menu) and `GET /api/admin/usage`. Quota changes are audited (`space_quota_changed`).

## Audit log

The control database's `audit` table, newest first through `GET /api/orgs/{id}/audit`
(organization admins; `?workbook=<id>`, `?before=<seq>`, `?limit=`) and `GET /api/admin/audit`
(instance admin). Each event has its actor (`user:<id>`, `token:<id>`, `local`, `system` or
`email:<address>` for a failed sign-in), action, organization, space, workbook, outcome and detail.

| Recorded | Actions | Written |
|---|---|---|
| Access changes | `signed_in`, `sign_in_failed`, `signed_out`, `password_changed`, `password_change_failed`, `instance_admin_created`, `organization_*`, `space_*`, `space_role_granted/removed`, `invitation_created/accepted/revoked`, `token_created/revoked`, `user_disabled/enabled`, `workbook_created/duplicated/moved/deleted/restored/purged`, `backup_created` | before the reply |
| Workbook changes | `workbook_changed` (operation, revision, summary) for every committed change of every connection | batched within 250 ms |
| Data in and out | `data_imported` (file, bytes, revision), `data_exported` (table/query/xlsx, bytes, rows), `export_downloaded` | batched |
| Functions | `function_published` (name, version), `functions_pinned` | batched |
| Agent reads | `agent_read` (connection, workbook, tables, columns, masked columns, rows and bytes; never values), `agent_read_budget_exhausted` (once a day per connection) | — |
| Column labels | `column_labels_set` (table, column, label, mask) | — |
| Other | `backup_deleted`, `backup_failed` (actor `system` for scheduled backups), `agent_connection_created/revoked/changed`, `agent_proposal_approved/rejected`, `agent_<tool>` (each agent tool call), `library_published/changed/used`, `space_python_changed`, `space_publish_role_changed` | — |
| Evidence | `evidence_exported` (period, manifest digest; also a receipt), `controls_report_read` | before the reply |

Batched records do not delay the change they describe. Shutdown writes what is queued; a crash can
lose the records of the last quarter second, but the workbook's own history (written in the same
transaction as each change, last 10,000 revisions) names every change's actor too. Refused requests
change nothing and are not `workbook_changed`. The log is not pruned yet.

## Column labels and agent connections

Editors label table columns `public`, `internal`, `confidential` or `restricted` (a column with
no label is `internal`). The label shows quietly in the column's header: a dashed `PUBLIC`
tag, a framed `CONF` tag, an inverted `RESTR` tag; internal draws nothing. Labels are part of
the workbook and its history; viewers see them and cannot change them; tokens cannot set them.

Space owners decide what each agent connection may read: the highest label (default
`internal`) and a daily read budget in rows and megabytes (default: the server's). Columns above
the label reach the agent masked, and its proposals may not use them. Raising a connection's
label asks the owner to confirm it is them. The Agent connections dialog shows each
connection's label and today's reads against its budget. Details: MCP.md, "Column labels and
masked reads" and "Read budgets and the read audit".

## Integrations

Space owners set up how the systems around agents work with a space under **Integrations…**
in its menu ([INTEGRATIONS.md](INTEGRATIONS.md)). Each change needs a recent sign-in and is in
the audit log.

- **Gateway hooks** (`/api/spaces/{id}/hooks`): a gateway asks before a tool runs, and writes
  become changesets. Each hook makes its own agent connection, acting for the owner who made it;
  revoking the hook revokes the connection. Audit: `gateway_hook_created`, `gateway_hook_changed`,
  `gateway_hook_revoked`, and `agent_hook_call` for each call.
- **Trusted issuers** (`/api/spaces/{id}/issuers`): identity providers whose agent tokens can
  be exchanged for agent tokens here, and which outside identities map to which agent
  connections. A new connection made for a mapping is of kind `external` and acts for the owner
  who made it. Audit: `issuer_trusted`, `issuer_untrusted`, `issuer_mapping_added`,
  `issuer_mapping_removed`, `agent_token_exchanged`.
- **Approval channels** (`/api/spaces/{id}/approvals`): notices of proposed (and, if chosen,
  decided) changes to a Slack or Teams webhook and by email to the people who decide, and
  whether agents may ask a named person to approve now (push approval). Notices carry a link to
  the review page; deciding still needs signing in there. Push approval requests show at
  `/approve/<id>` for the person asked, who opens the review or declines. Audit:
  `approval_channels_changed`, `approval_requested`, `approval_request_declined`.
- **Receipt feeds** (`/api/receipt-feeds`): a space's receipts, pulled with a token or pushed
  to a URL, for backup and recovery tools. Space owners make feeds of their space (the same
  receipts its evidence packs hold); instance admins can make one of every receipt. Audit:
  `receipt_feed_created`, `receipt_feed_revoked`.

## Realms

A realm is a separate tenant on one server: its own people, organizations, sign-in, agent
grants, OAuth clients and tokens, passkeys, receipts and workbooks. Most servers need one
realm; a second is for unrelated tenants, such as a consultancy hosting two clients. A second
identity provider is not a reason for a second realm.

Realms come with the `realms` module (build with `--features realms`) and need accounts mode
and `--public-url`. An instance admin opens Administration → Realms → New realm, chooses a
short name, and gives the realm's first admin the setup address
(`https://grid.example.com/realms/<name>/setup`) and the one-time code shown. From then on the
realm's own admins run it; the default realm's admins can only disable or enable it.

How it is kept apart:

* Each realm lives in `<data dir>/.realms/<name>/` with its own control database, its own
  master key, its own receipt chain and its own workbooks. A row of one realm cannot be found
  from another; the store's `realm_id` filter stays as a second wall.
* The server reaches a realm only through `/realms/<name>/…`. A realm sees only its own
  cookies (`__Host-alephgrid_session_<name>`), so a session or token of one realm never
  authenticates in another, and consent in one realm never grants access to another's spaces.
* Its OAuth issuer is `https://grid.example.com/realms/<name>`, with metadata at
  `/.well-known/oauth-authorization-server/realms/<name>` and
  `/.well-known/oauth-protected-resource/realms/<name>/mcp`. MCP clients connect to
  `https://grid.example.com/realms/<name>/mcp`.

Each realm's admins set up its own single sign-on (Administration → Single sign-on inside the
realm); its callback is `https://grid.example.com/realms/<name>/api/auth/oidc/callback`.

Moving an organization (Administration → Realms → Move an organization, or
`POST /api/admin/realms/move-org {org, from, to}`, instance admins of the default realm):
its spaces, members, passkeys, libraries, lake connections (credentials sealed again under the
new realm's key) and workbooks go to the other realm. In the realm it leaves, every session of
its members ends, and every agent grant, service token and invitation of its spaces is
revoked; members who belong to no other organization there are disabled. Agents need new
grants in the new realm. Receipts stay in the old realm's chain; both realms record the move.

In a cluster with a shared control database, each realm keeps its tables in its own
PostgreSQL schema (`realm_<name>`), its workbooks stay on the node that made them and are
reached from any node, and a realm made on one node opens on the others at its first request.

## Limits and not yet done

* One process serves every space (`shared_process`); roles are an authorization boundary, not a
  resource-isolation boundary (see DURABILITY.md). Quotas and profiles bound DuckDB's memory and
  threads per workbook and per space, not the process's total memory.
* No per-user stars, per-workbook grants or identity-provider back-channel logout.
* The audit log has no retention limit or export yet.
