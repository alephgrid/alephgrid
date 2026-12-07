# Assurance demo seed

`assurance_seed.sh` starts a local Alephgrid server and fills it with a governed accounts
payable workbook: people, rules, checks, a period lock, an agent connection and about 200
changes the agent proposed, decided by people. It is content for showing receipt
verification and the agent change assurance report to controllers and auditors.

The seed uses only the server's public API: HTTP, the WebSocket the web client uses, and MCP
for the agent. It never writes to a database file.

## What it makes

- **People** (all fictional, password `ap-demo-2026!`):

  | Person | Email | Space role | Part |
  |---|---|---|---|
  | Dana Whitfield | dana.whitfield@ap-demo.test | owner | Controller. Approves, rejects and reverts; owns the rules and the lock. |
  | Sam Okafor | sam.okafor@ap-demo.test | owner | AP lead. Loads the data and creates the agent connection, so the agent acts for Sam and Sam cannot approve its changes. |
  | Lena Brandt | lena.brandt@ap-demo.test | editor | Assistant controller. Approves; the second approver for new payments. |
  | Rui Costa | rui.costa@ap-demo.test | auditor | Internal audit. Sees everything and exports evidence; changes nothing. |

  The instance admin is `it-admin@ap-demo.test` (password `ap-demo-admin-2026!`). It only
  sets up the space and the invitations.
- **Space** "Finance". The deciding role is editor, and self-approval is off.
- **Workbook** "Accounts payable" with two tables, loaded by Sam in chunks of 20 rows:
  - `invoices`: 150 rows. Columns: `invoice_no`, `vendor`, `invoice_date` (October to
    December 2026), `amount`, `currency`, `status`, `due_date`, `gl_account`.
  - `payments`: 100 rows at the start. Columns: `payment_id`, `invoice_no`, `vendor`,
    `paid_on`, `amount`, `currency`, `method`.

  October is clean and fully paid. November and December have planted mistakes for the agent
  to find: wrong GL accounts, misspelled vendors, settled invoices still marked open, due dates
  that do not follow the terms, and payments that the bank feed shows but the table lacks.
- **Checks**, which must pass for any change to apply:
  - Amounts are positive.
  - No invoice is paid more than its amount.
  - Every payment matches an invoice.
  - Paid invoices have a payment.
- **Period lock**: invoices dated on or before 31 October 2026 ("October 2026 is closed").
- **Approval rules**, first match wins:
  1. Agents never delete rows (block).
  2. Due-date corrections by a trusted agent: approved in advance once the agent has 12
     decided due-date corrections, at least 95% of them kept, one row at a time.
  3. Two approvers for new payments.
  4. Everything else: one person decides (the default).
- **Overwrite guard** set to flag.
- **Agent connection** "AP assistant" (read and propose), acting for Sam.
- **The agent's work**, driven over MCP like any MCP client would. For each proposal the agent
  reads the invoice with `run_query`, then calls `propose_sql_change` or
  `propose_append_rows`. Each proposal is its own run. About 200 proposals:
  - GL recodes, vendor name corrections, due-date corrections, and "mark paid" updates.
  - New payment rows from the bank feed, then "mark paid" for those invoices once a payment
    is approved.
  - About 24 proposals that a reviewer should turn down: wrong GL guesses, "paid" with no
    payment, renames that do not match the vendor master, and duplicate payments that fail a
    check.
- **People decide** over HTTP:
  - Dana and Lena approve most proposals.
  - New payments need both of them.
  - Up to ten (eight with the fixed seed) are approved in one batch sign-off.
  - Some are rejected with a reason, and Dana reverts five applied changes.
  - Sam tries once to approve the agent's change and is refused.
  - Exactly one change, the last due-date correction, is approved in advance by the trust
    rule.
  - The agent also tries to change an invoice in the locked October and to delete an invoice.
    The server refuses both at proposal, so neither becomes a changeset.
- **A local witness** (`alephgrid witness serve` on the next port) cosigns the receipt log's
  checkpoints. It needs no internet. Public anchors (RFC 3161, OpenTimestamps) are not
  configured; see the last section.

All choices come from a fixed seed, so every run makes the same data and the same mix:

| Outcome | Count |
|---|---|
| Changesets proposed by the agent | 197 |
| Applied | 166 (165 approved by people, 35 of them by two people; 1 approved in advance) |
| Rejected with a reason | 31 |
| Reverted after applying | 5 |
| Stale | 0 |
| Proposed in a tainted run (the agent read vendor names) | 23 |
| Refused at proposal (period lock, delete rule) | 2 |

Dana makes 146 decisions and Lena 85.

## Run it

Prerequisites:
- A built server binary: `cargo build -p alephgrid-server`.
- bash, curl and python3 (3.9 or later; standard library only).

Then run one command:

```sh
tools/demo/assurance_seed.sh
```

Options:
- `--port N`: the server port. The default is 7991 (or `ALEPHGRID_DEMO_PORT`). The witness
  uses N+1.
- `--dir DIR`: a new or empty directory to use instead of a fresh `mktemp -d`.
- `--stop`: stop the server and the witness when seeding is done. The report and the verify
  page need the server, so start it again with `<dir>/restart.sh` first.
- `--keep`: keep the directory if seeding fails (by default it is removed then).
- `--no-witness`: run without the local witness.

The script takes the binary from `ALEPHGRID_BIN`. Without it, the script uses
`$CARGO_TARGET_DIR/debug/alephgrid`, or `target/debug/alephgrid`.

