# Running a hosted instance

How to run Alephgrid for people who will not run a server themselves: a finance or operations
team inside your company, or a customer you host it for. Everything here is free to run
yourself, single sign-on and the audit log included. (The project plans to earn its keep from a
hosted version it runs and an enterprise support and compliance plan, not from features held
back.)

Read [OPERATIONS.md](OPERATIONS.md) for the day-to-day running of any server, and
[GUARANTEES.md](GUARANTEES.md) for what the people you host can rely on.

## The reference deployment

```
people and agents ──https──▶ reverse proxy (TLS) ──http──▶ alephgrid :7878
                                                            ├── /data     volume (workbooks, control database, receipt keys)
                                                            ├── /keys     the master key, apart from the data
                                                            └── /backups  scheduled backups ──copied off the host──▶ elsewhere
```

One Linux host with Docker, a local SSD and a domain name. The files are in
[deploy/hosted/](../deploy/hosted/):

| File | What |
|---|---|
| [compose.yaml](../deploy/hosted/compose.yaml) | Alephgrid and Caddy on an internal network; only Caddy is published |
| [Caddyfile](../deploy/hosted/Caddyfile) | TLS with automatic certificates, HSTS, the proxy |
| [.env.example](../deploy/hosted/.env.example) | Every setting this setup uses, secrets left blank |
| [nginx.conf](../deploy/hosted/nginx.conf) | The same proxy for a host that already runs nginx |

