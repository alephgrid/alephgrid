# AGENTS.md

Notes for coding agents working on this repository. People: see CONTRIBUTING.md.

## Layout

- `crates/alephgrid-core`: the engine. One DuckDB file per workbook (tables with `_rf_id`
  and `_rf_ord`, history, undo, sheets via IronCalc), formulas, SQL policy, changesets
  (`changeset.rs`), descriptions.
- `crates/alephgrid-server`: the binary. HTTP and WebSocket (`http.rs`, `ws.rs`), the
  command layer (`ops.rs`), MCP (`mcp.rs`), identity (`auth/`), governance (`governance/`:
  scopes, changesets, runs and taint, the receipt ledger).
- `crates/alephgrid-auth`: pure key derivation and keyed hashes (no HTTP, no database).
- `web/`: the browser client (TypeScript, Vite). `web/src/protocol.ts` is generated.
- `docs/`: design (TARGET_ARCHITECTURE.md, AGENT_ACCOUNTABILITY.md, AUTH_ARCHITECTURE.md),
  the backlog (BACKLOG.md) and operations.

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

- Agents never commit changes. MCP tools are read or propose; a change is a changeset that a
  person approves (`governance/changesets.rs`), or that an owner approved in advance, within
  limits, for agents that earned it: an `auto_approve` rule names the track record (kept rate
  and least outcomes) an agent must have on every column the change touches, and never covers
  deletes, tainted runs, failing checks or more rows than its ceiling (`governance/policy.rs`).
  Service tokens only read.
- Every operation is authorized in `ops.rs` (capabilities and risk); every WebSocket op is
  listed in `ws::required_caps` with no catch-all.
- Stored secrets are keyed hashes (`Store::hash`), never plain SHA-256.
- Objects a principal cannot see are "not found", never "forbidden".
- The workbook engine never reaches the network; nothing reads a URL from user input.
- Changing what the server sends or accepts means regenerating `web/src/protocol.ts`.

## Writing

Docs and messages: plain English, short sentences. No product comparisons in the repo.
