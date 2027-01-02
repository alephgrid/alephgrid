# Operating Alephgrid

A single `alephgrid` process serves the UI and the API. All state lives in one data directory
(`--data-dir`, usually `./alephgrid-data`). No other service is required. The guarantees behind
these steps are in [DURABILITY.md](DURABILITY.md), the security model in [SECURITY.md](SECURITY.md)
and roles in [TEAMS.md](TEAMS.md).

## Where workbooks are kept

Alephgrid prints the folder in use after "Data:" when it starts. You can name one with `--data-dir` or
`ALEPHGRID_DATA_DIR`. If you name none, it is `alephgrid-data` in the folder where you start Alephgrid.

There is one exception. Scoop, winget, Homebrew, npm and the Python package managers keep each program
in a folder of their own. They can delete that folder, and everything in it, when they update or remove
the program. On Windows, a double-click on the program starts Alephgrid in that folder. When it is started
there:

- **New workbooks** go to `alephgrid-data` in your home folder, and Alephgrid says so.
- **An `alephgrid-data` in the package manager's folder** stays in use, and Alephgrid prints a warning. Do
  what the warning says before you update or remove Alephgrid.
- **If that `alephgrid-data` is a link to another place**, Alephgrid uses it as it is.

Alephgrid never moves workbooks itself. To move them, stop Alephgrid and move the whole folder. If there is
an `alephgrid-data` in the new place, do not replace it, and do not mix the two: choose another place, and
start Alephgrid with `--data-dir`.

Alephgrid knows the folders of package managers by their names and by what is beside them. If you told one to
put the program into a folder with a name of your own, name a data folder too.

## What is in the data directory

| Path | What |
| --- | --- |
| `<workbook id>/` | One workbook: `workbook.json` and its `data.duckdb` |
| `.trash/` | Workbooks moved to the trash |
| `.control/control.duckdb` | Users, organizations, spaces, roles, sessions, service tokens, agent connections, audit log |
| `.backups/` | Online backups (scheduled or made from Administration), unless `--backup-dir` puts them elsewhere |
| `.uploads/`, `.exports/` | Staged uploads and finished exports (temporary) |
| `.python/` | Scratch space of Python functions (when a Python runtime is configured) |
| `.agent-results/` | Pinned agent results and their receipts (expire after 24 h) |

Back up the whole directory with the tools below, not with `cp` while the server runs.

## Health and readiness

Both need no sign-in and say only which check failed (no paths, sizes or error text).

| Endpoint | Use it for | Answers |
| --- | --- | --- |
| `GET /healthz` | liveness: restart the process if it stops answering | `200 {"status":"ok"}` while the process serves HTTP; no disk or database access |
| `GET /readyz` | readiness: send traffic only when ready; alerting | `200` with `status` `ok` or `degraded`, or `503` with `unavailable`, and each check |

`/readyz` checks:

- `accepting_work`: the server is not shutting down (it turns `failed` on SIGTERM, while
  running work drains);
- `data_dir_writable`: a small file can be created, written and removed in
  `<data dir>/.control/`;
- `control_db`: the control database answers a query;
- `disk_reserve`: `held`, `off` (`--disk-reserve 0`) or `released`. Released means the disk
  filled up (or had no room for the reserve at start). The answer is then `degraded` but still
  `200`, so administrators can reach the server to free space; alert on it.
