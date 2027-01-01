# Command line

Everything the `alephgrid` program accepts. `alephgrid --help` prints the server's flags, and
`alephgrid --version` prints the version.

```sh
alephgrid                          # start the server and open the browser
alephgrid sales.csv budget.xlsx    # the same, with these files in a new workbook
alephgrid mcp --serve ./my-data    # an agent's connection to a folder of workbooks
```

**How to read the tables.** Most server flags can also be set in the environment. The name is
`ALEPHGRID_` and the flag in capitals, with `_` for `-`: `--data-dir` is `ALEPHGRID_DATA_DIR`. The
table says so where the name is another one, or where there is none. A flag wins over the
environment. Put secrets in the environment, not in flags: other programs on the computer can
see flags.

- **Sizes** are written as `512MiB`, `8GB` or `100GiB`. The units are B, KB, MB, GB and TB, and KiB,
  MiB, GiB and TiB.
- **Intervals** are written as `30m`, `6h` or `1d`.

| Command | What it does |
|---|---|
| [`alephgrid`](#start-the-server) | Starts the server |
| [`open`](#open) | Opens the browser on a running server |
| [`mcp`](#mcp) | Connects an agent over standard input and output |
| [`wrap`](#wrap) | Records the tool calls between an agent and another MCP server |
| [`list`, `schema`, `query`, `result`, `tools`, `call`](#read-and-propose-from-scripts) | An agent connection's tools, from scripts |
| [`health`](#health) | Says whether a server is up |
| [`diagnose`](#diagnose) | Prints a report for a bug report |
| [`backup`](#backup) | Checks a backup |
| [`keys`](#keys) | Replaces keys |
| [`receipts`](#receipts) | Checks and exports receipts |
| [`evidence`](#evidence) | Checks an evidence pack |
| [`assurance`](#assurance) | Makes and checks an assurance report |
| [`witness`](#witness) | Runs a witness of another server's receipt log |
| [`extensions`](#extensions) | Downloads the database extensions |
| [`python-runtime`](#python-runtime) | Makes the Python runtime for Python functions |

## Start the server

`alephgrid [FLAGS] [FILES...]`

Files can be CSV, TSV, Parquet, JSON, JSONL or XLSX. They are imported into one new workbook.

### Basics

| Flag | Default | Meaning |
|---|---|---|
| `--data-dir DIR` | `./alephgrid-data` | Where workbooks are stored. If you start Alephgrid in the folder of a package manager, the default is [another folder](OPERATIONS.md#where-workbooks-are-kept) |
| `--host ADDRESS` | `127.0.0.1` | Network interface to listen on. `0.0.0.0` serves your team; use it with `--auth accounts` |
| `--port PORT` | `7878` | Port to listen on |
| `--auth local\|accounts` | `local` | `local` has no sign-in and is for your own computer. `accounts` asks people to sign in, and roles apply |
| `--public-url URL` | none | The address people use. Needed for single sign-on, and for any sign-in behind an HTTPS proxy. Requests for other host names and from other sites are refused; the log names the address that came and those accepted |
| `--no-browser` | off | Do not open a browser at start. Run `alephgrid open` later |
| `--demo-rows N` | none | Make a sample workbook with this many made-up flights. Flag only |
| `--features LIST` | none | More groups of screens to show, with commas between: `review`, `governance`, `warehouses`, `teams` or `all`. This only shows and hides; rights are checked either way |
| `--disable-sql` | off | Refuse everything that runs SQL a person wrote: the SQL console, saved queries, tables from queries, SQL columns and SQL functions. Formulas, analysis and Python functions still work |
| `--web-dir DIR` | built in | Serve the web client from this folder |
| `--log-format text\|json` | `text` | `json` writes one object per line, for log collectors. `RUST_LOG` sets the levels. On your own computer the text shows warnings and few other lines ([more](OPERATIONS.md#logs)) |
| `--metrics-token TOKEN` | none | At least 16 characters. Lets a scraper read `GET /metrics`. Without it, only instance administrators can |

### Sign-in

| Flag | Default | Meaning |
|---|---|---|
| `--session-hours N` | `12` | Hours a sign-in lasts, from 1 to 720 |
| `--session-idle-minutes N` | `120` | Minutes a sign-in may go unused before it ends |
| `--step-up-minutes N` | `60` | Deciding on an agent's change needs a sign-in at most this old. `0` turns the check off |
| `--oidc-issuer URL` | none | Single sign-on: the OpenID Connect issuer. Needs `--oidc-client-id`, `--public-url` and `--auth accounts` |
| `--oidc-client-id ID` | none | The client's ID at the issuer |
| `--oidc-client-secret SECRET` | none | The client's secret. Leave it out for a public client |
| `--oidc-scopes SCOPES` | `openid email profile` | What to ask the issuer for |
| `--oidc-groups-claim NAME` | `groups` | The claim that lists a person's groups |
| `--oidc-label TEXT` | `Sign in with SSO` | Text of the sign-in button |
| `--oidc-join invite\|any` | `invite` | Who may join: people with an invitation, or everyone the issuer signs in |
| `--allow-static-agent-tokens-remote` | off | Accept agent connection tokens (`agc_…`) from other computers. Without it they work on this computer only |
| `--legacy-writing-tokens` | off | Let service tokens that were made as `editor` keep changing data, for one release. Without it every service token only reads |
| `--unsafe-no-auth` | off | Serve a network without sign-in. **Everyone who reaches the port can read, change and delete every workbook** |
| `--unsafe-trust-loopback` | off | With `--auth local`, let every program on this computer change data. Without it, only the browser that the server opened can |
| `--reset-password EMAIL` | none | Set a new password for this person, end their sessions and exit. The server must be stopped. The password comes from `ALEPHGRID_NEW_PASSWORD`, or from the first line of standard input. Flag only |

Set `ALEPHGRID_BOOTSTRAP_EMAIL` and `ALEPHGRID_BOOTSTRAP_PASSWORD` to make the first administrator at
the first start. Without them the server prints a setup code that works once.

### Memory, disk and time

| Flag | Default | Meaning |
|---|---|---|
| `--memory-budget SIZE` | 80% of memory | Database memory that all open workbooks share. It does not bound the whole process. `--memory-limit` is another name for it |
| `--threads N` | all cores | Database threads that all open workbooks share. Each gets one at the least, so it does not limit how many are open |
| `--time-zone NAME` | the computer's own with `--auth local` on this computer, else `UTC` | The time zone of `TODAY()` and `NOW()` in every workbook, such as `Asia/Kolkata` |
| `--temp-budget SIZE` | `64GiB` | Disk for temporary files and for uploads, half each |
| `--disk-reserve SIZE` | `32MiB` | Disk kept back, so that the server can still record its state when the disk is full. `0` turns it off |
| `--min-workbook-memory SIZE` | `256MiB` | The least memory an open workbook gets. When there is less left, workbooks that nobody uses are closed, or new ones wait and are then refused |
| `--idle-timeout SECONDS` | `600` | Close a workbook's compute after this long without work. Its data stays |
| `--profile ID=MEMORY:THREADS[:dedicated]` | none | Another compute profile, such as `large=4GiB:4`. Can be repeated. Flag only |
| `--start-queue-timeout SECONDS` | `60` | How long a workbook waits in line when the server is full |
| `--make-room-after SECONDS` | `30` | When the server is full, a workbook that is open but was not used for this long is closed to make room for another. It opens again when it is used |
| `--view-ttl SECONDS` | `900` | Drop what was prepared for a sorted or filtered view after this long without use |
| `--max-workbook-size SIZE` | no limit | Past this size, a workbook takes no more data. Deleting still works |
| `--max-upload SIZE` | `100GiB` | Largest file upload |
| `--max-message SIZE` | `16MiB` | Largest message from a browser, such as a paste |
| `--sheet-copy-rows N` | `100000` | Most rows copied from a table or a query into cells |
| `--request-timeout SECONDS` | `30` | Longest time for a read or an edit |
| `--job-timeout SECONDS` | `3600` | Longest time for an import, query, sort, copy or export |
| `--shutdown-grace SECONDS` | `30` | How long running work may take to finish when the server stops |

[COMPUTE.md](COMPUTE.md) explains how workbooks share these.

### Limits for each space

There are no limits by default. Administrators can set others for one space ([TEAMS.md](TEAMS.md)).

| Flag | Meaning |
|---|---|
| `--space-storage SIZE` | Storage, with the trash |
| `--space-workbooks N` | Workbooks |
| `--space-jobs N` | Imports, queries, exports and copies that run at once |
| `--space-open-workbooks N` | Workbooks open at once |
| `--space-compute-memory SIZE` | Memory promised to the open workbooks, added up |

### Python functions

| Flag | Default | Meaning |
|---|---|---|
| `--python-runtime DIR` | none | A runtime made with [`python-runtime create`](#python-runtime). Without one, Python functions do not run |
| `--python-isolation auto\|none` | `auto` | `auto` uses the computer's sandbox and refuses Python without one. `none` has no sandbox and works only with `--auth local` |
| `--python-timeout SECONDS` | `30` | Longest time for one worker |
| `--python-memory SIZE` | `512MiB` | Most memory for one worker |
| `--python-output SIZE` | `16MiB` | Most results from one worker |
| `--python-workers N` | `2` | Workers that run at once |

### Data sources

| Flag | Default | Meaning |
|---|---|---|
| `--allow-private-lake-endpoints` | off | Let connections name hosts on a private network or on this computer |
| `--allow-lake-server-identity` | off | With accounts on: let administrators of the server add connections that use the server's own AWS identity (`credential_chain`, S3 Tables, Glue) or files on its disk (Lance). In the environment: `ALEPHGRID_ALLOW_LAKE_SERVER_IDENTITY` |
| `--adbc-driver NAME=PROTOCOL:PATH` | none | A database driver the server may load. The protocol is `postgresql` or `flight_sql`. Can be repeated. In the environment: `ALEPHGRID_ADBC_DRIVERS`, with commas between. See [ADBC_AND_ARROW.md](ADBC_AND_ARROW.md) |
| `--google-oauth-client-id ID` | none | The server's Google client, for connecting Google accounts |
| `--google-oauth-client-secret SECRET` | none | Its secret |
| `--microsoft-oauth-client-id ID` | none | The server's Microsoft Entra app, for connecting Microsoft accounts |
| `--microsoft-oauth-client-secret SECRET` | none | Its secret |
| `--microsoft-oauth-tenant TENANT` | `organizations` | The tenant people sign in to |

For Google and Microsoft the redirect address is `<public URL>/api/lake/oauth/callback`.
Connections that take AWS credentials from the environment read the usual names, such as
`AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, `AWS_SESSION_TOKEN`, `AWS_PROFILE` and `AWS_REGION`.

### Agents

| Flag | Default | Meaning |
|---|---|---|
| `--agent-read-rows-per-day N` | `1000000` | Rows an agent connection may read in a day (UTC). `0` is no limit. The owner of a space can set another number for one connection |
| `--agent-read-bytes-per-day N` | `1000000000` | The same, in bytes |
| `--no-assistant` | off | Turn the built-in assistant off. No key can be entered and no request goes to a model provider. Agents that connect over MCP are not affected. Also `ALEPHGRID_NO_ASSISTANT=true` |

### Notices and integrations

| Flag | Default | Meaning |
|---|---|---|
| `--notify-webhook URL` | none | Post an event here when an agent proposes a change or a person decides. It holds IDs, counts and a link, never rows. `https`, or this computer |
| `--smtp-host HOST` | none | A mail server for approval notices. Needs `--smtp-from` |
| `--smtp-port PORT` | `587` | Its port |
| `--smtp-tls starttls\|tls\|none` | `starttls` | How the connection is protected. `none` is for a mail server on this computer |
| `--smtp-user NAME` | none | Its user |
| `--smtp-password PASSWORD` | none | Its password |
| `--smtp-from ADDRESS` | none | The sender of the notices |
| `--allow-private-integration-endpoints` | off | Let integrations name hosts on a private network, and use plain `http` |
| `--hook-client-cert-header NAME` | none | The header in which a proxy passes a checked client certificate. Set it only when every request comes through that proxy |
| `--otlp-endpoint URL` | none | Send OpenTelemetry spans of agents' reads, proposals and decisions here |
| `--otlp-header NAME=VALUE` | none | A header for that collector. Can be repeated. In the environment: `ALEPHGRID_OTLP_HEADERS`, with commas between |
| `--otlp-service-name NAME` | `alephgrid` | The service name of the spans |

### Backups

| Flag | Default | Meaning |
|---|---|---|
| `--backup-to DIR` | none | Back up every workbook into this new folder, then exit. The server must be stopped. Flag only |
| `--restore-from DIR` | none | Restore this backup into an empty `--data-dir`, then exit. Flag only |
| `--include-keys` | off | Keep the server's keys in the backup too, encrypted with a passphrase. Flag only |
| `--keys-passphrase-file FILE` | none | A file whose first line is that passphrase. Or set `ALEPHGRID_BACKUP_PASSPHRASE`. Flag only |
| `--backup-every INTERVAL` | only when asked | Make a backup this often while the server runs. At least one minute |
| `--backup-dir DIR` | `.backups` in the data folder | Where those backups go. Put it on another disk |
| `--backup-keep N` | `5` | Backups kept. Older ones are removed |
| `--backup-s3-endpoint URL` | none | Copy every such backup to this S3-compatible store. Needs the bucket |
| `--backup-s3-bucket NAME` | none | The bucket |
| `--backup-s3-prefix TEXT` | empty | Text before each object's name |
| `--backup-s3-region REGION` | `us-east-1` | The bucket's region |
| `--backup-s3-virtual-hosted` | off | Write addresses as `bucket.host/key` |

The store's keys are read from `ALEPHGRID_BACKUP_S3_ACCESS_KEY_ID` and
`ALEPHGRID_BACKUP_S3_SECRET_ACCESS_KEY`.

### Master key

Stored secrets are hashed under one key. Give it in one way only. Keep a copy apart from the data.

| Flag | Meaning |
|---|---|
| `--master-key-file FILE` | A file with the key. Default: `.control/keys/master.key` in the data folder, made at the first start |
| `--master-key-keychain SERVICE[/ACCOUNT]` | Keep it in the keychain of the computer |
| `--master-key-command COMMAND` | Run this at start. Its first line is the key, as 64 hex characters |
| `--master-key-kms KEY` | Wrap it with this AWS KMS key. Only the wrapped key is stored |
| `--master-key-kms-region REGION` | The region of that key. Default: from its ARN, else `AWS_REGION` |

`ALEPHGRID_MASTER_KEY` holds the key itself, as 64 hex characters.

### Receipts

[GUARANTEES.md](GUARANTEES.md) says what these protect against.

| Flag | Default | Meaning |
|---|---|---|
| `--verify-every INTERVAL` | `1h` | Check the receipts, their log and the signatures this often. `off` stops it |
| `--checkpoint-seconds N` | `60` | Make a checkpoint of the log this often while receipts arrive. `0`: only at sign-off |
| `--seal-minutes N` | `60` | Seal a checkpoint this often, with post-quantum signatures too |
| `--log-origin NAME` | from `--public-url` | The log's name in its checkpoints. Kept after the first start |
| `--witness "KEY URL"` | none | A witness that checks and signs checkpoints. Can be repeated. In the environment: `ALEPHGRID_WITNESSES`, with `;` between |
| `--witness-quorum N` | `1` with a witness, else `0` | Witness signatures a checkpoint needs before it is published |
| `--anchor-url URL` | none | Post the signed head of the receipts here |
| `--anchor-minutes N` | `10` | How often |
| `--tsa-url URL` | none | Have each sealed checkpoint time-stamped here (RFC 3161). Only its hash is sent |
| `--ots-calendar URL` | none | Send each sealed checkpoint's hash to this OpenTimestamps calendar. Can be repeated. In the environment: `ALEPHGRID_OTS_CALENDARS`, with `;` between |

### Cluster

| Flag | Meaning |
|---|---|
| `--cluster-node URL` | This node's address, as the other nodes reach it. Needs `--cluster-peers` |
| `--cluster-peers URLS` | The other nodes, with commas between |
| `--cluster-trust FILE` | The other nodes' public keys |
| `--control-db URL` | A Postgres database the nodes share for people, spaces, receipts and placement. Default: a file on this node |

## open

`alephgrid open [PATH] [FLAGS]` opens the browser on a server that runs on this computer. The
browser can then change data.

| Flag | Default | Meaning |
|---|---|---|
| `--data-dir DIR` | as for the server | The data folder of the running server |
| `--print` | off | Print the path of the page to open instead of opening it |

## mcp

`alephgrid mcp [FLAGS]` speaks the Model Context Protocol on standard input and output, for agents
that start their servers as programs. See [MCP.md](MCP.md).

| Flag | Default | Meaning |
|---|---|---|
| `--url URL` | `ALEPHGRID_URL`, else `http://127.0.0.1:7878` | The server to connect to |
| `--token TOKEN` | `ALEPHGRID_AGENT_TOKEN` | The agent connection's token. Needed without `--serve` |
| `--serve DIR` | none | Run a server on this folder inside the program instead. The folder keeps one connection for this, so a later session sees changes that still wait; its token ends with the session. The app must not be open on the folder |
| `--open` | off | With `--serve`, open the browser too |

## wrap

`alephgrid wrap [FLAGS] -- COMMAND [ARGUMENTS]` runs another MCP server and passes its messages on. It
asks Alephgrid about each tool call and records it.

| Flag | Default | Meaning |
|---|---|---|
| `--server URL` | `ALEPHGRID_URL` | The Alephgrid server |
| `--token TOKEN` | `ALEPHGRID_WRAP_TOKEN` | The token of the integration. Needed |
| `--dry-run` | off | Ask and record, but do not stop calls |
| `--timeout SECONDS` | `120` | How long to wait for a decision |

## Read and propose from scripts

These use an agent connection, so they have an agent's rights.

| Command | What it does |
|---|---|
| `alephgrid list` | Lists the workbooks |
| `alephgrid schema WORKBOOK` | Describes a workbook's sheets and tables |
| `alephgrid query WORKBOOK SQL [--wait SECONDS]` | Runs a read-only query. Waits 30 seconds, then prints a handle |
| `alephgrid result HANDLE [--offset N] [--limit N]` | Reads a result by its handle: 100 rows from the first one, unless you say otherwise |
| `alephgrid tools` | Lists the tools of the connection |
| `alephgrid call TOOL [JSON]` | Calls one tool with these arguments |

| Flag, for all of them | Default | Meaning |
|---|---|---|
| `--url URL` | `ALEPHGRID_URL`, else `http://127.0.0.1:7878` | The server |
| `--token TOKEN` | `ALEPHGRID_AGENT_TOKEN` | The connection's token |
| `--client-id ID` | `ALEPHGRID_CLIENT_ID` | Sign in as a registered client, instead of with a token |
| `--key-file FILE` | `ALEPHGRID_KEY_FILE` | That client's private key |
| `--json` | off | Print JSON |

## health

| Flag | Default | Meaning |
|---|---|---|
| `--url URL` | this computer, on `ALEPHGRID_PORT` or `7878` | The server to ask |
| `--live` | off | Ask only whether it runs, not whether it is ready |

## diagnose

`alephgrid diagnose` takes the server's flags, so that it looks at the same setup.

| Flag | Default | Meaning |
|---|---|---|
| `--out FILE` | standard output | Write the report here |

## backup

`alephgrid backup verify PATH` checks that a backup is whole.

| Flag | Default | Meaning |
|---|---|---|
| `--deep` | off | Also open every workbook in it |
| `--evidence-key FILE` | none | Check its signature with this key |
| `--json` | off | Print JSON |

## keys

Stop the server first. [OPERATIONS.md](OPERATIONS.md) has the steps.

| Command | What it does |
|---|---|
| `alephgrid keys rotate-master` | Replaces the master key |
| `alephgrid keys rotate-signing ROLE` | Replaces one signing key: `receipts`, `checkpoints`, `evidence` or `root` |
| `alephgrid keys compromise` | Use it when somebody else may have seen the keys. Replaces the master key and the server's identity key |

| Flag | Default | Meaning |
|---|---|---|
| `--data-dir DIR` | as for the server | The data folder |
| `--master-key-file`, `--master-key-keychain`, `--master-key-kms`, `--master-key-kms-region` | as for the server | Where the master key is |
| `--yes` | off | Do not ask first |

## receipts

| Command | What it does |
|---|---|
| `alephgrid receipts verify FILE` | Checks an exported chain of receipts |
| `alephgrid receipts verify-proof BUNDLE.json` | Checks the proof of one receipt |
| `alephgrid receipts export` | Writes the receipts of a stopped server |

| Flag | For | Meaning |
|---|---|---|
| `--public-key KEY` | `verify`, `verify-proof` | The server's receipt key, as hex or a file. `verify` needs it |
| `--pq-public-key HEX` | `verify` | Its post-quantum key |
| `--checkpoint FILE` | `verify` | Also check against this checkpoint. Needs `--log-key` |
| `--log-key KEY` | `verify`, `verify-proof` | The log's key, as text or a file |
| `--witness-key KEY` | `verify-proof` | A witness's key. Can be repeated |
| `--json` | `verify-proof` | Print JSON |
| `--data-dir DIR` | `export` | The data folder. Default: as for the server |
| `--format jsonl\|openlineage` | `export` | Default `jsonl` |
| `--out FILE` | `export` | Default: standard output |

## evidence

`alephgrid evidence verify PACK` checks an evidence pack without a server.

| Flag | Default | Meaning |
|---|---|---|
| `--keys FILE` | none | The server's keys, from its published key document |
| `--public-key KEY` | none | The receipt key or the evidence key, as hex or a file. It must have signed the pack. Packs made by 0.5.1 or earlier are signed by the evidence key only |
| `--only PATH` | everything | Check one file of the pack |
| `--json` | off | Print JSON |

## assurance

`alephgrid assurance report` makes a signed report on a space for a period.
`alephgrid assurance verify FILE` checks one.

| Flag | For | Meaning |
|---|---|---|
| `--space ID` | `report` | The space. Needed |
| `--from DAY`, `--to DAY` | `report` | The first and last day, as `YYYY-MM-DD` in UTC. Needed |
| `--out FILE` | `report` | Where to write it. Needed |
| `--url URL` | `report` | A running server. Default: `ALEPHGRID_URL`, else `http://127.0.0.1:7878` |
| `--data-dir DIR` | `report` | A stopped server's data folder instead. Add the flags that server runs with |
| `--origin URL` | `report` | The public address for the links in the report |
| `--key KEY` | `verify` | The server's evidence key. Default: the key inside the file |
| `--json` | `verify` | Print JSON |

With a running server you must be an owner or auditor of the space. Put the value of your session
cookie in `ALEPHGRID_SESSION`. On a server without sign-in, use `ALEPHGRID_LOCAL_SECRET`, or nothing on the
same computer.

## witness

A witness checks that another server's receipt log only grows, and signs what it saw.

| Command | What it does |
|---|---|
| `alephgrid witness init --dir DIR --name NAME` | Makes a witness and prints its key |
| `alephgrid witness watch --dir DIR --log KEY` | Adds a log to watch |
| `alephgrid witness serve --dir DIR [--listen ADDRESS]` | Answers requests, on `127.0.0.1:7880` by default |
| `alephgrid witness poll --dir DIR --server URL [--every SECONDS]` | Fetches a server's checkpoints itself: once, or this often, at least every 10 seconds |
| `alephgrid witness show --dir DIR` | Shows what it has seen |

## extensions

`alephgrid extensions install` downloads the database extensions that connected sources need.

| Flag | Default | Meaning |
|---|---|---|
| `--dir DIR` | `extensions` in the server's default data folder | Where to put them. If you name a data folder for the server, name the folder `extensions` in it here |

## python-runtime

`alephgrid python-runtime create --python PATH DIR` makes the folder that `--python-runtime` takes.
See [PYTHON_FUNCTIONS.md](PYTHON_FUNCTIONS.md).

| Flag | Default | Meaning |
|---|---|---|
| `--python PATH` | none | The Python program to build on, 3.9 or later. Needed |
| `--wheels DIR` | none | A folder of packages (wheels) to install from. Nothing is downloaded |
| `--requirements FILE` | none | The packages to install, each with its hash |
