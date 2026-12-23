# Integrations

Alephgrid sits behind the systems around your agents. This page says how to connect each
one. Space owners set integrations up under **Integrations…** in a space's menu, or with the
API listed at `/api/openapi.json`.

Every outbound address here comes from the operator (server flags) or a space owner, never
from an agent. Addresses an owner gives are checked like lake endpoints: https on a plain host,
and every address the host resolves to must be public (not this machine, a private network, a
link-local or a cloud metadata address). The checked address is used for the request, so a new
DNS answer cannot redirect it. An operator whose services sit on an internal network starts the
server with `--allow-private-integration-endpoints`.

## Gateway hooks: writes become changesets

A gateway that sits between an agent and its tools can ask Alephgrid before a tool runs. The
hook answers one of three things:

- **allow**: a read, or a tool the rules let through. The gateway runs the tool.
- **pending changeset**: a write the rules map to a workbook. Alephgrid proposes it as a
  changeset, exactly as an agent's `propose_sql_change` or `propose_append_rows` would: the
  change is previewed, masks, budgets, checks and approval rules apply, and a person reviews it.
  The original tool call does not run. The agent is told `Pending changeset <id>` and where a
  person reviews it.
- **deny**: anything else, with a plain reason the agent sees.

With linked Postgres tables and write-back on, an approved changeset is written to the source
by Alephgrid, each row only if it is still as the preview saw it. So the gateway's tool can keep
a read-only database role, and writes go through review.

### Make a hook

1. Under **Integrations… → New gateway hook**, name the hook, choose the gateway and the
   workbook its changes go to.
2. Choose how the gateway proves it is itself: a bearer secret, a signature with a shared
   secret, or a client certificate (see "Authentication" below).
3. Write the rules (below), then **Make hook**. Copy the hook URL and the secret. The secret is
   shown once.

Each hook has its own agent connection (shown under Agent connections as "… (gateway hook)"),
acting for the owner who made it. Its scopes are read and propose. Its workbooks are the ones
the rules name. Its column label, read budget and exposure budgets can be set there like any
connection's. Its tool calls show in its Activity, as `hook:<tool>`. Revoking the hook revokes
the connection, and the gateway's calls are refused from then on.

### Rules

The first rule whose `tool` matches decides. A trailing `*` matches every name with that
beginning. A tool no rule names is refused, unless `allow_unmatched` is true.

```json
{
  "allow_unmatched": false,
  "rules": [
    { "tool": "execute_sql", "kind": "sql", "workbook": "WORKBOOK_ID", "sql_arg": "query" },
    { "tool": "insert_rows", "kind": "append", "workbook": "WORKBOOK_ID", "table_arg": "table", "rows_arg": "rows" },
    { "tool": "update_order", "kind": "update", "workbook": "WORKBOOK_ID", "table": "orders", "key_arg": "where", "values_arg": "set" },
    { "tool": "delete_order", "kind": "delete", "workbook": "WORKBOOK_ID", "table": "orders", "key_arg": "where" },
    { "tool": "list_*", "kind": "read" },
    { "tool": "send_email", "kind": "deny", "reason": "Email is not sent from this agent." }
  ]
}
```

| Kind | What happens |
| --- | --- |
| `read` | The tool runs. |
| `deny` | Refused with `reason`. |
| `sql` | The SQL text (at `sql_arg`; default `sql`, then `query`, then `statement`) is classified without running it. A read runs (unless `allow_reads` is false). `INSERT`, `UPDATE` and `DELETE` become a changeset. Anything else is refused: schema changes, grants, settings, several statements in one call. |
| `append` | The rows (at `rows_arg`: a list of objects, one object, or `{columns, rows}`) are added to the table (`table`, or the name at `table_arg`), at most 5,000 per call. |
| `update` | The rows matching the key object (at `key_arg`) get the values object (at `values_arg`). The change is an `UPDATE` with every value passed as a parameter. |
| `delete` | The rows matching the key object are removed. |

On a server started with `--disable-sql`, `sql`, `update` and `delete` rules refuse every write
(each becomes a SQL change); `append` still works.

