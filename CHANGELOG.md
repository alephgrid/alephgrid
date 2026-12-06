# Changelog

Versions follow [Semantic Versioning](https://semver.org). Before 1.0, a minor version may change
the storage format; such versions migrate workbooks on open and keep the old file (see
docs/OPERATIONS.md, Upgrades). Only the latest release receives fixes.

## Unreleased

### Added

- **Linked Postgres tables.** Space owners add Postgres connections (structured fields, TLS
  checked by default, private addresses only with `--allow-private-lake-endpoints`). Editors
  link a table or view into a workbook; the server reads it by primary key, refreshes it (only
  changed rows when it can) on request or on a schedule, and shows when it was read.
- **Write-back of approved changes.** With write-back on for a linked table (owners), an
  approved changeset is written to Postgres first, in one transaction, each row only if it is
  still as the review saw it; then the workbook commits. The receipt names the source
  transaction. A separate write credential is used only for this. Each write-back has an
  intent recorded before the source is touched; with an optional marker table it is applied at
  most once, a reconciler settles writes a crash interrupted, and Revert takes a change back at
  the source first.
- **Scheduled backups.** `--backup-every 6h` makes an online backup on an interval into
  `--backup-dir` (default `.backups` in the data directory) and keeps the newest
  `--backup-keep` (default 5). Administration, `/readyz`, the metrics and the audit log show
  each attempt. `alephgrid backup verify DIR` checks backups against their manifests.
- **Install script.** `tools/install.sh --version X.Y.Z` installs a release as a systemd or
  launchd service after checking its SHA-256. The Compose files back up on a schedule.
- **Auditor role.** A read-only space role that may also export evidence packs.
- **Evidence packs.** Owners and auditors download a workbook's or a space's receipts,
  changesets with redlines, decisions and history for a period, with the keys and a README to
  verify them (`alephgrid evidence verify`).
- **Controls report.** Instance and organization admins get roles, agent connections, service
  tokens with last use, configuration changes and backup history as JSON or CSV.
- **Sampled sign-off.** An approval rule can ask that a large change be approved after a person
  checks a random sample of its rows. The seed is committed in the receipt ledger after the
  change is proposed; the decision receipt holds the seed, the rows, the marks and the math.
- **Earned trust and the overwrite guard.** Each writer earns a record per column from what
  happened to what it wrote. Owners can flag or refuse agent changes that would overwrite values
  a better-kept writer set. Storage format 12 records who wrote each cell.

### Changed

- **Service tokens only read.** Changes to data are made by people, and only a signed-in
  person decides on what an agent proposes. Tokens made as `editor` now act as viewers; the
  server says at start how many there are. To keep them writing while you move automation
  over, start with `--legacy-writing-tokens`, which is available for this release only and
  records each such change in the audit log as unreviewed automation. New tokens are
  read-only.
- **Secrets are stored as keyed hashes.** Sessions, service tokens, agent connections and
  invitations are stored as `HMAC-SHA256(pepper, SHA-256(secret))`, where the pepper is derived
  from a master key: `.control/keys/master.key`, made at first start, or `--master-key-file`, or
  `ALEPHGRID_MASTER_KEY`. The control database (schema 2) migrates in place on first start,
  keeping a copy as `control.duckdb.schema1.bak`; nobody is signed out. Backups do not include
  the master key: keep a copy of it elsewhere, and put it back after a restore to keep sessions
  and tokens (docs/OPERATIONS.md).
- `Authorization` headers: the `Bearer` scheme is matched in any case, and a header with
  another scheme is refused instead of being ignored in favour of the session cookie.
- Error messages the server sends with an HTTP refusal start with a capital letter.

### Fixed

- The review page shows the receipt number of an applied or reverted change after a reload.
- The review inbox no longer lists a changeset next to the revision that superseded it; a
  revision can supersede only a changeset of the same agent connection.
- The review page shows the change in short (rows, columns it sets, checks, approval) under a
  small redline instead of an empty band.

## 0.1.0 - 2026-11-08

The first release of Alephgrid: an open-source, self-hosted spreadsheet for data that doesn't
fit in a spreadsheet. Open a CSV or Parquet file with tens of millions of rows, scroll,
sort, filter and edit it in your browser, and build ordinary Excel-style sheets next to it —
with formulas that read the big tables directly. Everything runs in one Apache-2.0 binary on a
DuckDB file on your machine; your data never leaves it. There are no seats, tiers or paywalls.

### Install

- `npx alephgrid` (also pnpm dlx / yarn dlx / bunx)
- `uvx alephgrid` (also `pipx install alephgrid` / `pip install alephgrid`)
- `docker run -p 7878:7878 -v alephgrid-data:/data ghcr.io/alephgrid/alephgrid`
- Downloads for Linux (x86_64, arm64) and macOS (Apple silicon, Intel) with `SHA256SUMS`,
  attached to this release. On Windows, use Docker or WSL.
- From source: see the [README](https://github.com/alephgrid/alephgrid#from-source).

Docs: [alephgrid.dev/docs](https://alephgrid.dev/docs/getting-started/)

### Sheets

- Excel-syntax formulas on an Excel-compatible engine ([IronCalc](https://github.com/ironcalc/IronCalc)):
  `XLOOKUP`, `SUMIFS`, dynamic arrays, `LET`, `LAMBDA`, cross-sheet references, named ranges,
  autocomplete and argument help. Compatibility is tracked publicly:
  [formula compatibility](https://alephgrid.dev/docs/reference/formulas/).
- Formatting (bold to number formats, borders, merged cells), frozen panes, row/column sizing
  and hide/unhide, all kept through XLSX import and export; zoom 50–200%.
- Charts (column, bar, line, area, scatter, pie) with a preview before they are saved, colour
  rules and scales, allowed-value lists, comments with replies.
- Keyboard-first editing: fill handle that continues series, paste special, find and replace
  across sheets, range sort and filters, undo/redo. Full list:
  [keyboard shortcuts](https://alephgrid.dev/docs/reference/keyboard/).

### Big tables

- A virtual grid over any number of rows: opening a workbook reads nothing into memory, sorts
  build a permutation instead of a copy, calculated columns compute only what you look at.
- Typed edits, insert/delete rows, add/rename/delete columns, multi-column sort, header value
  filters with counts, saved views.
- **Table formulas**: `=SUMIFS(orders[amount], orders[region], A2)` in a sheet cell runs as one
  query over the whole table, not one lookup per row.
- The Analyze pane: summaries, pivots, joins, charts and column profiles without SQL;
  deduplicate, split, trim and convert types with previews.

### Import and export

- CSV/TSV (auto-detected), Parquet, JSON/JSONL and gzip as tables; XLSX as editable sheets.
  Streamed, with column types and samples reviewed before commit.
- Export any table or filtered view as CSV, Parquet or JSON lines; sheets as XLSX with a
  report of anything XLSX cannot hold.

### SQL, when you want it

- A dockable SQL workspace — schema browser, autocomplete, `$parameters`, cancellable
  previews, saved and live queries with versions, tables from queries. It reads the workbook's
  own tables only, stays closed until opened, and `--disable-sql` turns it off server-wide.

### Your own functions

- Reusable functions as sheet formulas, SQL expressions or sandboxed Python (macOS Seatbelt /
  Linux bubblewrap, no network, fail-closed), with tests, published versions, pinning and
  rollback.

### Collaboration, teams and administration

- Several people on one workbook see each other's edits live, with a change history in which
  table changes can be taken back.
- `--auth accounts`: organizations, spaces, owner/editor/viewer roles (also from
  identity-provider groups), invitations, service tokens, password or OpenID Connect sign-in,
  quotas, audit log, backups and an administration screen.
- Per-workbook compute that sleeps when idle and wakes when opened; admins grant larger sizes
  with `--profile`.

### Agents (MCP)

- Read-only [Model Context Protocol](https://alephgrid.dev/docs/agents-mcp/) access per space
  or workbook, over Streamable HTTP (`/mcp`) or stdio (`alephgrid mcp`): schema cards, catalog
  search, reads, read-only SQL, saved queries and analyses — every result with a
  content-hashed receipt. Listed in the official MCP registry as `dev.alephgrid/alephgrid`.

### Security

- Ships the remediation from the 31 October 2026 security audit. Reporting:
  [SECURITY.md](https://github.com/alephgrid/alephgrid/blob/main/SECURITY.md).

### Known limits

- Full Excel parity is a long-term target, not a claim — the
  [compatibility page](https://alephgrid.dev/docs/reference/formulas/) says exactly what is
  verified, partial and missing.
- One server process per data directory; no distributed compute or multi-writer DuckDB.
- Native Windows builds, Homebrew/WinGet packages and a Helm chart come after this release.
- Before 1.0, a minor version may migrate the storage format on open (the old file is kept).