It takes about two to three minutes with a debug build. At the end it prints:
- the server URL, the data directory, and the space, workbook and agent ids;
- the sign-in details;
- the counts;
- five receipt hashes with their verify links, and one line `Applied change receipt: <link>`;
- the witness and anchor status;
- the report commands (offline and live).

Everything is also written to `<dir>/summary.json`.

The directory holds `data/` (the server's data directory), `witness/`, `logs/` and
`summary.json`.

## Sign in

Open the printed URL (for example `http://127.0.0.1:7991`) and sign in with an email from
the table above and the password `ap-demo-2026!`:
- As Dana or Lena: the review inbox, decisions, and Settings → Approval rules.
- As Rui: an auditor's view. Rui can open the workbook, its changesets and history, and
  export evidence packs.

## The report and the verify page

The verify page is `http://127.0.0.1:<port>/verify/r/<receipt hash>`. The script prints five
such links, one for each of:
- a change approved by one person;
- a new payment approved by two people;
- the change approved in advance by the trust rule;
- the revert of an applied change;
- a rejection with a reason.

The script also prints one line for the verify page builders: `Applied change receipt:
<link>`. It names a receipt of kind `change`. The public page serves `change` and `decision`
receipts.

The assurance report has two forms.

**Offline.** Stop the server first, then read the data directory directly:

```sh
alephgrid assurance report --data-dir <dir>/data --space <space id> \
  --from 2026-10-01 --to 2026-12-31 --out report.html
```

**Live.** Read the running server over HTTP, as a space owner or auditor. The seed saves two
session cookies (mode 0600) for it:
- `<dir>/demo-session.txt`: Dana, the controller.
- `<dir>/demo-session-auditor.txt`: Rui, the auditor.

```sh
ALEPHGRID_SESSION="$(cat <dir>/demo-session.txt)" alephgrid assurance report \
  --space <space id> --from 2026-10-01 --to 2026-12-31 --out report.html \
  --url http://127.0.0.1:7991
alephgrid assurance verify report.html
```

Days are UTC, and both days are included. The demo server keeps sign-ins for a week
(`--session-hours 168`). To get a fresh session cookie, sign in again:

```sh
curl -s -i -H 'Content-Type: application/json' -H 'Origin: http://127.0.0.1:7991' \
  -d '{"email":"dana.whitfield@ap-demo.test","password":"ap-demo-2026!"}' \
  http://127.0.0.1:7991/api/auth/login | sed -n 's/^set-cookie: alephgrid_session=\([^;]*\).*/\1/p'
```

Small reads only: on some machines, loopback transfers above about 16 KB stall. A receipt's
proof bundle (`GET /api/workbooks/{id}/changesets/{cs}/receipt`) is about that size, and each
receipt with its signatures is about 2 KB. So the seed reads receipts through a receipt feed,
one at a time (`/feeds/receipts?after=SEQ&limit=1`).

## Stop and clean up

Without `--stop`, the server and the witness keep running, and the script prints their PIDs.
To stop them:

```sh
kill <server pid> <witness pid>    # also saved in <dir>/server.pid and <dir>/witness.pid
```

`<dir>/restart.sh` starts the same server and witness again on the same directory, for
example after `--stop` or a reboot. When you are done, remove everything:

```sh
rm -rf <dir>
```

## What is seeded or faked

- **Timing.** All activity happens within a few minutes on the day you run the script. The
  data is dated October to December 2026, but receipts, decisions and sign-ins carry the real
  time of the run. The receipts are not backdated.
- **People and data.** The people, vendors, invoice numbers and amounts are fictional and
  generated from a fixed seed. Emails use the reserved `.test` domain.
- **The agent.** The agent is a Python script that calls the MCP tools, not a model. Its
  rationales are templates. Its "mistakes" are planted on purpose so there is something to
  reject.
- **The people.** Their decisions are made by the same script, signed in with passwords. Each
  decision is a real HTTP call with a fresh sign-in. There are no passkeys, so decisions are
  not signed with one.
- **Extra people.** There are four people where two would do. Sam must not approve the
  agent's work, and the two-approver rule needs two other people. Rui shows the auditor role.
- **The payment rule.** "Two approvers for new payments" applies to every new payment, not
  only large ones. Rules can also match an amount (for example, payments of 10,000 or more);
  the seed keeps the simpler rule so its counts stay as listed.
- **The trust rule.** It is set up so that exactly one change meets its bar: the agent's
  twelfth approved due-date correction comes before its last one, and it makes no other
  due-date changes. Earned trust is real (records from approved, rejected and reverted
  changes), but the bar was chosen for the demo.
- **Reverts.** The API takes no reason for a revert, so reverts carry none.
- **Witness and anchors.** One witness, `alephgrid witness serve`, runs on the same machine,
  under the same person, as the server. It is given to the server with `--witness`, and the
  server's `--anchor-url` points at it. It cosigns the log's checkpoints, and the server sends
  it the log head every minute. The cosignatures are real, but they are not independent.
  The server records no anchors for the witness (`anchors.recent` in `GET /api/admin/log`
  stays empty), and there is no public timestamp (RFC 3161 or OpenTimestamps), because those
  need the internet. So the output says "Anchors: not configured". With `--no-witness`, it
  says "Witnesses: not configured. Anchors: not configured."
- **Write-back.** Nothing is written back to an outside system (no warehouse or ERP is
  connected), so there are no write-back or commit ids.