Argument paths are dotted (`params.sql`, `rows.0`). The workbook's tables must have the names
the tool uses: link the source tables into the workbook under those names. SQL is previewed in
the workbook's engine, so a statement that uses features the engine lacks is refused with the
engine's reason.

The hook answers within about four seconds. A preview that takes longer goes on: the agent is
told the change is being recorded and to send the same call again, which then returns the
changeset id. Retries never make a second changeset: the gateway's call id (or, when it has
none, the tool and arguments within the hour) is the changeset's operation id.

### Authentication

- **Bearer secret**: `Authorization: Bearer <secret>`. Gateways that cannot send headers of
  ours (Docker MCP Gateway, ContextForge) put it in the hook URL instead: `…?key=<secret>`. Keep
  such URLs out of logs.
- **Signature**: an HMAC-SHA256 of the request body with a shared secret, in the gateway's own
  header (below). Alephgrid's own shape uses `X-Alephgrid-Signature: t=<unix seconds>,v1=<hex
  HMAC-SHA256 of "t.body">`, refused when older than five minutes or seen before (sign each
  attempt with a fresh timestamp). For gateways
  that make the secret themselves (Obot, Composio), paste their secret when making the hook.
- **Client certificate**: Alephgrid does not terminate TLS. Your TLS proxy verifies the
  gateway's certificate and forwards it in a header (RFC 9440 `Client-Cert: :<base64 DER>:`, or
  URL-encoded PEM). The operator names that header with `--hook-client-cert-header`; the hook
  pins the certificate's SHA-256 fingerprint. Use it only when every request reaches Alephgrid
  through that proxy and the proxy replaces the header on every request.

An unknown hook, a revoked hook and a wrong credential all get the same 401.

### Arcade (contextual access)

1. In the Arcade dashboard, add a contextual access extension whose base URL is the hook URL.
   Authentication: bearer, with the hook's secret (or mTLS through your proxy).
2. Enable only the **pre-execution** hook (path `/pre`). Set its failure mode to fail closed.
   The default 5-second timeout fits; raise it if previews of large tables take longer.
3. Tool names arrive as `Toolkit.Name` (for example `Postgres.ExecuteQuery`); write rules for
   those names. Inputs are the tool's arguments.

The hook answers `{"code": "OK"}` to allow, and `{"code": "CHECK_FAILED", "error_message":
"Pending changeset …"}` for a changeset or a refusal, so the agent reads why the tool did not
run. The post-execution and access paths, if enabled, are let through. `GET …/health` answers.

### Docker MCP Gateway (before interceptor)

Start the gateway with:

```sh
docker mcp gateway run --interceptor "before:http:https://grid.example.com/hooks/HOOK_ID?key=SECRET"
```

Use a bearer hook (the gateway sends no headers). An empty answer lets the tool run; otherwise
the answer is the tool's result: `Pending changeset …` (with `structuredContent` naming the
changeset) or the refusal (`isError: true`). This interceptor is a beta feature of the gateway,
and at the time of writing it only works over its stdio transport: on its streaming
transports the gateway fails to send the request.

### Obot (webhook filter)

1. Add an HTTP webhook filter with the hook URL, selecting `tools/call` on the servers to
   govern, and set a signing secret there.
2. Make the hook with **Signature** and paste that secret.

Obot signs the body with `X-Obot-Signature-256` (hex HMAC-SHA256). A 2xx answer lets the
request through; any other message passes untouched. For a changeset or a refusal the hook
answers 403 with the message as its body, which Obot passes to the agent as the reason the call
was blocked. Obot's signature carries no timestamp, so a captured request could be sent again;
it can only propose the same change again, which a person still decides.

### ContextForge (external plugin)

Add an external plugin served by the hook:

```yaml
plugins:
  - name: Alephgrid
    kind: external
    hooks: ["tool_pre_invoke"]
    mode: sequential
    on_error: fail
    mcp:
      proto: STREAMABLEHTTP
      url: "https://grid.example.com/hooks/HOOK_ID?key=SECRET"