Without Docker, `tools/install.sh` installs a release as a hardened systemd service on
127.0.0.1 ([OPERATIONS.md](OPERATIONS.md#install)); put nginx or Caddy in front of it.
[deploy/fly/fly.toml](../deploy/fly/fly.toml) is a one-machine setup for Fly.io (see below).

### 1. Prepare the host

- **Disk.** A local disk, not a network file system: the workbook locks that keep one writer
  per workbook are not reliable there ([DURABILITY.md](DURABILITY.md#ownership)). Prefer a
  disk that honours flushes; host crashes and power loss have not been tested.
- **Memory.** DuckDB uses 80% of the container's memory limit and spills to disk beyond it.
  Start with 8 GB and watch `alephgrid_memory_reserved_bytes`.
- **DNS.** Point the domain at the host and open ports 80 and 443.

### 2. Keys

The master key hashes every stored secret (sessions, tokens, agent connections, invitations)
and seals stored database credentials. Backups never contain it. Keep it outside the data
volume and keep a second copy somewhere other than the host and the backups:

```bash
cd deploy/hosted
mkdir -p keys backups
head -c 32 /dev/urandom > keys/master.key      # exactly 32 bytes
sudo chown -R 10001:10001 keys backups && sudo chmod 700 keys && sudo chmod 600 keys/master.key
```

The receipt keys (`receipts.key`, `receipts.mldsa.key`) are made at first start in
`/data/.control/keys/`. Old receipts verify only with their public key, so keep a copy of the
public key (`/.well-known/alephgrid/receipts.pub`) and of the receipt keys. One way: an offline
backup with keys, encrypted under a passphrase ([OPERATIONS.md](OPERATIONS.md#keys)):

```bash
docker compose stop alephgrid
docker compose run --rm -e ALEPHGRID_BACKUP_PASSPHRASE='…' alephgrid \
  --backup-to /backups/with-keys-$(date +%Y%m%d) --include-keys
docker compose start alephgrid
```

Other places for the master key: `--master-key-kms` (AWS KMS), `--master-key-command` (a
secrets manager), `--master-key-keychain`. See [OPERATIONS.md](OPERATIONS.md#keys).

### 3. Settings and first start

```bash
cp .env.example .env        # set ALEPHGRID_DOMAIN and ALEPHGRID_VERSION, then the rest
docker compose up -d
docker compose logs alephgrid | grep -i "setup code"
```

Open `https://<domain>/setup` and enter the code to make the instance admin, or set
`ALEPHGRID_BOOTSTRAP_EMAIL` and `ALEPHGRID_BOOTSTRAP_PASSWORD` before the first start.

What the fixed settings in `compose.yaml` do:

- **`--auth accounts`.** People sign in with a password or single sign-on; spaces grant roles.
  Without it the server refuses to listen beyond loopback.
- **`--public-url https://<domain>`.** The address people use. Requests for any other host name
  are refused (421), which stops DNS rebinding. With https, the session cookie is
  `__Host-alephgrid_session` and `Secure`. Single sign-on redirects and the OAuth issuer for
  remote agents are built from it. It must be a scheme and a host, with no path.
- **TLS at the proxy.** Alephgrid speaks plain HTTP on 7878 inside the network. The proxy must
  keep the `Host` header, pass WebSockets, not limit upload size (the server has
  `--max-upload`), and add `X-Forwarded-For`. That last header matters: Alephgrid accepts static
  agent tokens (`agc_…`) only from its own machine with no forwarding header, so a proxy on the
  same host that drops it would make remote requests look local. Caddy adds it by default; the
  nginx example sets it.
- **Identity headers are refused.** Alephgrid never trusts a user name asserted by a proxy
  (`X-Forwarded-User`, `Remote-User` and the like); a request that carries one gets 400. Use
  single sign-on instead.

### 4. Single sign-on

Register `https://<domain>/api/auth/oidc/callback` as the redirect URI with your identity
provider, then either set `ALEPHGRID_OIDC_ISSUER`, `ALEPHGRID_OIDC_CLIENT_ID` and
`ALEPHGRID_OIDC_CLIENT_SECRET` in `.env`, or let the instance admin set it up in
Administration → Single sign-on. `ALEPHGRID_OIDC_JOIN=invite` (the default) admits people with an
invitation; `any` lets anyone the provider signs in join the default organization, with no
space roles until granted. SCIM provisioning is at `https://<domain>/scim/v2`. Details:
[TEAMS.md](TEAMS.md#single-sign-on).

### 5. Agents

- Remote MCP clients connect to `https://<domain>/mcp` and sign in through the server's own
  OAuth flow; the person consents for a space. Static `agc_` tokens do not work from outside
  unless you start the server with `--allow-static-agent-tokens-remote`; leave it off.
- Jobs and workers use a headless agent: a key pair, a short assertion per one-hour token,
  optionally bound to the key with DPoP ([MCP.md](MCP.md#headless-agents-ci-jobs-workers)).
- Every change of an agent waits for a person until an owner allows direct changes in a workbook
  ([MCP.md](MCP.md)). Deciding needs a person who signed in within `--step-up-minutes` (60).
- The built-in assistant is off in each workbook until an owner turns it on. `--no-assistant` turns it
  off for the whole server ([SECURITY.md](SECURITY.md#the-built-in-assistant)).

### 6. Backups

- Scheduled online backups go to `./backups` on the host (`ALEPHGRID_BACKUP_EVERY`, newest
  `ALEPHGRID_BACKUP_KEEP` kept). Every attempt shows in Administration → Backups, `/readyz`
  and the metrics.
- **Copy them off the host** with your own tool (rsync, restic, a bucket sync) on a schedule,
  then check the copies: `alephgrid backup verify /path/to/copies`. A backup on the same disk
  does not survive the disk. A built-in off-host copy is not available yet.
- Restore is per data directory: every organization on the instance comes back together. To
  bring back one workbook, restore into a new directory and copy it across
  ([OPERATIONS.md](OPERATIONS.md#restore)).
- Postgres write-back keeps the rows it needs for a revert in each workbook's
  `writebacks/` folder, which backups do not include yet: after a restore, such a change
  cannot be reverted.

### 7. Upgrades and monitoring

- Pin `ALEPHGRID_VERSION`. To upgrade: back up and copy the backup off the host, change the
  version, `docker compose up -d`. Workbooks migrate when they first open and cannot go back
  to an older version ([OPERATIONS.md](OPERATIONS.md#upgrades)).
- `/healthz` for liveness, `/readyz` for readiness, `/metrics` for Prometheus (with
  `ALEPHGRID_METRICS_TOKEN`), JSON logs on standard output. Suggested alerts:
  [OPERATIONS.md](OPERATIONS.md#alerts).

### Settings worth changing for a hosted instance

| Setting | Why |
|---|---|
| `ALEPHGRID_ANCHOR_URL` | Posts the receipt chain's signed head every 10 minutes. Point it at an endpoint the people who rely on the receipts control. Without it, the operator could rewrite history unnoticed ([GUARANTEES.md](GUARANTEES.md#tamper-evidence-its-limits)) |
| `ALEPHGRID_SPACE_*` | Default limits per space for storage, workbooks, jobs and open workbooks |
| `ALEPHGRID_DISABLE_SQL` | Turns off user-written SQL for people who should only use the grid and sheets |
| `ALEPHGRID_ALLOW_PRIVATE_LAKE_ENDPOINTS` | Needed for a Postgres on a private network. Leave it off when people you do not fully trust can add connections |
| `ALEPHGRID_NOTIFY_WEBHOOK` | Events for new proposals and decisions, to route them to chat or email yourself |

Never set `--unsafe-no-auth`, `--unsafe-trust-loopback` or `--allow-static-agent-tokens-remote`
on a hosted instance.

## Fly.io

[deploy/fly/fly.toml](../deploy/fly/fly.toml) runs the release image on one machine with one
volume; Fly terminates TLS. The steps are at the top of the file. What differs from the
reference deployment:

- **One machine, one volume.** All state is on the volume, so a second machine would be a
  second, empty server. Scale up, not out.
- **The master key is a Fly secret** (`ALEPHGRID_MASTER_KEY`, 64 hex characters). Keep a copy
  elsewhere. Never change or unset it: a different key ends every session and token and makes
  stored database credentials unreadable. `keys rotate-master` cannot rotate a key given this
  way.
- **Backups stay on the volume** (`/data/.backups`), because a machine has one volume. Fly's own
  volume snapshots are not a copy you control. Fetch backups with `fly ssh sftp` until a
  built-in off-host copy exists, and verify the copies.
- **The health check sends `Host: localhost`**, because Alephgrid answers only to its public
  host name and to loopback names.

## Tenants: organizations, realms and separate instances

Three levels of separation exist. Pick by how much the tenants trust each other and you.

| | Organizations in one instance | Realms in one instance | One instance per tenant |
|---|---|---|---|
| **For** | Departments of one company | A few unrelated tenants, run by one trusted operator | Unrelated customers |
| **People and sign-in** | Shared: one account per email, one single sign-on provider, one SCIM endpoint | Each realm has its own people, sign-in, single sign-on, OAuth issuer and cookies | Separate |
| **Data** | Each organization's spaces and workbooks; another organization's objects are "not found" | Each realm has its own data directory and control database | Separate |
| **Keys and receipts** | One master key, one receipt chain | Each realm has its own master key and receipt chain | Separate |
| **Process** | Shared | Shared | Separate container |
| **Admins** | Organization admins run their organization; instance admins see everything | A realm's admins run it; the default realm's admins can only disable or enable it | Separate |
| **Available** | In every build | Only in builds made with `cargo build --features realms`; the release binaries and image do not include it | Run one compose project per tenant |

Within one instance:

- **Organizations** keep members, spaces, roles, quotas and usage apart, and the audit log and
  controls report per organization go to its admins. But they share the process, the control
  database, the master key, the receipt chain (an evidence pack shows other organizations'
  receipts only as signed stubs: numbers and hashes, which still reveal how much happened in
  the period) and the backups.
- **Realms** live under `/realms/<name>/` with their own data directory, keys, receipts, sign-in
  and MCP endpoint ([TEAMS.md](TEAMS.md#realms)). An organization can be moved from one realm to
  another. They still share one process.

### What is not ready for multi-tenant hosting

Be honest with the people you host. Today, for unrelated customers, run one instance each.

- **One process for everyone.** Every workbook of every organization and realm runs in the
  same process (the `shared_process` isolation class). User SQL cannot reach files, URLs or
  extensions, but a crash, a DuckDB defect or a heavy query affects every tenant on the
  instance. Quotas bound DuckDB's memory and threads per workbook and per space, not the
  process. Process, container or VM isolation per tenant is not available inside one instance
  ([DURABILITY.md](DURABILITY.md#isolation-classes)).
- **No self-service.** Only an instance admin creates organizations. There is no sign-up page,
  no email (invitations are links an admin passes on) and no "forgot password" email.
- **No tenant offboarding.** Workbooks can be deleted and purged, but there is no operation that
  deletes an organization with everything it owns. Its receipts stay in the chain, by design.
- **Backups are per instance.** Scheduled backups cover the default realm only; other realms
  are not backed up on a schedule yet. Restoring one tenant means restoring into a new directory
  and copying its workbooks across.
- **No billing.** `GET /api/orgs/{id}/usage` and `GET /api/admin/usage` report storage and
  compute per space; nothing meters or bills it.
- **No request rate limits per tenant.** Sign-in attempts are throttled per email, and quotas
  cap jobs and open workbooks per space; there is no per-organization request limit.
- **Audit log retention.** The audit log is never pruned and has no export yet.
- **One node per workbook.** A cluster shares a Postgres control database, but each workbook
  stays on the node that made it, and a node that is down makes its workbooks unavailable
  until it returns ([OPERATIONS.md](OPERATIONS.md#cluster-mode)).
- **Not yet measured.** Host-crash durability has not been tested, and release-build capacity
  figures are not published.