- `backups`: `off` (no `--backup-every`), `ok`, `failed` (the last attempt failed) or `stale`
  (no backup in two intervals). `failed` and `stale` make the answer `degraded`, still `200`:
  the server works, but its backups need attention ([Backups](#backups)).

The image has no curl: `alephgrid health` requests `/readyz` on `127.0.0.1:$ALEPHGRID_PORT`
and exits 0 when ready, 1 otherwise (`--live` for `/healthz`, `--url` for another address).
Both Dockerfiles use it as their `HEALTHCHECK`.

## Logs

Logs go to standard output. `--log-format json` (or `ALEPHGRID_LOG_FORMAT=json`) writes one
JSON object per line for a log collector; the default `text` is for people. Levels follow
`RUST_LOG` (default `alephgrid=info,tower_http=warn`; `tower_http=debug` adds one line per
request with its status and latency).

- On a person's own computer (`--auth local`, reached from that computer only and without a public URL)
  the text log leaves out most information lines, such as `allocation ready`. Warnings stay, and so do
  files opened at the start, backups and updates of stored files. The diagnostics bundle keeps every
  line. To see them in the terminal, set `RUST_LOG=alephgrid=info`.
- Every response carries an `x-request-id` header. A proxy's own id is kept when it is short
  and plain (letters, digits, `-`, `_`, `.`, at most 64); otherwise the server makes one.
- Lines written while handling a request carry a `request` span with `request_id`, `method`
  and `path` (the path holds the workbook id). Bulk jobs add a `job` span with `workbook`,
  `job`, `class` and `lane`; a job stopped by its deadline or a cancel is logged. Allocation
  lifecycle lines (`allocation ready`, `allocation start failed`, `allocation stopping`)
  carry `workbook`, `allocation`, `operation` (the `operation_id` of a runtime request) and
  `reason`; migration lines carry `workbook`, WebSocket lines `session`.
- Logs never carry passwords, tokens, cookies, request headers, query strings or request
  bodies, and workbook contents are not logged, except that a warning may quote an engine
  error message (DuckDB or Python), which can name a value.

## Metrics

`GET /metrics` serves Prometheus text format (version 0.0.4). It answers:

- an instance admin (session cookie). With `--auth local` (loopback only) that is everyone
  who can reach the port;
- a scraper sending `Authorization: Bearer <token>` when `--metrics-token`
  (`ALEPHGRID_METRICS_TOKEN`, at least 16 characters) is set.

Everyone else gets 401 or 403. Without a token, scraping in `--auth accounts` needs an admin
session, so set one for Prometheus:

```yaml
scrape_configs:
  - job_name: alephgrid
    scheme: https
    authorization: { credentials_file: /etc/prometheus/alephgrid-token }
    static_configs: [{ targets: ["grid.example.com"] }]
```

Label values come only from fixed sets in the code (states, reasons, job classes and lanes,
`le`), never from a request: no series names a workbook, space, user, file, SQL text or path,
and the number of series is fixed. Every counter is present from the first scrape, at 0.

| Metric | Type | Labels | What |
| --- | --- | --- | --- |
| `alephgrid_build_info` | gauge | `version` | always 1 |
| `alephgrid_start_time_seconds` | gauge | | process start (Unix time) |
| `alephgrid_ready` | gauge | | 1 when `/readyz` answers 200 |
| `alephgrid_shutting_down` | gauge | | 1 once SIGTERM was received |
| `alephgrid_workbooks_open` | gauge | | workbooks whose compute is ready |
| `alephgrid_allocations` | gauge | `state`: requested, starting, running, ready, draining | live allocations |
| `alephgrid_allocations_queued` | gauge | | starts waiting in line for host capacity |
| `alephgrid_allocation_starts_total` | counter | | starts begun |
| `alephgrid_allocation_start_failures_total` | counter | `reason`: incompatible, capacity, quota, owned_elsewhere, startup_failed, cancelled, lost | starts that did not reach ready |
| `alephgrid_allocation_start_seconds` | histogram | | request to ready |
| `alephgrid_allocation_stops_total` | counter | `reason`: deleted, evicted, requested, shutdown, restarting | evicted = idle, or closed to make room |
| `alephgrid_allocations_lost_total` | counter | | allocations of a previous process marked lost at start |
| `alephgrid_jobs_waiting` | gauge | `lane`: read, write | jobs queued in open workbooks, with the server's own reads |
| `alephgrid_jobs_running` | gauge | | jobs running |
| `alephgrid_job_wait_seconds` | histogram | `class`: interactive, bulk, long; `lane` | time in the workbook's queue; long = reads that take seconds or minutes: key figures, evidence of a change, copies, the search for missing function results |
| `alephgrid_job_duration_seconds` | histogram | `class`, `lane` | run time (queries, imports, exports, edits, fetches) |
| `alephgrid_jobs_total` | counter | `class`; `outcome`: ok, failed, cancelled, deadline_exceeded, rejected | rejected = the queue was full, or too many reads waited in the whole server |
| `alephgrid_websocket_connections` | gauge | | open sessions |
| `alephgrid_websocket_connections_total` | counter | | sessions opened |
| `alephgrid_imports_total` | counter | `result`: ok, failed | file imports |
| `alephgrid_import_bytes_total` | counter | | bytes of files imported |
| `alephgrid_upload_staged_bytes`, `alephgrid_upload_budget_bytes` | gauge | | staged uploads and their budget |
| `alephgrid_memory_budget_bytes`, `alephgrid_memory_reserved_bytes` | gauge | | `--memory-budget` and what open workbooks reserve of it |
| `alephgrid_threads_budget`, `alephgrid_threads_reserved` | gauge | | the same for engine threads. Reserved passes the budget when more workbooks are open than there are threads: each has one at the least |
| `alephgrid_disk_reserve_state` | gauge | `state`: held, released, off | one of them is 1 |
| `alephgrid_disk_reserve_releases_total` | counter | | times the reserve was given back because the disk filled up (the reserve comes back by itself once there is room, so the state alone can miss a short episode) |
| `alephgrid_disk_reserve_bytes`, `alephgrid_disk_free_bytes` | gauge | | reserve size, free disk at the data directory |
| `alephgrid_last_backup_timestamp_seconds` | gauge | | newest online backup in the backup directory (`--backup-dir`, else `.backups/`; Unix time; 0 when none). Offline backups made elsewhere are not seen |
| `alephgrid_backups_total` | counter | `trigger`: schedule, manual; `result`: ok, failed | online backups attempted |
| `alephgrid_backup_seconds` | histogram | | time an online backup took |
| `alephgrid_backup_state` | gauge | `state`: off, ok, failed, stale | scheduled backups, as `/readyz` reports them (one of them is 1) |
| `alephgrid_backup_last_failed` | gauge | | 1 when the last online backup attempt failed |
| `alephgrid_backup_interval_seconds` | gauge | | `--backup-every` (0: no schedule) |

Histogram buckets (seconds): 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1, 2.5, 5, 10, 30, 60,
300, 900, 3600.

## Alerts

Suggested Prometheus rules; tune thresholds to your workload.

| Alert | Expression | For | Means |
| --- | --- | --- | --- |
| Down | `up{job="alephgrid"} == 0` | 2m | the process does not answer (liveness) |
| NotReady | `alephgrid_ready == 0 and alephgrid_shutting_down == 0` | 2m | data directory not writable or control database not answering ([Health](#health-and-readiness)) |
| DiskReserveReleased | `alephgrid_disk_reserve_state{state="released"} == 1 or increase(alephgrid_disk_reserve_releases_total[15m]) > 0` | 0m | the disk filled up; follow [Disk is full](#disk-is-full) |
| DiskLow | `alephgrid_disk_free_bytes < 5 * 1024^3` | 10m | under 5 GiB free; imports and backups will start failing |
| AllocationStartFailures | `sum(increase(alephgrid_allocation_start_failures_total{reason=~"startup_failed\|owned_elsewhere\|incompatible"}[15m])) > 0` | 0m | a workbook could not be opened; see [stuck allocation](#a-workbook-will-not-open-or-its-compute-allocation-is-stuck) |
| CapacityRefusals | `sum(increase(alephgrid_allocation_start_failures_total{reason="capacity"}[15m])) > 3` | 0m | starts refused after waiting in line: raise `--memory-budget`, or lower `--min-workbook-memory` or `--make-room-after` ([How many workbooks can be open](#how-many-workbooks-can-be-open)) |
| StartQueue | `alephgrid_allocations_queued > 0` | 5m | starts keep waiting for capacity |
| JobWaitP95 | `histogram_quantile(0.95, sum by (le, class) (rate(alephgrid_job_wait_seconds_bucket[10m]))) > 5` | 10m | jobs wait over 5 s for their workbook's queue (interactive ones should wait well under 1 s) |
| JobsRejectedOrTimedOut | `sum(increase(alephgrid_jobs_total{outcome=~"rejected\|deadline_exceeded"}[15m])) > 5` | 0m | overloaded workbooks or too-short timeouts |
| MemoryBudgetNearLimit | `alephgrid_memory_reserved_bytes / alephgrid_memory_budget_bytes > 0.9` | 15m | open workbooks hold over 90% of the budget; new starts will close idle ones or wait |
| BackupFailed | `alephgrid_backup_last_failed == 1` | 0m | the last online backup failed: Administration → Backups says why (often disk space or permissions of `--backup-dir`) |
| BackupStale | `alephgrid_backup_state{state="stale"} == 1 or (alephgrid_backup_interval_seconds > 0 and time() - alephgrid_last_backup_timestamp_seconds > 2 * alephgrid_backup_interval_seconds + 600)` | 0m | no backup in two intervals of `--backup-every` |

## Support diagnostics

A diagnostics bundle is one JSON file to attach to a support request: version and build,
platform (OS, architecture, CPUs, memory), the effective configuration with every secret,
identity, URL and path shown only as `set` / `not set`, health, storage formats, sizes and
counts, metrics, and recent log lines.

- **From the running server:** Administration API `GET /api/admin/diagnostics` (instance
  admins; audited as `diagnostics_downloaded`). It includes the newest 200 log lines of the
  process.
- **From the data directory:** `alephgrid diagnose --data-dir DIR [--out FILE]`, with the
  same flags and environment as the server (in Docker: `docker exec <container> alephgrid
  diagnose --data-dir /data --out /data/diagnostics.json`). It reads files only, never a
  database, so it works while the server runs or is stopped; it has no log lines.

It never holds passwords, tokens, the SSO client secret or client id, the metrics token,
session cookies or emails. Outside the log lines it holds no workbook, space, user or file
names or ids, cell values, SQL text or paths. Log lines are copied as written (never request
bodies, headers or query strings; the address in a warning about a refused `Host` or `Origin`
reads `[address]`) with configured secrets, `agt_`/`agc_` tokens, cookies,
bearer credentials, emails and the data directory's path cut out. They keep request paths and
workbook ids, which match your own log; a line can name a file given to `alephgrid` on its
command line, and an engine error quoted in a warning can name a value (see [Logs](#logs)).
Read the bundle before you send it.

## Install

Two ways for a server you run yourself: the install script (a service on the host), or Docker
(next section). Both start with scheduled backups on.

**The install script.** `tools/install.sh` downloads the release archive for this OS and CPU,
checks its SHA-256, installs the binary and runs it as a service:

```bash
sh tools/install.sh --version 0.7.0                      # Linux: accounts on 127.0.0.1:7878
sh tools/install.sh --version 0.7.0 --host 0.0.0.0 --public-url https://grid.example.com
sh tools/install.sh --version 0.7.0 --dry-run            # print every step, change nothing
```

- **Linux** (systemd): the system user `alephgrid`, data in `/var/lib/alephgrid`, backups in
  `/var/lib/alephgrid-backups`, settings in `/etc/alephgrid/alephgrid.env` (any
  `ALEPHGRID_*` variable), the unit `/etc/systemd/system/alephgrid.service` with the file
  system read-only except those two folders. `sudo journalctl -u alephgrid | grep -i 'setup
  code'` shows the one-time setup code for `/setup`. Put a TLS proxy in front, or use Docker
  with deploy/team.
- **macOS** (launchd): an agent for your user (`~/Library/LaunchAgents/dev.alephgrid.server.plist`),
  data and backups in `~/Library/Application Support/Alephgrid`, logs in
  `~/Library/Logs/Alephgrid`. It defaults to `--auth local` (one person, no sign-in);
  `alephgrid open --data-dir …` opens a window that can make changes.

Options: `--auth`, `--host`, `--port`, `--public-url`, `--data-dir`, `--backup-dir`,
`--backup-every` (`off` for none), `--backup-keep`, `--prefix`, `--user`, `--no-service`.

**Upgrade with the script.** Run it again with a newer `--version`. It replaces the binary. Then:

- **Linux:** it keeps `/etc/alephgrid/alephgrid.env`, with your comments and the lines you added. An
  option you give changes only its own setting, or adds it if it is missing. `--backup-every off`
  and `--public-url ""` remove theirs. The script says which settings it changed. The unit file is
  written new, so give `--user` and `--prefix` again if you used them. Data and backup folders that
  exist keep their owner and mode, and the script says so. It warns when such a folder belongs to
  another user than the service, and shows the command that gives it to the service. The service is restarted.
- **macOS:** the settings are in the plist, which is written new from the options of this run. Give
  all your options again. The service is restarted.

**The settings file** on Linux can hold secrets, so only root can read it (owner root, mode 600).
systemd reads it as root before it starts the service as `alephgrid`. If other users could read the
file, as versions up to 0.6.0 left it, running the script again closes it and says so. If other
people use that server, change the secrets that were in it. If the file does not belong to root, or
other users can write to it, the script stops before it changes anything: somebody else could have
chosen the folders in it. Read the file, correct what is not yours, then
`sudo chown root:root /etc/alephgrid/alephgrid.env && sudo chmod 600 /etc/alephgrid/alephgrid.env`,
and run the script again. It stops too when the file is a link into a folder that others than root
can change. Edit it with
`sudoedit /etc/alephgrid/alephgrid.env`, one setting on each line, and restart the service.

The script refuses a download whose SHA-256 does not match, or a binary that reports another
version; nothing from the archive runs before the check. It expects these release artifacts
under `--base-url` (default `https://github.com/alephgrid/alephgrid/releases/download/vVERSION`),
as [tools/release/package.sh](../tools/release/package.sh) writes them:

| File | What |
| --- | --- |
| `alephgrid-VERSION-TARGET.tar.gz` | a folder `alephgrid-VERSION-TARGET/` holding the `alephgrid` binary and the notices |
| `alephgrid-VERSION-TARGET.tar.gz.sha256` | `<sha256>  alephgrid-VERSION-TARGET.tar.gz` |
| `SHA256SUMS` | the same lines for every archive (used when the `.sha256` file is missing) |

`TARGET` is `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `aarch64-apple-darwin` or
`x86_64-apple-darwin`. Before a release exists, package a local build and install it:

```bash
cargo build --release -p alephgrid-server
tools/release/package.sh 0.7.0 aarch64-apple-darwin target/release/alephgrid dist
sh tools/install.sh --version 0.7.0 --archive dist/alephgrid-0.7.0-aarch64-apple-darwin.tar.gz
```

To remove it: Linux `sudo systemctl disable --now alephgrid` and delete the unit, the env file
and the binary; macOS `launchctl bootout gui/$(id -u)/dev.alephgrid.server` and delete the
plist and the binary. The data and backups stay until you delete them.

## Windows

Versions after 0.6.0 have a native build for 64-bit Windows on Intel and AMD processors. It is tested
on Windows Server 2022. Nothing else has to be installed first: the C++ runtime is part of the program.

| You have | Type |
| --- | --- |
| Node | `npx alephgrid`, or `npm install -g alephgrid` |
| Python | `uvx alephgrid`, `pipx install alephgrid` or `pip install alephgrid` |
| Neither | the line below, in PowerShell |

```powershell
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/alephgrid/alephgrid/vX.Y.Z/tools/install.ps1))) -Version X.Y.Z
```

[tools/install.ps1](../tools/install.ps1) downloads the zip of that release and stops if its SHA-256
does not match. It unpacks the program into `%LOCALAPPDATA%\Programs\Alephgrid` and adds that folder
to your own `PATH`. It needs no administrator rights and does not change the execution policy.
To read it first, open the address in a browser. Options: `-InstallDir`, `-NoPath`, `-BaseUrl`.
On an older Windows the line may stop because it "could not create SSL/TLS secure channel". Then type
`[Net.ServicePointManager]::SecurityProtocol = "Tls12"` in the same window and run the line again.

- **Run it:** `alephgrid --data-dir "$HOME\alephgrid-data"`. Ctrl-C stops it.
- **Upgrade:** stop Alephgrid, then run the line again with the new version.
- **Remove it:** run the line again with `-Uninstall` in place of `-Version X.Y.Z`. Your data stays.

It is a program that you start, not a Windows service. The script does not set up backups. Add
`--backup-every 6h` when you start it ([Backups](#backups)).

**The program is not code-signed yet.** Windows does not know who made it.

- If you download the zip in a browser and start the program, Windows may show "Windows protected
  your PC" and speak of an unrecognized app. Check the download as shown below. If it matches,
  choose **More info**, then **Run anyway**. Your organization may have turned that choice off.
- On Windows 11, Smart App Control may block the program, however it was installed. It has no
  "Run anyway". Use Docker there.

To check a zip that you downloaded yourself, compare the two values:

```powershell
certutil -hashfile alephgrid-X.Y.Z-x86_64-pc-windows-msvc.zip SHA256
type alephgrid-X.Y.Z-x86_64-pc-windows-msvc.zip.sha256
```

Take the `.sha256` file from the [release page](https://github.com/alephgrid/alephgrid/releases). A
match shows that you have the file that is on that page. It does not show who built it:
[Check who built a download](#check-who-built-a-download) does.

**What is different on Windows:**

- Python functions do not work, because their sandbox does not exist there. Docker and WSL have them.
- ADBC drivers do not work yet.
- The master key cannot be kept in the system's credential store. `--master-key-keychain` is refused.
  Use the default key file, or another place from [Keys](#keys).
- Only the user who starts Alephgrid can open a data folder that Alephgrid makes. A folder that is
  already there keeps its access list, and so does the folder for `--backup-dir`: a new one takes the
  list of the folder it is in. Check who can read them. More: [SECURITY.md](SECURITY.md#the-data-folder-on-windows).
- Key files need a drive that keeps access lists, such as NTFS. FAT and exFAT drives are refused.
- If you close the console window, the server has about five seconds to stop. If you sign out of
  Windows, it has none. Confirmed changes are safe. Ctrl-C lets running work finish.
- A backup made while a change is running can fail after 30 seconds. Make it again.
- Deleting or moving a workbook can fail while another program has its files open, such as a virus
  scanner or a backup program. Try again when it is done.
- When the database reports a full disk, the server recognizes that only on English Windows.
- It was tested only on Windows Server 2022, not on Windows 10 or 11.

## Check who built a download

Releases after 0.7.0 are signed with [Sigstore](https://www.sigstore.dev). A signature shows that
this project's builds on CircleCI made the file, and that nobody changed it since. The check is free
and needs no account. It needs [cosign](https://github.com/sigstore/cosign/releases) 3 or later.

**It does not remove warnings.** macOS and Windows do not look at these signatures. They warn about a
file from a browser as before.

An archive has its signature beside it on the
[release page](https://github.com/alephgrid/alephgrid/releases), in a file of the same name with
`.sigstore.json` at the end. Download both and type, on one line:

```sh
cosign verify-blob --bundle alephgrid-X.Y.Z-TARGET.tar.gz.sigstore.json --certificate-identity https://circleci.com/api/v2/projects/c4504935-cf49-492d-b833-4af3ee0f2dde/pipeline-definitions/266aeef3-3829-5fe0-adeb-65a667c49bf3 --certificate-oidc-issuer https://oidc.circleci.com/org/88c3dc48-7d14-428d-9f5d-0e4a1c7c2a39 alephgrid-X.Y.Z-TARGET.tar.gz
```

It must print `Verified OK`. For Windows the file is `alephgrid-X.Y.Z-x86_64-pc-windows-msvc.zip`.

Every archive and SBOM is in the signed list of checksums. Check the list, then the files that you have:

```sh
cosign verify-blob --bundle SHA256SUMS.sigstore.json --certificate-identity https://circleci.com/api/v2/projects/c4504935-cf49-492d-b833-4af3ee0f2dde/pipeline-definitions/266aeef3-3829-5fe0-adeb-65a667c49bf3 --certificate-oidc-issuer https://oidc.circleci.com/org/88c3dc48-7d14-428d-9f5d-0e4a1c7c2a39 SHA256SUMS
sha256sum --ignore-missing -c SHA256SUMS      # macOS: shasum -a 256 --ignore-missing -c SHA256SUMS
```

The Docker image:

```sh
cosign verify --certificate-identity https://circleci.com/api/v2/projects/c4504935-cf49-492d-b833-4af3ee0f2dde/pipeline-definitions/266aeef3-3829-5fe0-adeb-65a667c49bf3 --certificate-oidc-issuer https://oidc.circleci.com/org/88c3dc48-7d14-428d-9f5d-0e4a1c7c2a39 ghcr.io/alephgrid/alephgrid:X.Y.Z
```

**What it does not show.** The two long values name the project on CircleCI, not a release. Anyone who
may start a build of this project, and any code that runs in one, can get a signature with the same
values. You can read more in the certificate. For a release, the line after `.1.14` must end in
`refs/tags/vX.Y.Z`, and the line after `.1.11` must end in `""`, not in `ssh-rerun`:

```sh
jq -r .verificationMaterial.certificate.rawBytes SHA256SUMS.sigstore.json | base64 -d | openssl x509 -inform DER -noout -text | grep -E -A1 '57264\.1\.(11|14):'
```

Do this after `cosign` printed `Verified OK` for the same file. It finds a signature made from a branch in
the ordinary way. It does not stop a person who has access to our builds and wants to deceive you. For
the Docker image we have no such command yet.

The npm packages and the PyPI wheels have no such signature.

## Docker

The image (`ghcr.io/alephgrid/alephgrid`) is published with each release. To build it from a
checkout instead, run `docker build -t ghcr.io/alephgrid/alephgrid .` (the localhost and team
Compose files below use that build when `ALEPHGRID_VERSION` is not set). The [Dockerfile](../Dockerfile) has three stages: the web UI, the
server binary with the UI embedded, and a small Debian image that runs it. It runs as the user
`alephgrid`, uid and gid 10001, never as root. Data lives in `/data` (`ALEPHGRID_DATA_DIR`);
`/backups` is for backups (`ALEPHGRID_BACKUP_DIR=/backups` for scheduled ones, `--backup-to
/backups/...` for offline ones). Both are owned by that user in the image.

- **Named volume** (`-v alephgrid-data:/data`): nothing to set up. Docker creates the volume
  from the image's `/data`, owned by 10001.
- **Host folder** (bind mount, `-v /srv/alephgrid:/data`): Docker keeps the folder's owner, so
  give it to 10001 before the first start, or the server stops with "permission denied":

  ```bash
  sudo mkdir -p /srv/alephgrid && sudo chown -R 10001:10001 /srv/alephgrid
  ```

  Or run the container as yourself, with a folder you own:
  `docker run --user "$(id -u):$(id -g)" -e HOME=/tmp -v "$PWD/data:/data" …`.

Ready-made Compose files:

| File | For |
| --- | --- |
| [deploy/localhost/compose.yaml](../deploy/localhost/compose.yaml) | one person: no sign-in, published on `127.0.0.1:7878` only, other host names refused, a daily backup into a volume |
| [deploy/team/compose.yaml](../deploy/team/compose.yaml) | a team: accounts, HTTPS through Caddy with `ALEPHGRID_PUBLIC_URL`, health checks on `/readyz`, memory and CPU limits, settings from `.env` ([.env.example](../deploy/team/.env.example)), backups every 6 hours into a backups volume |
| [docker-compose.yml](../docker-compose.yml) | building the image from a checkout: accounts, published on `127.0.0.1:7878` only, backups every 6 hours |

Both images set `HEALTHCHECK` to `alephgrid health`. In the team setup Caddy starts once
Alephgrid is healthy; JSON logs go to `docker compose logs alephgrid`. The server's DuckDB
memory follows the container's memory limit (80% of it) unless `ALEPHGRID_MEMORY_BUDGET` is set.

Offline backup with Compose (the server is stopped for it; copy the result off the host):

```bash
docker compose stop alephgrid
docker compose run --rm alephgrid --backup-to /backups/backup-$(date +%Y%m%d)
docker compose start alephgrid
docker compose cp alephgrid:/backups ./alephgrid-backups   # then move it to another machine
```

## Backups

- **Scheduled**: `--backup-every 6h` (`ALEPHGRID_BACKUP_EVERY`; `30m`, `1d`, at least a minute)
  makes an online backup on that interval while the server runs. The first one runs a minute
  after start when the newest backup is older than the interval (or there is none). After a
  failure it tries again within 30 minutes.
- **Online, now**: Administration → Backups → **Back up now** (instance admins), or
  `POST /api/admin/backups`.
- **Offline**: with the server stopped, run
  `alephgrid --data-dir DATA --backup-to /other/disk/backup-YYYYMMDD` (a new directory).

Online backups (scheduled or not) are consistent copies of every workbook and of the control
database, made while work continues. Only one runs at a time, and only if there is room on the
disk. They go to `--backup-dir` (`ALEPHGRID_BACKUP_DIR`; default `<data dir>/.backups/`) as
`backup-<time>`, and the newest `--backup-keep` (default 5) are kept; older ones are removed
after each new one. `GET /api/admin/backups` lists them. Put `--backup-dir` on another disk
or volume: a backup on the data's disk does not survive the disk.

**Copies off the host.** With an S3-compatible bucket configured, every online backup is copied
there after it is made (server configuration only; nothing in a request names a bucket):

```bash
export ALEPHGRID_BACKUP_S3_ACCESS_KEY_ID=…  ALEPHGRID_BACKUP_S3_SECRET_ACCESS_KEY=…
alephgrid --backup-every 6h \
  --backup-s3-endpoint https://s3.eu-west-1.amazonaws.com --backup-s3-bucket acme-backups \
  --backup-s3-prefix alephgrid --backup-s3-region eu-west-1      # --backup-s3-virtual-hosted for bucket.host/key
```

Each file goes up with one signed `PUT` (AWS Signature V4) to `<prefix>/backup-<time>/<path>`,
carrying its SHA-256 so the store refuses a changed body; the manifest goes last, so a copy with
a manifest is complete. The endpoint must use HTTPS (plain HTTP only with
`--allow-private-lake-endpoints`, for a local test store). A file over 5 GiB is not copied and
the copy fails with that reason. Administration → Backups shows the last copy (`offsite`), the
metrics count `alephgrid_backup_copies_total`, and the audit log has `backup_copied` and
`backup_copy_failed`. The bucket's own retention keeps old copies: the server never deletes
there. To restore, download a copy and run `alephgrid backup verify` on it first.

Every attempt is recorded: Administration → Backups shows the schedule, the last attempt and
why it failed (also `GET /api/admin/backups/status`); `/readyz` reports `backups` (`failed` or
`stale` make it `degraded`); the metrics have `alephgrid_backups_total`,
`alephgrid_backup_state` and `alephgrid_backup_last_failed` ([Alerts](#alerts)); the audit log
has `backup_created` and `backup_failed` (actor `system` for scheduled ones), which the controls
report lists as backup history ([SECURITY.md](SECURITY.md#controls-report)).

**Check a backup** without restoring it:

```bash
alephgrid backup verify /srv/alephgrid-backups              # every backup-* in a folder
alephgrid backup verify /srv/alephgrid-backups/backup-1796546266000 --deep
```

It checks the manifest, every checksum (the control database and each workbook), that every
file is a plain file and that each `workbook.json` names its workbook; `--deep` also opens a
copy of each workbook and checks its revision. It exits non-zero when a backup is damaged, so a
cron job or a monitoring check can run it on the copies you keep elsewhere. Administration →
Backups → **Verify** (`GET /api/admin/backups/{name}/verify`) runs the same checks, without
`--deep`.

A backup is a plain directory: `manifest.json` (version, revisions and SHA-256 checksums),
`control.duckdb` (accounts, roles, sessions, tokens, audit log) and one folder per workbook.
Trash, staged uploads, exports and Python scratch space are left out.

**Back up the master key separately.** Every stored secret (sessions, service tokens, agent
connections, invitations) is a keyed hash under a key derived from the master key,
`<data dir>/.control/keys/master.key` (or the file given with `--master-key-file`, or
`ALEPHGRID_MASTER_KEY`). Backups never contain it, so a copied backup cannot be used to check or
plant a credential. Keep a copy of the key somewhere other than the backups, such as a password
manager or a secrets store.

**Copy every backup to another device or host**; a backup on the same disk does not survive
the disk. Any file copy works, because restore checks every checksum and refuses a damaged copy:

```bash
rsync -a /srv/alephgrid-backups/ backup-host:/backups/alephgrid/       # online backups
rsync -a /other/disk/backup-YYYYMMDD backup-host:/backups/alephgrid/   # an offline one
ssh backup-host alephgrid backup verify /backups/alephgrid             # check the copies
```

## Restore

On the same host or a clean one:

1. Install the same version of Alephgrid that made the backup, or a newer one (a newer one
   migrates older workbooks when they open; an older one refuses newer files).
2. Copy the backup directory to the host, and check it: `alephgrid backup verify DIR`.
3. Restore into an empty or missing directory, with no server using it:
   `alephgrid --data-dir /srv/alephgrid --restore-from /backups/backup-YYYYMMDD`.
   Every checksum is verified and each workbook is opened and checked before anything is put
   in place; a directory that is not empty is refused. On Windows the restored directory is open
   only to the user who restores it, so restore as the user who runs the server. On Linux and
   macOS an empty directory that is closed to others stays closed. With Docker, restore into a
   new volume:

   ```bash
   docker run --rm -v alephgrid-data:/data -v /backups/backup-YYYYMMDD:/restore:ro \
     ghcr.io/alephgrid/alephgrid:X.Y.Z --restore-from /restore
   ```

   (the backup must be readable by uid 10001).
4. Put the old master key back: copy `master.key` into `<data dir>/.control/keys/`, replacing
   the one the restore made, or start with the same `--master-key-file`. Without it the
   restore still works, but everyone signs in again and service tokens and agent connections
   must be made again.
5. Start the server on that directory. Users, roles, spaces, service tokens and agent
   connections come back; so do sign-in sessions that had not expired when the backup was made.
   To end those sessions, disable and re-enable the users concerned, or reset passwords.

`tests/backup.rs` runs this procedure with the binary (accounts, a member, a service token, a
table and a sheet; back up elsewhere, lose the original, restore into an empty directory, sign
in and read everything back).

## The time zone of TODAY and NOW

`TODAY()` and `NOW()` are worked out on the server, in one time zone for all its workbooks:

- `--auth local` on your own computer: the zone of the computer. It is read when the server starts.
- Any other server: UTC. `--time-zone Asia/Kolkata` (or `ALEPHGRID_TIME_ZONE`) sets another one.

The zone is not kept with a workbook. A workbook that moves to another server says the date there. SQL and
table formulas do not use this zone.

## Upgrades

1. Make a backup and copy it off the host.
2. Stop the server, replace the binary (or change the image tag; pin versions in Compose rather
   than using `latest`) and start it again.
3. A workbook written in an older storage format is migrated the first time it opens. The old
   file is kept next to it as `data.duckdb.v<N>.bak`; delete those once the new version has run
   well for a while.

**Rollback limits.** Going back to an older version is not supported once a workbook has been
migrated: the older version refuses files that are newer than it understands. To roll back,
stop the server, restore the backup from step 1 into an empty directory with the older binary,
and start that. Changes made after the backup are lost, so take the backup just before
upgrading. Before 1.0, a minor version may migrate the storage format (see CHANGELOG.md).

## Runbooks

### A workbook will not open, or its compute (allocation) is stuck

1. Open it. The Compute panel (toolbar → Compute) shows its state and, when it failed, why.
2. **Cancel** stops a start that has not finished (or is waiting in line for capacity).
   **Restart** stops and starts it again; work that was not acknowledged as saved is resent by
   open clients. The API equivalent is `POST /api/workbooks/{id}/runtime` with
   `{"action": "cancel"}` or `{"action": "restart"}`.
3. Administration → Workbooks and memory (`GET /api/admin/resources`) lists the open workbooks
   with their memory, threads and jobs. Administration → Sessions lists live connections.
4. If it still fails, stop the server, make an offline backup, and look at the log lines with
   that `workbook`. Do not delete its directory. On the next start, allocations left by the
   previous process are marked lost and cleaned up.

### A job is stuck

Bulk jobs (imports, queries, sorts, copies, exports) stop by themselves at `--job-timeout`
(1 hour by default), interactive requests at `--request-timeout` (30 s). Copying a whole workbook
(a duplicate, a version, a backup) has no such limit, because it takes as long as the disk needs. It
is only given up after a day and `--job-timeout`.

1. The person who started it cancels it in the UI, or anyone who can edit the workbook calls
   `DELETE /api/workbooks/{id}/jobs/{job}`. Only that job is interrupted. A job stopped by a
   cancel or its deadline is logged as `job stopped` with its `workbook` and `job`.
2. If it does not stop, **Restart** the workbook's compute (above). As a last resort, stop the
   server: on SIGTERM running work gets `--shutdown-grace` (30 s) and is then interrupted;
   committed changes are safe.

### Disk is full

The server keeps a small **disk reserve** (`.control/reserve`, 32 MiB by default,
`--disk-reserve`). When a change runs out of space it is rolled back, and the server deletes the
reserve at once: a rolled-back change's blocks stay inside the workbook file, so without the
reserve the disk would stay full and the server could not record state or restart. With it, the
server keeps working well enough for you to free space. Administration → Overview shows the free
disk and whether the reserve is held; `/readyz` answers `degraded` with
`"disk_reserve": "released"`, and the log says "the disk is full". The reserve comes back by
itself once there is room for it and twice as much again.

Backups refuse to start without room for them, and a workbook at its size limit
(`--max-workbook-size`) accepts only changes that remove data. Free space by doing any of:

- empty the trash;
- delete old backups (Administration → Backups), after copying them off the host;
- remove expired `.exports` and `.agent-results` files (the server also sweeps them);
- grow the volume.

Then check that `/readyz` reports `"disk_reserve": "held"` again.

### Lost admin password

Passwords are stored only as hashes, and no one can read or reset another user's password from
the UI. An instance admin who lost theirs:

1. If another instance admin can sign in, nothing is urgent; still reset the password below.
2. Stop the server (`docker compose stop alephgrid`).
3. Set a new password:

   ```bash
   ALEPHGRID_NEW_PASSWORD='a new long password' alephgrid --data-dir DATA --reset-password admin@example.com
   # Docker:
   docker compose run --rm -e ALEPHGRID_NEW_PASSWORD='a new long password' alephgrid --reset-password admin@example.com
   ```

   Without `ALEPHGRID_NEW_PASSWORD` the password is read from standard input. It refuses
   while a server uses the directory, ends the user's sessions and records `password_reset`
   (actor `cli`) in the audit log. It does not enable a disabled account.
4. Start the server and sign in. Accounts that sign in only with single sign-on have no
   password; their access is managed at the identity provider.

### Restore from a backup

1. Pick the backup (`GET /api/admin/backups`, or the copies on the backup host). Prefer the
   newest one taken before the problem.
2. Stop the server. Do not restore over the live directory: move it aside (or keep the volume)
   until the restore is checked.
3. Restore into an empty directory or new volume as in [Restore](#restore), with the same or a
   newer version, and start the server on it.
4. Check: `/readyz` is `ok`, an admin signs in, the workbooks open with the expected history.
5. To recover a single workbook instead, restore into a separate directory, start a second
   server on it (another `--port`), export what you need and import it into the live server.

### Upgrade, and roll back

1. Read the release notes (CHANGELOG.md) for storage changes.
2. Back up and copy the backup off the host, then upgrade as in [Upgrades](#upgrades).
3. Check `/readyz`, sign in and open a few workbooks.
4. To roll back: stop the server, restore the pre-upgrade backup into an empty directory with
   the older version and start that. Changes since the backup are lost; an older version
   cannot open workbooks the newer one migrated.

### Rotate credentials

- **Single sign-on client secret**: create a second secret for the client at the identity
  provider, set it as `ALEPHGRID_OIDC_CLIENT_SECRET` (in `.env` with Compose) and restart the
  server (`docker compose up -d` recreates it). Sign in with SSO once to check, then delete the
  old secret at the identity provider. People already signed in stay signed in: sessions are
  the server's own, not the identity provider's.
- **Single sign-on client**: to move to a new client id, set `ALEPHGRID_OIDC_CLIENT_ID` and the
  secret together, register `https://<your host>/api/auth/oidc/callback` as its redirect URI,
  and restart.
- **Service tokens**: create the new token (space menu → Service tokens…), switch the client,
  then revoke the old one.
- **Agent connections**: create a new connection, update the MCP client, then revoke the old
  connection.
- **Assistant keys**: each person replaces or removes their own under **Assistant** (Home, or the
  account menu), and revokes the old key at the provider.
- **Passwords**: users change their own under their account; changing it ends their other
  sessions. A lost admin password: see above.
- **A user who should lose access at once**: an instance admin disables the account, which ends
  its sessions, or an organization admin removes them from the organization.
- **Bootstrap admin password** (`ALEPHGRID_BOOTSTRAP_PASSWORD`): used only while there are no
  users; remove it from the environment after the first start.

### Keys

The master key (`.control/keys/master.key`) is the root of every derived key: the pepper that
stored secrets are hashed under, `mac` (sign-in flows) and `enc` (sealed lake credentials). The
receipt keys (`receipts.key`, Ed25519, and `receipts.mldsa.key`, ML-DSA-65) and the workload
identity key (`wid.key`) are separate files.

**Where the master key lives.** Give one of:

| Flag | Where | Rotated by `keys rotate-master` |
|---|---|---|
| (none) | `.control/keys/master.key`, made at first start | yes |
| `--master-key-file FILE` | a file you manage | yes |
| `ALEPHGRID_MASTER_KEY` | 64 hex characters in the environment | no |
| `--master-key-keychain SERVICE[/ACCOUNT]` | the macOS keychain, or the Secret Service (`secret-tool`) on Linux; made at first start; not on Windows | yes |
| `--master-key-command CMD` | the first line a command prints (Vault, 1Password, a hardware token) | no: rotate it where it is kept |
| `--master-key-kms KEY` | wrapped by an AWS KMS key: only `.control/keys/master.key.kms` is on disk, and each start calls KMS `Decrypt` | yes |

With KMS, the server reads AWS credentials from its environment and the region from the key
ARN, `--master-key-kms-region` or `AWS_REGION`. Losing access to the KMS key loses every
session and token and every sealed lake credential: back up `master.key.kms` and keep the KMS
key.

**Receipts are signed twice.** Each new receipt carries an Ed25519 signature and an
ML-DSA-65 (FIPS 204) signature over its hash. Receipts written before the post-quantum key
existed are covered by a `pq_anchor` receipt written at the first start: its hash chains to
all of them. `alephgrid receipts verify FILE --public-key receipts.pub` checks both when the
file is the `/.well-known/alephgrid/receipts.pub` document (or pass `--pq-public-key HEX`).
Anchors sent to `--anchor-url` carry both signatures as well.

- **On a running server**, an instance admin rotates one purpose with
  `POST /api/admin/keys/rotate {"purpose": "mac" | "enc" | "wid"}` (needs a recent sign-in).
  `mac` ends sign-ins in progress only; `enc` seals every stored lake credential again; `wid`
  makes a new workload identity key and keeps the old one published until the next rotation.
- **With the server stopped**, `alephgrid keys rotate-master` writes a new master key. Every
  sign-in session, service token, agent connection, OAuth grant and invitation ends (they were
  hashed under the old key); lake credentials are sealed again and kept. A rotation that stops
  half way is finished or undone at the next start.
- **After a suspected leak**, stop the server and run `alephgrid keys compromise`: the same as
  `rotate-master`, plus a new workload identity key. Update AWS trust policies that pin the old
  key id. The receipt key is kept, so old receipts still verify. Then: check the audit log
  (`GET /api/admin/audit`) and the receipt ledger (`alephgrid receipts verify`), ask people to
  sign in again, and re-create agent connections and service tokens.
- **Backups with keys**: `--backup-to DIR --include-keys` stores the master key and both
  receipt keys in `keys.sealed`, encrypted under a passphrase (`ALEPHGRID_BACKUP_PASSPHRASE` or
  `--keys-passphrase-file`, at least 12 characters, Argon2id). `--restore-from DIR` with the
  same passphrase restores them. Keep the passphrase apart from the backup.

### Incident: data looks wrong

1. Open the workbook's **History**. Every change shows who made it and when. Table changes can be
   undone as a new change unless someone has changed the same cells since.
2. The audit log (Administration → Audit log, or the organization's Activity) records imports,
   exports, sharing changes and agent tool calls.
3. If a change cannot be undone, restore the most recent good backup into a new data directory
   and copy the workbook across (see "Restore from a backup", step 5). Restoring is per data
   directory, so do not restore over the live one.

### Cluster mode

Several servers can share one control database and send each workbook's requests to the
server that holds it.

1. **One control database.** Create a PostgreSQL database and start every node with
   `--control-db postgres://alephgrid:…@db.internal/alephgrid` (or `ALEPHGRID_CONTROL_DB`).
   Users, sessions, spaces, grants, OAuth tokens, receipts, the audit log and replay sets then
   live there, so a person signed in on one node is signed in on all. Run
   `alephgrid extensions install` on each node first (it installs DuckDB's `postgres`
   extension). Every node needs **the same master key** (a shared `--master-key-file`, the
   same keychain entry, or `--master-key-kms` with the same key and the same
   `master.key.kms`) and the same `--public-url`.
2. **Access changes.** Start each node with `--cluster-node https://this-node`,
   `--cluster-peers https://a,https://b` and `--cluster-trust peers.json` (the peers'
   `/.well-known/alephgrid/keys.json` documents merged into one `{"keys": [...]}`). Nodes sign
   each message with their ticket key (`.control/keys/ticket.key`, PASETO v4.public,
   5 minutes at most, used once), so a revoked agent or a disabled person is refused on every
   node at once. A lost message delays a revocation by at most 30 seconds.
3. **One node per workbook.** A workbook's files stay on the node that made it; the shared
   database records which (`workbook_placement`). Any node passes requests for a workbook
   another node holds to it: the REST routes under `/api/workbooks/{id}` and
   `/api/trash/{id}`, the WebSocket `/ws/{id}`, and MCP calls that name the workbook. The
   holding node authenticates and authorizes each request itself. Workbook lists merge every
   node's. Put the nodes behind any load balancer; no stickiness is needed.

Limits: a workbook does not move between nodes, and a node that is down makes its workbooks
unavailable (requests get 502) until it returns. Back up each node's data directory and the
PostgreSQL database. Without `--control-db`, nodes share revocations only.

### Notifications and receipt anchoring

- `--notify-webhook URL` posts an event when an agent proposes a change and when a person
  decides: ids, state, title, row counts and the review link, never rows. It also posts
  `source.drift` when a refresh finds rows of a linked table that changed at the source without
  a write-back of the ledger (counts only). Each carries an
  `Alephgrid-Ticket` header (audience = the URL, scope `notify`, `body_sha256` of the body);
  check it with the server's `/.well-known/alephgrid/keys.json`.
- `--anchor-url URL` posts the receipt chain's head (sequence number and hash, signed with the
  receipt key) every `--anchor-minutes` (10) when it moved. Whoever keeps those heads can
  later show that history before them was not rewritten. The post also carries the receipt
  log's newest checkpoint and a consistency proof, so the anchor can be a witness
  (`<witness>/anchor`).

### Receipt log, witnesses and public anchors

The receipts also form a Merkle log with signed checkpoints
([SECURITY.md](SECURITY.md#tamper-evidence)).

| Flag | Default | What |
|---|---|---|
| `--log-origin NAME` | `<public host>/receipts` at first start | the log's name in its checkpoints |
| `--checkpoint-seconds N` | 60 | a checkpoint this often while receipts arrive (and at every sign-off); 0: only at sign-off |
| `--seal-minutes N` | 60 | a sealed checkpoint (ML-DSA-65 and SLH-DSA too) this often; sealed ones go to the anchors |
| `--witness "KEY URL"` | none | a witness (repeat); `alephgrid witness init` prints its key |
| `--witness-quorum N` | 1 with witnesses | cosignatures before a checkpoint is published |
| `--tsa-url URL` | off | RFC 3161 time-stamps of sealed checkpoints (hash only) |
| `--ots-calendar URL` | off | OpenTimestamps calendars (repeat; hash only) |
| `--verify-every INTERVAL` | 1h | scheduled self-verification; `off` to stop |

Run a witness on another machine: `alephgrid witness init --dir w --name audit.example.com`,
`alephgrid witness watch --dir w --log "$(curl -s https://grid.example.com/.well-known/alephgrid/log.pub | jq -r .verifier_key)"`,
`alephgrid witness serve --dir w --listen 0.0.0.0:7880` behind TLS, then start the server with
`--witness "<printed key> https://audit.example.com/"`. Rotate a signing key with the server
stopped: `alephgrid keys rotate-signing receipts` (or `checkpoints`, `evidence`, `root`).

## Linked Postgres tables

People link a table or view of a Postgres database into a workbook; the server reads it and
keeps it fresh, and can write approved changes back.

1. **Make two roles in Postgres.** One reads, one writes; the write role is optional and used
   only to write approved changes back.

   ```sql
   CREATE ROLE alephgrid_read LOGIN PASSWORD '…';
   GRANT USAGE ON SCHEMA sales TO alephgrid_read;
   GRANT SELECT ON sales.orders, sales.customers TO alephgrid_read;

   CREATE ROLE alephgrid_write LOGIN PASSWORD '…';
   GRANT USAGE ON SCHEMA sales TO alephgrid_write;
   GRANT SELECT, INSERT, UPDATE, DELETE ON sales.orders TO alephgrid_write;
   ```

   Write-back needs a primary key on the table. Large changes use a temporary table, so the
   write role needs `TEMPORARY` on the database (granted to `PUBLIC` by default).

   Required for write-back: a marker table. Each write-back adds one row to it in the same
   transaction as the change, so a second attempt for the same change is refused (applied at
   most once, new rows without a natural key included), and after a crash the server can always
   tell whether a write committed, even after Postgres has forgotten the transaction's status.
   Write-back cannot be turned on until the table exists and both roles have the rights below;
   if it goes missing later, approvals of written-back changes are refused and the changes stay
   pending.

   ```sql
   CREATE SCHEMA alephgrid;
   CREATE TABLE alephgrid.applied (
     workbook text NOT NULL, changeset text NOT NULL, attempt text NOT NULL,
     digest text NOT NULL, xid text NOT NULL, at timestamptz NOT NULL DEFAULT now(),
     PRIMARY KEY (workbook, changeset));
   GRANT USAGE ON SCHEMA alephgrid TO alephgrid_write, alephgrid_read;
   GRANT SELECT, INSERT ON alephgrid.applied TO alephgrid_write;
   GRANT SELECT ON alephgrid.applied TO alephgrid_read;
   ```
2. **Add the connection** (space owner): space menu → *Lake connections…* → *Add connection* →
   Postgres. Give the host (a host name or IP address only), port, database, the read user and
   password, and optionally the write user and password. TLS is on and the server's certificate
   is checked against the system's certificate authorities; paste the provider's CA (PEM) when
   it uses its own (some managed services do). *Test* lists what the read user may select and
   says whether the write credential signs in. *Write credential…* sets, replaces or removes it.
3. **Link a table** (editors): in a workbook, File → *Link a Postgres table…*. Name an
   updated-at column if the table has one: refreshes then read only changed rows. Without one,
   a table on Postgres 13 or later is read incrementally by transaction id, else whole.
4. **Keep it fresh**: click the source's name at the right of the formula bar. *Refresh now* reads
   the source at once; *Refresh* sets a schedule: every so many minutes (5 to 10,080), or daily at
   a time in a time zone. Schedules run only while the server runs, at most two refreshes at a
   time, and as the person who set them. When that person loses access, the schedule pauses until
   someone sets it again. A refresh that fails is tried again after twice the time, up to a day.
   A running refresh shows the rows read and can be cancelled. A source has 30 minutes to send
   its rows. A workbook in the trash loses its schedules.
5. **Write-back** (space owners): *Linked tables…* → *Turn on write-back…*. From then on an
   approved change to the table is written to Postgres first. The dialog asks how the rows a
   change only read are guarded: by default they are locked `FOR SHARE` in the write
   transaction and compared with the workbook's copy; *Serializable* runs the write at
   `SERIALIZABLE` instead, which also catches rows that appeared (and may retry on
   serialization failures). The rows read are those of linked tables of the same connection
   that the agent's evidence read or the change's SQL names, up to 100,000 rows per table;
   larger tables, and tables of other connections, are checked only in the copy, and the
   receipt says which.

   The write session sets `lock_timeout` 10 s and `statement_timeout` 300 s, and on Postgres 17
   and later `transaction_timeout` 540 s, shorter than the ten minutes the reconciler waits.
   Transaction ids come from `pg_current_xact_id()` (Postgres 13 and later; `txid_current()`
   before), and the reconciler asks `pg_xact_status()` (`txid_status()` before).

**A person's own edits.** A connected table is read-only, on the server too, until write-back is
on. An owner turns it on from the source's name: Alephgrid asks for the write user when there is
none, and shows the statements for the marker table, or runs them with the write user. From then
on what people type waits in the workbook, marked, and Postgres does not change. *Review and send*
lists changed cells, new rows and deleted rows. *Send* writes all of them in one transaction, each
row only if it is still as it was, or none of them. If a row changed in Postgres, nothing is
written; the table is refreshed and the row shows both values to choose from. A refresh keeps what
waits. The key of an existing row cannot be edited. At most 50,000 cells wait per table. The
person who sends needs the right to approve changes; the space's approval rules still apply.
Agents cannot send, and cannot change a connected table's waiting edits.

Network: private, loopback and link-local addresses are refused unless the server runs with
`--allow-private-lake-endpoints` (needed for a database on the same host or a private
network, and for `sslmode disable`). For a database in a private network, prefer giving the
server that flag together with egress rules that let it reach only that database.

Egress rules are worth having without the flag too. For Flight SQL the reading process looks a
host name up again after the server checked it, so a name that changes its address in between is
not caught. (S3, Iceberg and Lance reads go through a proxy inside the server that checks the
address it connects to.) A firewall that keeps the server away from private and metadata
addresses closes that. One person can try at most ten connections a minute.

The server's own AWS identity: with accounts on, a connection cannot use it (`credential_chain`,
S3 Tables and Glue catalogs), and cannot read Lance files on the server's disk. Everything the
server's role can read would be open to the space. To allow it, start the server with
`--allow-lake-server-identity`; then only an administrator of the server can add such a connection.
Connections of this kind that were added earlier stop working until the flag is set. Without
accounts, the person's own AWS identity is used as before.

A server without accounts that listens only on this computer (the default when you run
`alephgrid`) reaches Postgres, MySQL and Redshift on this computer and on private networks without the flag, and
without TLS there. Link-local addresses stay refused. This is for these databases only, and it ends as
soon as accounts are on, a public URL is set, or the server is part of a cluster.

MySQL, MariaDB and Redshift tables are linked, refreshed and scheduled the same way, but are never
written to: see [MYSQL.md](MYSQL.md) and [REDSHIFT.md](REDSHIFT.md).

When something goes wrong:

- **"The source moved since this change was reviewed"**: rows changed in Postgres after the
  last refresh. Nothing was written. Refresh the table; the agent proposes again.
- **"The data this change relied on moved at the source"**: rows the change was computed from
  (not the ones it writes) differ between Postgres and the workbook's copy. Nothing was
  written. Refresh the named table; the agent proposes again. Rows a source trigger or default
  changed during an earlier write-back differ in the copy until the next refresh.
- **"The source's marker table alephgrid.applied is gone"**: someone dropped the marker table
  or revoked the write role's rights. Nothing was written; create it again (above) and approve
  again.
- **A refresh fails with "the columns … changed"**: the table's shape changed in Postgres. Link
  it again (as a new table), then drop the old one.
- **"Changed at the source outside the ledger"** (explorer, *Linked tables…*): a refresh found
  rows that changed in Postgres since the last read without a write-back of this server. Who
  and when are not known; the note lists the keys, and the audit log has a `source_drift` event
  with them. With `--notify-webhook` set, a `source.drift` event is posted (counts only). Look
  into it in Postgres (its logs, or the application that writes the table), then *Dismiss*.
  Reads of changed rows cannot see deleted rows; *Read whole* checks those too.
- **"written to the source … but the workbook could not record it"**: Postgres has the change,
  the workbook does not. The server logs it at error level (`write-back committed at the source
  but the workbook could not record it`), records `writeback_unreconciled` in the audit log and
  a `change` receipt with the source transaction id, and refreshes the table within a minute,
  which brings Postgres's rows in. Check that the refresh ran (*Linked tables…*); the
  changeset stays `failed` and is not applied again.
- **The source cannot be reached at approval**: nothing is written and the change stays
  pending; approve it again later.
- **The server stopped during a write-back.** Every write-back has an intent row in the
  control database (`source_writebacks`) written before Postgres is touched, with the
  Postgres transaction id recorded before `COMMIT`. Within about ten minutes of a start, the
  reconciler settles open intents: if the marker row or the transaction status says it
  committed, the change is recorded in the workbook (once); if not, the intent is closed and the
  change stays pending. Each settlement is a receipt from `reconciler`. The marker row answers
  for as long as it is kept; if someone deleted it and Postgres no longer knows the status, the
  table is read whole from Postgres and the server logs an error naming the transaction; check
  it in Postgres by hand.
- **"Outcome unknown"** on a change (review page, inbox): the connection to Postgres was lost
  while it committed, or the server stopped or failed between writing the workbook and the
  control database. Nothing is sent again automatically. The reconcilers settle it: write-backs
  with a recorded transaction id are asked about after a minute; a local apply is settled from
  the workbook's own record within a minute of its job ending, and at the next start. Receipts
  written this way come from `reconciler` with `recovered: true`. If one stays unknown for long,
  check the server log for `cannot settle`.
- **Revert of a written-back change** takes it back in Postgres first, only where each row still
  holds what the change wrote. If later work changed some of its rows (here or in Postgres), the
  review page lists the conflicts per cell and offers to revert only the untouched rows; the
  others stay as they are for a person, and the change shows as partly reverted. The rows a write-back left at the source, and its record (transaction id, evidence),
  are kept inside the workbook (`_rf_writebacks`), written in the same transaction as the
  change, so backups and moves to another realm carry them. Changes applied by an earlier
  version kept them in the workbook's directory (`writebacks/<changeset>.json`), which is still
  read.

To try it locally:

```sh
docker run --rm -d --name pg -e POSTGRES_PASSWORD=secret -p 127.0.0.1:5432:5432 postgres:16
alephgrid   # with accounts on, add --allow-private-lake-endpoints: 127.0.0.1 is a loopback address
```

Then add a Postgres connection with host `127.0.0.1`, user `postgres`, password `secret`,
`sslmode` `disable` (the container has no certificate), and the same user as the write user.

## Linked Snowflake, BigQuery, Salesforce and spreadsheet tables

The same linking, refresh and write-back work for Snowflake, BigQuery, Salesforce, Google
Sheets and Excel online. Each needs its own credentials and, for exactly-once writes, a marker
table, object or sheet; [CHANGE_TARGETS.md](CHANGE_TARGETS.md) lists them with what each
target promises. For Google and Microsoft accounts, register one OAuth client per provider with
the redirect address `<public URL>/api/lake/oauth/callback` and start the server with:

| Flag (environment variable) | What it is |
|---|---|
| `--google-oauth-client-id` (`ALEPHGRID_GOOGLE_OAUTH_CLIENT_ID`), `--google-oauth-client-secret` (`ALEPHGRID_GOOGLE_OAUTH_CLIENT_SECRET`) | The Google web client that Google Sheets connections consent through |
| `--microsoft-oauth-client-id` (`ALEPHGRID_MICROSOFT_OAUTH_CLIENT_ID`), `--microsoft-oauth-client-secret` (`ALEPHGRID_MICROSOFT_OAUTH_CLIENT_SECRET`) | The Entra app that Excel online connections consent through |
| `--microsoft-oauth-tenant` (`ALEPHGRID_MICROSOFT_OAUTH_TENANT`) | `organizations` (default), a tenant id or a domain |

Connecting an account needs `--public-url`. Reading as each person (`on_behalf_of`, Snowflake
and BigQuery) needs it too: it is the issuer the source trusts.

## Limits

- Each workbook runs in one process on one machine. A [cluster](#cluster-mode) shares the control
  database; it does not spread one workbook over servers.
- Memory and threads follow `--memory-limit` and `--threads`. Beyond memory, DuckDB spills to
  temporary files on disk.
- `--temp-budget` (64 GiB by default) bounds those files. Half of it is for uploads; the open
  workbooks share the other half. Sorting a very large Table can need more, and so can an export that
  has to sort: one of 1 billion rows ran out of the default 32 GiB. The message then says so. Start
  the server with a larger `--temp-budget`, if the disk has the room, or export fewer rows.
- An export without a sort or filter of its own does not sort a Table that lies in its order in the
  file. Then it needs no temporary room for a sort. It can still use some when memory is short. Each
  export checks this by itself. These still sort:
  - a Table with rows inserted between others, with a delete between others that was undone, or with
    a changed list in a row: the database stores such rows at the end;
  - a Table with a lookup, or with a formula that reads other rows. Formulas that read only their own
    row do not cause a sort;
  - a Table with a column named `rowid`;
  - a Table of fewer than 122,880 rows, where the sort costs next to nothing.
- Memory limits how many workbooks are open at once, not threads. See
  [How many workbooks can be open](#how-many-workbooks-can-be-open).
- Sheet grids hold up to Excel's size (1,048,576 × 16,384). Tables are bounded by disk.

### How many workbooks can be open

At most `--memory-budget` divided by `--min-workbook-memory`: 12 on a machine with 4 GiB and the
default settings, 25 with 8 GiB. The number of processor cores does not matter. Workbooks with a
fixed profile take their memory out of the budget first.

When the server is full and somebody opens another workbook:

1. A workbook that nobody has open is closed.
2. If there is none, one that is open but was not used for `--make-room-after` (30 seconds) is
   closed. Its pages say that it is paused. It opens again when somebody uses it.
3. If all were used in that time, the new one waits in line for up to `--start-queue-timeout`.
   Then it is refused.

Closing loses nothing: every change that has arrived is saved first. For one that comes too late, its
page opens the workbook again by itself. On a team server it tries for 90 seconds: the 30 seconds of
rest and the 60 seconds in line together. If there is no room in that time, the page says "Not saved" and
names what was lost.
Think of this before you raise one of the two settings. Dedicated profiles are never closed this way.

For small workbooks, `--min-workbook-memory 128MiB` lets twice as many be open. Each then has less
memory for large sorts and queries, which use the disk instead and take longer.

What keeps one space from taking the server from the others:

- A space can close another space's open workbook only while that space has at least as many open
  as itself.
- Each workbook runs at most one change and two reads at once.
- `--space-open-workbooks`, `--space-compute-memory` and `--space-jobs` set firm limits for a
  space. They have no default. Set them when spaces do not trust each other.

Processor time is not reserved. A workbook that shares the threads has at least one, so with more
open workbooks than cores, many busy ones slow each other down. Give a workbook that must stay fast
a fixed profile, and watch `alephgrid_jobs_running`.

## Benchmarks

`tools/bench/bench.mjs` (Node 22+, no dependencies) measures a server binary with seeded data
and concurrent clients over the public protocol, so results can be reproduced and compared.
It never uses an existing data directory: it starts the binary on a new data directory inside
a scratch directory (`--scratch`, which must be new or empty; by default a fresh temporary
directory, deleted afterwards unless `--keep`). The server creates no data by itself; the tool
writes the CSV files and imports them through `POST /api/workbooks/{id}/import`.

```bash
cargo build --release -p alephgrid-server
node tools/bench/bench.mjs --bin target/release/alephgrid --label "what machine, why"    # smoke
node tools/bench/bench.mjs --bin target/release/alephgrid --scale full --label "..."     # full
node tools/bench/bench.mjs --help                                                         # every option
```

| | Smoke (default) | Full (`--scale full`) |
|---|---|---|
| narrow table (id, category, amount, qty, day, flag) | 50,000 rows | 10,000,000 rows |
| wide table (id + 99 numeric columns; `--wide-columns`) | 5,000 rows | 1,000,000 rows |
| text-heavy table (id, title, ~0.5 KB body, tag, city) | 20,000 rows | 2,000,000 rows |
| seconds measured per table and client count | 5 (after 1 s warm-up) | 60 |
| server memory budget (`--memory-budget`) | 512 MiB | 512 MiB unless set |

Each size can be set on its own (`--rows-narrow`, `--rows-wide`, `--rows-text`); `--seed`
fixes the data and the workload. For each table it runs 1, 5 and 20 clients (`--clients`),
each with its own connection and view, looping over a mixed workload: 50% fetches of 100 rows
at random positions (30 columns at a time on the wide table), 10% each sort, filter (and back),
column statistics over up to 10,000 rows, one-cell edit and an aggregate SQL query. It samples
the server's resident memory (RSS) every 250 ms.

Results (`--out`, default `bench-results/<time>`):

* `raw.csv`: every request: table, clients, client, operation, start, latency, error code;
* `rss.csv`: the RSS samples by phase;
* `summary.json` and `summary.csv`: per table, client count and operation: count, errors,
  operations per second, p50/p95/p99/max latency, and peak RSS; plus the settings, the
  server version, the commit and the machine.

A smoke run checks that the tool and the server work; its numbers are not capacity figures.
Published capacity limits (9.05, 9.15) need full runs of a release build on a dedicated
machine, recorded here with their `summary.json`. None are published yet.

`tools/agent-bench` measures something else: what an AI agent gains from the MCP tools, against the
same agent with the data file. See its [README](../tools/agent-bench/README.md).