```

The hook speaks the plugin protocol over MCP: `get_plugin_config` and `invoke_hook`. For a
changeset or a refusal it returns `continue_processing: false` with a violation
(`PENDING_CHANGESET` or `ALEPHGRID_DENY`) whose description the agent sees. For mTLS, use
the plugin's `mcp.tls` settings towards your proxy and a client-certificate hook instead of
`?key=`.

### AWS AgentCore Gateway (REQUEST interceptor)

The gateway calls a Lambda function, not a URL. Deploy a small function that forwards the
event and returns the answer unchanged, and attach it as the gateway's REQUEST interceptor
(`passRequestHeaders: true` lets the hook name the caller from the bearer token's `sub`):

```python
import json, os, urllib.request

def handler(event, context):
    req = urllib.request.Request(os.environ["HOOK_URL"], data=json.dumps(event).encode(), method="POST",
        headers={"Content-Type": "application/json", "Authorization": "Bearer " + os.environ["HOOK_SECRET"]})
    with urllib.request.urlopen(req, timeout=10) as r:
        return json.loads(r.read())
```

Keep the secret in AWS Secrets Manager or an encrypted environment variable. Tool names arrive
as `target___tool`. To allow, the hook returns the request unchanged
(`transformedGatewayRequest`); otherwise it returns `transformedGatewayResponse` with a tool
result, and the target is not called. Pair it with a Cedar policy that forbids direct writes, so
a misconfigured interceptor cannot let them through.

### Composio (before_execute webhook)

1. In the project settings, set the tool execution webhook to the hook URL and copy the webhook
   secret. Make the hook with **Signature** and paste that secret.
2. In each session's hooks, add a `before_execute` hook with a `webhook` handler and
   `fallback_action: "block"`.

Composio signs with `webhook-id`, `webhook-timestamp` and `webhook-signature` (HMAC-SHA256 of
`id.timestamp.body`); requests older than five minutes and repeated ids are refused. Tool names
are tool slugs (`GMAIL_SEND_EMAIL`); proxied HTTP requests arrive as `proxy.<toolkit>`. The hook
answers `{"action": "continue"}` or `{"action": "block", "message": "Pending changeset …"}`.

### Any other gateway

POST JSON to the hook URL:

```json
{ "tool": "execute_sql", "arguments": { "query": "UPDATE orders SET status = 'shipped' WHERE id = 7" },
  "call_id": "call-123", "user": "ana@example.com", "agent": "billing-bot", "trace": "4bf92f3577b34da6a3ce929d0e0e4736" }
```

The answer is `{"decision": "allow"}`, `{"decision": "deny", "message": "…"}`, or
`{"decision": "pending", "message": "Pending changeset …", "changeset": "…", "workbook": "…",
"state": "pending", "review_url": "…"}`.

Gateways that can only allow or deny (no callout with a message) can still send agents here:
deny direct writes in the gateway's policy, and give agents Alephgrid's MCP server for changes.

## Wrap any MCP server

`alephgrid wrap` puts a stdio MCP server under the same rules as a gateway hook, with no change
to the server. Your MCP client starts `alephgrid wrap … -- <the server's command>` instead of
the server. Wrap starts the server as its child and speaks MCP to both sides:

- **Reads** (tools the rules call `read`, and `SELECT` through a `sql` tool) run in the server
  unchanged.
- **Writes** the rules map (`sql`, `append`, `update`, `delete`) become a changeset. The call
  never reaches the server. The agent gets `Pending changeset <id>: nothing has changed …` and
  the review link. After a person approves, Alephgrid applies the change itself, through its own
  change path: the workbook, or a linked Postgres table and its write-back. The wrapped server
  never runs a write.
- **Everything else** is refused with a plain message: tools no rule names, statements other
  than `INSERT`, `UPDATE` and `DELETE`, and every call when Alephgrid cannot be reached.

`tools/list` shows the server's tools. Each write tool's description gets one more line
("Writes become proposals that a person approves; you get a changeset id."), and wrap adds a
`changeset_status` tool that reports a changeset's state and review link.

### Set it up

