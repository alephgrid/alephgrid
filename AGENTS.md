# AGENTS.md

Notes for coding agents working on this repository. People: see CONTRIBUTING.md.

## Layout

- `crates/alephgrid-core`: the engine. One DuckDB file per workbook (tables with `_rf_id`
  and `_rf_ord`, history, undo, sheets via IronCalc), formulas, SQL policy, changesets
  (`changeset.rs`), descriptions.
- `crates/alephgrid-server`: the binary. HTTP and WebSocket (`http.rs`, `ws.rs`), the
  command layer (`ops.rs`), MCP (`mcp.rs`), identity (`auth/`), governance (`governance/`:
  scopes, changesets, runs and taint, the receipt ledger, the built-in assistant).
- `crates/alephgrid-auth`: pure key derivation and keyed hashes (no HTTP, no database).
- `web/`: the browser client (TypeScript, Vite). `web/src/protocol.ts` is generated.
- `docs/`: design (ARCHITECTURE.md, SECURITY.md, TEAMS.md), plans (ROADMAP.md) and operations
  (OPERATIONS.md). Start at `docs/README.md`.

## Build and test

The disk on development machines is small: share one target directory and keep debug info
light.

```sh
export CARGO_TARGET_DIR=$PWD/target CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=line-tables-only
cargo build -p alephgrid-server              # prefer build/test over `cargo check` (it rebuilds DuckDB)
cargo test -p alephgrid-server --test teams  # one suite at a time
UPDATE_BINDINGS=1 cargo test -p alephgrid-server --test protocol   # after changing types sent to the web
cd web && npm ci && npx tsc --noEmit && npx playwright test
```

CI runs on CircleCI only when asked (`tools/ci.sh`). Open pull requests against `main`.

## Rules that the code enforces (keep them)

- An agent's change applies at once only when the policy in `governance/direct.rs` says it is
  small, additive and undoable as one step; everything else waits as a changeset for a person.
  After an agent read free text, the workbook's setting decides: in local mode small changes
  still apply and the step records what was read; on a team server they wait. A change that
  could carry data out of the workbook waits then in both.
  The agent cannot choose the path. Service tokens only read. Viewers' agents never write.
- Tools that change a workbook go through `direct::submit` and nothing else: it measures what the
  change does and decides. Do not add an argument that says how a change should be treated.
- A changeset is approved by a person (`governance/changesets.rs`), or by an owner in advance,
  within limits, for agents that earned it: an `auto_approve` rule names the track record (kept
  rate and least outcomes) an agent must have on every column the change touches, and never covers
  deletes, tainted runs, failing checks, changes to sheets or more rows than its ceiling
  (`governance/policy.rs`).
- Every operation is authorized in `ops.rs` (capabilities and risk); every WebSocket op is
  listed in `ws::required_caps` with no catch-all.
- The built-in assistant (`governance/assistant.rs`) calls the same tool handlers as an MCP agent and has no
  other way to write. Provider addresses are fixed in the code. A person's key is sealed, and never sent
  to the client, logged or quoted in an error. When the assistant is off, no request leaves.
- Stored secrets are keyed hashes (`Store::hash`), never plain SHA-256.
- Objects a principal cannot see are "not found", never "forbidden".
- The workbook engine never reaches the network; nothing reads a URL from user input.
- Changing what the server sends or accepts means regenerating `web/src/protocol.ts`.

## Writing

Docs and messages: plain English, short sentences. No product comparisons in the repo.