1. **Link the tables.** In a workbook, link the tables the server writes to (Postgres
   connection → **Link a table**) and turn write-back on for each one. Link each table under
   the name the agent's SQL uses (`orders`, not `public.orders`): the changeset's SQL runs on
   the linked table with that name. Without write-back, an approved change lands in the
   workbook only.
2. **Make a wrap hook.** Under **Integrations… → New gateway hook**, choose
   "alephgrid wrap", and write the rules. For a Postgres or SQLite server with one SQL tool:

   ```json
   { "rules": [
       { "tool": "query", "kind": "read" },
       { "tool": "execute_sql", "kind": "sql", "workbook": "WORKBOOK_ID", "sql_arg": "sql" },
       { "tool": "list_*", "kind": "read" }
   ] }
   ```

   **Make hook** shows the token (`agw_…`) once.
3. **Check the rules.** `--dry-run` starts the server, lists its tools and prints how each one
   is treated, then exits:

   ```sh
   ALEPHGRID_WRAP_TOKEN=agw_… alephgrid wrap --server https://alephgrid.example.com --dry-run -- \
     npx -y @modelcontextprotocol/server-postgres postgresql://readonly@db/shop
   ```

4. **Give the server read-only credentials.** Wrap stops writes from reaching the server, but
   only a read-only database role makes that the only way in. Alephgrid writes with its own
   write credential, held on the server.
5. **Point the client at wrap.** Claude Code:

   ```sh
   claude mcp add shop-db --env ALEPHGRID_WRAP_TOKEN=agw_… -- \
     alephgrid wrap --server https://alephgrid.example.com -- \
     npx -y @modelcontextprotocol/server-postgres postgresql://readonly@db/shop
   ```

   Claude Desktop (`claude_desktop_config.json`):

   ```json
   { "mcpServers": { "shop-db": {
       "command": "alephgrid",
       "args": ["wrap", "--server", "https://alephgrid.example.com", "--",
                "npx", "-y", "@modelcontextprotocol/server-postgres", "postgresql://readonly@db/shop"],
       "env": { "ALEPHGRID_WRAP_TOKEN": "agw_…" } } } }
   ```

### How it decides

Each `tools/call` is a `POST /wrap/v1/call` to the server with the wrap token. The hook's rules
and its own agent connection decide, exactly as for a gateway hook: scopes, workbooks, masks,
budgets, checks and approval rules apply, and the call shows in the connection's Activity as
`hook:<tool>`. The same call again within the hour finds the same changeset. A slow preview
answers "being recorded, ask again", and asking again returns the changeset id.

The server's tool annotations (`readOnlyHint`, `destructiveHint`) never grant anything. With
`allow_unmatched`, a tool no rule names runs only if the server marks it read-only and not
destructive. `--dry-run` warns when a `read` rule covers a tool the server says changes data.

### Limits

- Wrap relays newline-delimited JSON-RPC over stdio: requests, notifications, batches (one
  array back for each array in), cancellations both ways, and the server's own requests to the
  client. The server's stderr passes through. Each request to the server has a time limit
  (`--timeout`, 120 seconds by default); when it passes, the agent gets an error and the server
  gets `notifications/cancelled`. When the client closes stdin, the server's stdin closes and
  it has five seconds to exit.
- Only tool calls are governed. Resources and prompts pass through: MCP resources are reads.
- SQL is classified without running it: a read runs; `INSERT`, `UPDATE` and `DELETE` on one
  table become a changeset; anything else is refused.
- Tools that write without SQL need `append`, `update` or `delete` rules that say where their
  arguments are (see "Rules" above). A tool that writes somewhere Alephgrid cannot apply a
  change (a file, an email) should be `deny`.
- The token is a secret. Prefer `ALEPHGRID_WRAP_TOKEN` to `--token`, which other users of the
  machine can see in the process list.

## Agent identities from your identity provider

An agent that already has an identity at your identity provider (a directory's agent identities,
a workforce identity provider, an agent identity service, or any OAuth or OpenID issuer) does
not need a secret from Alephgrid. It exchanges its token for an Alephgrid agent token.

1. Under **Integrations… → Trust an issuer**, give the issuer URL (exactly the `iss` of its
   tokens) and the audience its tokens carry for this server (default this server's `/mcp`; for
   a directory, the application ID URI or client id you registered for Alephgrid). The keys are
   found through the issuer's OpenID or OAuth metadata, or at the keys URL you give.
2. **Map an identity**: one or two claims and their values (for example `sub`, `oid`, `azp`,
   `client_id` or `appid`; every claim must match; a list claim must hold the value) and the
   agent connection it stands for, existing or new. That connection's scopes, workbooks, column
   label and budgets apply, and it acts for the owner who made it.
3. The agent asks for a token:

```sh
curl -s https://grid.example.com/oauth/token \
  -d grant_type=urn:ietf:params:oauth:grant-type:token-exchange \
  -d subject_token="$IDP_TOKEN" \
  -d subject_token_type=urn:ietf:params:oauth:token-type:jwt \
  -d resource=https://grid.example.com/mcp
```

```json
{ "access_token": "ago_…", "issued_token_type": "urn:ietf:params:oauth:token-type:access_token",
  "token_type": "Bearer", "expires_in": 3600, "scope": "read propose" }
```

The server checks the token's signature against the issuer's keys (RS, PS, ES and EdDSA
algorithms; never a shared secret), its issuer, audience, expiry and not-before, and finds the
one mapping that matches. If the identity maps to agents in more than one space, the exchange is
refused: ask the issuer for a token whose audience names one. The Alephgrid token lives at most
as long as the subject token and never more than an hour.

- `subject_token_type` may be `…:jwt`, `…:access_token`, `…:id_token` or `…:id-jag` (an
  identity assertion grant); the token must be a JWT.
- `actor_token` and `actor_token_type`: the agent's own identity when it acts for someone else
  (delegation). It must verify under an issuer the same space trusts. Without it, an `act`
  claim in the subject token is kept.
- A `DPoP` proof binds the token to the agent's key; `scope` and `authorization_details` narrow
  it.
- Every exchange is audited (`agent_token_exchanged`) and receipted (`token_exchange`): the
  connection, the issuer, the subject, the actor and the client. So receipts of
  `agent:<connection>` can be traced to the outside identity that acted.
- Stopping trust in an issuer, or removing a mapping, ends the tokens exchanged through it at
  once.

For a directory's agent identities, register Alephgrid as an application, give the agent
identity access to it, and map its object id (`oid`) or its `sub`. For a workforce identity
provider's authorization server, use that server's issuer and audience and map `sub` or `cid`.
For an agent identity service, use its issuer and map the agent's `sub`.

## Approvals where people are

A person still decides on the review page, signed in. These only bring them there sooner.

### Notices: Slack, Microsoft Teams and email

Under **Integrations… → Approvals where people are**, a space owner can:

- post a notice to a **Slack** incoming webhook (create one in a Slack app with incoming
  webhooks, for the channel your reviewers watch, and paste its URL);
- post a notice to a **Microsoft Teams** channel: create a workflow "Post to a channel when a
  webhook request is received" (or a classic incoming webhook) and paste its URL. The notice
  is an Adaptive Card;
- **email the people who decide** in the space (those whose role may decide on changesets), when
  the operator configured a mail relay;
- also send notices when a change is decided, not only when one is proposed.

A notice says which workbook, the title the agent wrote (shown as quoted text, with no
mentions, links or formatting of its own), how many rows it adds, changes or removes per table,
and a link to the review page. It never carries rows or values. **The link never approves
anything**: it opens the review page, where the person signs in and decides as always (a recent
sign-in or their passkey, the space's rules, separation of duties).

The webhook URLs are secrets: they are sealed in the control database and shown afterwards only
as their host. They are checked like every owner-given address.

The mail relay is the operator's:

```sh
export ALEPHGRID_SMTP_PASSWORD=…
alephgrid serve … --smtp-host smtp.example.com --smtp-port 587 --smtp-tls starttls \
  --smtp-user alephgrid@example.com --smtp-from alephgrid@example.com
```

TLS is required (STARTTLS on 587, or `--smtp-tls tls` on 465) unless the relay is on this
machine (`--smtp-tls none`); the relay's certificate is checked against the system's roots, and
credentials are sent only inside TLS.

### Push approval (OpenID CIBA, poll mode)

With **push approval** on in the space, an agent can ask a named person to look at one of its
pending changesets now. The person gets an email (when there is a relay), the space's channels
show the request, and the app shows it at `/approve/<id>`. From there the person opens the
review and decides, or declines the request.

From MCP, the agent calls `request_approval` (workbook, changeset, the person's email, an
optional short message) and follows the decision with `changeset_status`.

Other clients use the CIBA endpoints, authenticated with the agent's own token
(`Authorization: Bearer` or `DPoP`, as at `/mcp`):

```sh
curl -s https://grid.example.com/oauth/bc-authorize -H "Authorization: Bearer ago_…" \
  -d login_hint=ana@example.com -d binding_message="INV-2291" \
  --data-urlencode 'authorization_details=[{"type":"alephgrid_changeset","workbook":"WORKBOOK_ID","changeset":"CHANGESET_ID"}]'
# {"auth_req_id": "abr_…", "expires_in": 600, "interval": 5}

curl -s https://grid.example.com/oauth/token \
  -d grant_type=urn:openid:params:grant-type:ciba -d auth_req_id=abr_…
```

- While the person has not decided: `400 {"error": "authorization_pending"}`; polling faster
  than `interval` answers `slow_down`.
- Applied: `200` with `token_type: "N_A"`, the decision receipt's hash as `access_token` (no new
  authority is issued) and `authorization_details` naming the changeset, its state and its
  receipt.
- Rejected, withdrawn or stale, or the person declined the request: `access_denied`. Past
  `expires_in` (default 10 minutes, `requested_expiry` up to a day): `expired_token`.
- A person who is unknown, cannot decide on the workbook, or is the one the agent acts for
  (unless the space allows self-approval) gets the same `unknown_user_id`. At most ten requests
  per connection wait at once. `binding_message` is one line of at most 64 characters; the person
  sees it next to the request, to check it is the agent's.

The `auth_req_id` is a secret: it is stored as a keyed hash, and only the decision can be read
with it.

## Standards for agent authority

- **A changeset as `authorization_details`** (RFC 9396): changesets carry one
  `alephgrid_changeset` entry with `actions: ["apply"]`, the effect digest, the base revision and
  the rows per table. Gateway hook replies include it, so a gateway or a policy engine can log
  or check exactly what a person's approval will authorize. Token requests may carry entries
  with `actions: ["propose"]` to narrow an agent token (MCP.md, "Narrower tokens").
- **Signed agent requests** (RFC 9421) are accepted next to DPoP (RFC 9449) for key-bound
  tokens (MCP.md, "Signed requests").

## OpenTelemetry: traces that link to receipts

The server can send a span for each thing agents do here, so a trace store shows, under the
agent's own step, what the change was and the receipt that proves it. It is off by default.
The operator turns it on:

```sh
alephgrid serve … --otlp-endpoint https://otel-collector.example.com:4318 \
  --otlp-header "Authorization=Bearer …" --otlp-service-name alephgrid
```

- `--otlp-endpoint` is a collector's OTLP/HTTP address; spans go to `<endpoint>/v1/traces` as
  OTLP JSON. https, or plain http on this machine (or with
  `--allow-private-integration-endpoints`).
- `--otlp-header NAME=VALUE` (repeatable; `ALEPHGRID_OTLP_HEADERS` takes a comma-separated
  list) adds headers such as an API key.
- Spans are batched every two seconds. If the collector is down they are dropped, and a
  warning is logged once; no agent or person ever waits for them.

What is sent:

| Span | When | Attributes |
| --- | --- | --- |
| `tools/call <tool>` (SERVER) | every MCP tool call | `mcp.method.name`, `gen_ai.operation.name` = `execute_tool`, `gen_ai.tool.name`, `gen_ai.tool.call.id`, `gen_ai.agent.id` (the connection), `gen_ai.agent.name`, `alephgrid.workbook.id`; for a read `alephgrid.result.handle`, `alephgrid.result.sha256`, `alephgrid.result.rows`, `alephgrid.receipt.seq`, `alephgrid.receipt.hash`; for a proposal `alephgrid.changeset.id`, `alephgrid.changeset.state`, `alephgrid.effect.digest` |
| `hook <tool>` (SERVER) | every gateway hook call | the same `gen_ai.*` names, `alephgrid.hook.id`, `alephgrid.hook.decision`, and the changeset's attributes when it became one |
| `alephgrid.changeset.apply`, `alephgrid.changeset.<state>` (INTERNAL) | every receipt of an applied change or a decision | `alephgrid.receipt.seq`, `alephgrid.receipt.hash`, `alephgrid.receipt.kid`, `alephgrid.changeset.id`, `alephgrid.changeset.state`, `alephgrid.effect.digest`, `alephgrid.actor` |

A call that carries a W3C `traceparent` header continues the caller's trace. The decision on a
changeset, made later by a person, is a span in the trace that proposed it while the server
remembers the link (in memory, the latest 10,000 changesets); after a restart it starts its own
trace and still carries `alephgrid.changeset.id`, so a trace store can join them. Names follow
the OpenTelemetry semantic conventions for MCP and generative AI, which are still marked
"development". No rows, values, SQL text or arguments are put on spans.

## Receipt feed: a timeline for backup and recovery tools

Receipts are the record of what agents did here: every result an agent read, every change
applied (by a person or an approval rule) and every decision, each signed with the server's
receipt keys. A recovery tool can use them as its timeline of agent actions: exactly which rows
an agent changed, when, approved by whom. Alephgrid decides before a change; the recovery tool
restores after one, including for writes that did not go through Alephgrid.

Under **Integrations… → New receipt feed**, a space owner makes a feed of that space's receipts
(instance admins can make one of every receipt with `POST /api/receipt-feeds` and no `space`).
The token, and for a push feed the signing secret, are shown once.

**Pull.** Ask for the receipts after a sequence number, oldest first:

```sh
curl -s -H "Authorization: Bearer agf_…" "https://grid.example.com/feeds/receipts?after=0&limit=100"
```

```json
{ "type": "alephgrid.receipts", "feed": "…", "server": "https://grid.example.com",
  "after": 0, "next": 412, "more": true,
  "entries": [ { "seq": 3, "at_ms": 1765012345678, "kind": "change", "workbook": "…", "actor": "user:…",
                 "body": "{…canonical JSON…}", "prev": "…", "hash": "…", "alg": "ed25519", "kid": "…", "sig": "…",
                 "pq_alg": "…", "pq_kid": "…", "pq_sig": "…" } ],
  "public_keys": { "alg": "ed25519", "kid": "…", "public_key": "…", "pq": { … } } }
```

Ask again with `after=<next>` until `more` is false. Without `after`, a pull starts from where
the feed was made. At most 500 entries per page.

**Push.** A feed with a URL gets the same batches by POST as soon as receipts are written (and
within 15 seconds otherwise). Each delivery carries:

- `webhook-id` (`<feed>-<after>-<next>`), `webhook-timestamp` (seconds) and
  `webhook-signature: v1,<base64 HMAC-SHA256 of "id.timestamp.body">`, keyed with the feed's
  `whsec_…` secret (base64 after the prefix), as the Standard Webhooks specification says;
- `Alephgrid-Ticket`: a PASETO v4.public token signed by the server (keys at
  `/.well-known/alephgrid/keys.json`), whose `body_sha256` claim is the SHA-256 of the body.

Delivery is at least once and in order: the feed moves on only after a 2xx answer, so use
`seq` to ignore a batch you already have. A failing receiver is retried with growing waits, up
to an hour; the feed's row under Integrations shows the last error. With a shared control
database, one node at a time delivers each feed.

**Checking entries.** Each entry verifies on its own: `hash = SHA-256(prev + "\n" + body)`, and
`sig` is the Ed25519 signature of `hash` with the key named by `kid`. A feed of every receipt
also forms an unbroken chain (each `prev` is the previous `hash`); `alephgrid receipts verify`
checks a saved run of them. A space's feed leaves out other spaces' entries and instance-wide
ones, so its chain has gaps by design.
