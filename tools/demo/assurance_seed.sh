#!/usr/bin/env bash
# Seed a local Alephgrid server with a governed accounts payable demo: people, a workbook,
# rules, an agent connection and about 200 agent proposals decided by people.
# Uses only the server's HTTP, WebSocket and MCP API. See tools/demo/README.md.
#
# Usage: tools/demo/assurance_seed.sh [--port N] [--dir DIR] [--keep] [--stop] [--no-witness]
set -euo pipefail
export PYTHONDONTWRITEBYTECODE=1

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo="$(cd "$here/../.." && pwd)"

port="${ALEPHGRID_DEMO_PORT:-7991}"
dir=""
keep=0
stop=0
witness=1
while [ $# -gt 0 ]; do
  case "$1" in
    --port) port="$2"; shift 2 ;;
    --dir) dir="$2"; shift 2 ;;
    --keep) keep=1; shift ;;
    --stop) stop=1; shift ;;
    --no-witness) witness=0; shift ;;
    -h|--help) sed -n '2,7p' "$0"; exit 0 ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
done
wport=$((port + 1))
if [ "$port" = 7979 ] || [ "$wport" = 7979 ]; then
  echo "port 7979 is reserved on this machine; pick another with --port" >&2
  exit 2
fi

bin="${ALEPHGRID_BIN:-${CARGO_TARGET_DIR:-$repo/target}/debug/alephgrid}"
if [ ! -x "$bin" ]; then
  echo "no alephgrid binary at $bin; build one (cargo build -p alephgrid-server) or set ALEPHGRID_BIN" >&2
  exit 1
fi
for tool in curl python3; do
  command -v "$tool" >/dev/null || { echo "$tool is required" >&2; exit 1; }
done
for p in "$port" "$wport"; do
  if curl -s -o /dev/null --max-time 2 "http://127.0.0.1:$p/"; then
    echo "something already answers on port $p; stop it or pick another with --port" >&2
    exit 1
  fi
done

if [ -z "$dir" ]; then
  dir="$(mktemp -d "${TMPDIR:-/tmp}/alephgrid-ap-demo.XXXXXX")"
elif [ -e "$dir" ] && [ -n "$(ls -A "$dir" 2>/dev/null)" ]; then
  echo "$dir is not empty; give a new or empty directory" >&2
  exit 1
fi
mkdir -p "$dir/logs"
dir="$(cd "$dir" && pwd)"
data="$dir/data"
wdir="$dir/witness"

admin_email="it-admin@ap-demo.test"
admin_password="ap-demo-admin-2026!"
server_pid=""
witness_pid=""
ok=0

cleanup() {
  if [ "$ok" = 1 ] && [ "$stop" = 0 ]; then
    return
  fi
  [ -n "$witness_pid" ] && kill "$witness_pid" 2>/dev/null || true
  if [ -n "$server_pid" ]; then
    kill "$server_pid" 2>/dev/null || true
    for _ in $(seq 1 60); do kill -0 "$server_pid" 2>/dev/null || break; sleep 0.5; done
  fi
  if [ "$ok" = 0 ] && [ "$keep" = 0 ]; then
    echo "seeding failed; logs were in $dir/logs (removed; rerun with --keep to keep them)" >&2
    tail -n 20 "$dir/logs/server.log" >&2 2>/dev/null || true
    rm -rf "$dir"
  fi
}
trap cleanup EXIT

echo "Alephgrid assurance demo seed"
echo "  binary:   $bin"
echo "  data dir: $data"

# Sign-ins last a week, so the saved sessions still work for the report days later.
server_args=(--data-dir "$data" --host 127.0.0.1 --port "$port" --auth accounts --no-browser
             --checkpoint-seconds 5 --session-hours 168 --session-idle-minutes 10080)
if [ "$witness" = 1 ]; then
  # A witness on this machine: it checks and cosigns the receipt log's checkpoints and takes
  # anchors. No internet needed.
  wkey="$("$bin" witness init --dir "$wdir" --name witness.ap-demo.test 2>"$dir/logs/witness-init.log")"
  server_args+=(--witness "$wkey http://127.0.0.1:$wport/" --anchor-url "http://127.0.0.1:$wport/anchor" --anchor-minutes 1)
fi

ALEPHGRID_BOOTSTRAP_EMAIL="$admin_email" ALEPHGRID_BOOTSTRAP_PASSWORD="$admin_password" \
  nohup "$bin" "${server_args[@]}" >"$dir/logs/server.log" 2>&1 &
server_pid=$!
disown "$server_pid"
echo "$server_pid" >"$dir/server.pid"

for i in $(seq 1 240); do
  if curl -s -o /dev/null --max-time 2 -w '%{http_code}' "http://127.0.0.1:$port/readyz" | grep -q 200; then
    break
  fi
  kill -0 "$server_pid" 2>/dev/null || { echo "the server exited; see $dir/logs/server.log" >&2; exit 1; }
  [ "$i" = 240 ] && { echo "the server was not ready within 120 s" >&2; exit 1; }
  sleep 0.5
done
echo "  server:   http://127.0.0.1:$port (pid $server_pid)"

# A script that starts the same server (and witness) again on this directory, for later.
{
  echo '#!/usr/bin/env bash'
  echo "# Start the demo server again on $dir (after --stop or a reboot)."
  echo 'set -e'
  if [ "$witness" = 1 ]; then
    printf 'nohup %q witness serve --dir %q --listen 127.0.0.1:%s >>%q 2>&1 &\n' "$bin" "$wdir" "$wport" "$dir/logs/witness.log"
    echo 'echo "witness pid $!"'
  fi
  printf 'nohup %q' "$bin"
  printf ' %q' "${server_args[@]}"
  printf ' >>%q 2>&1 &\n' "$dir/logs/server.log"
  echo 'echo "server pid $!"'
} >"$dir/restart.sh"
chmod +x "$dir/restart.sh"

if [ "$witness" = 1 ]; then
  curl -s --max-time 10 --retry 3 "http://127.0.0.1:$port/.well-known/alephgrid/log.pub" >"$dir/log.pub"
  "$bin" witness watch --dir "$wdir" --log "$dir/log.pub" >>"$dir/logs/witness-init.log" 2>&1
  nohup "$bin" witness serve --dir "$wdir" --listen "127.0.0.1:$wport" >"$dir/logs/witness.log" 2>&1 &
  witness_pid=$!
disown "$witness_pid"
  echo "$witness_pid" >"$dir/witness.pid"
  echo "  witness:  http://127.0.0.1:$wport (pid $witness_pid)"
fi

start=$(date +%s)
python3 "$here/assurance_seed.py" --port "$port" --admin-email "$admin_email" --admin-password "$admin_password" \
  --summary "$dir/summary.json" --sessions "$dir"
# Give the log a moment to checkpoint and the witness to cosign.
sleep 8
curl -s --max-time 10 "http://127.0.0.1:$port/log/checkpoint" >"$dir/checkpoint.txt" || true
ok=1
elapsed=$(( $(date +%s) - start ))

python3 - "$dir" "$port" "$elapsed" "$witness" "$stop" <<'EOF'
import json, sys
d, port, elapsed, witness, stop = sys.argv[1], sys.argv[2], sys.argv[3], sys.argv[4] == "1", sys.argv[5] == "1"
s = json.load(open(d + "/summary.json"))
cp = open(d + "/checkpoint.txt").read()
url = "http://127.0.0.1:%s" % port
st = s["stats"]
print()
print("Done in %s s." % elapsed)
print()
print("Server      %s%s" % (url, "  (stopped)" if stop else ""))
print("Data dir    %s/data" % d)
print("Space id    %s   (Finance)" % s["space"])
print("Workbook    %s   (Accounts payable)" % s["workbook"])
print("Agent       %s   (AP assistant, acts for Sam Okafor)" % s["agent_connection"])
print()
print("Sign in at %s with password %s as:" % (url, s["password"]))
for p in s["people"].values():
    print("  %-38s %-8s %s" % (p["email"], p["role"], p["does"]))
print("  %-38s %-8s %s" % ("it-admin@ap-demo.test", "admin", "instance admin (password ap-demo-admin-2026!)"))
print()
print("Agent proposals (changesets): %d" % st["proposed"])
print("  applied:        %d  (%d approved by people, %d of them by two people; %d in one batch sign-off)" % (
    st["applied"], st["approved_by_people"], st["two_person_approvals"], st["batch_approved"]))
print("  auto-approved:  %d  (by the earned-trust rule)" % st["auto_approved"])
print("  rejected:       %d" % st["rejected"])
print("  reverted:       %d  (applied, then reverted by the controller)" % st["reverted"])
print("  stale:          %d" % st["stale"])
print("  tainted runs:   %d  (the agent read vendor names, shown as a banner to reviewers)" % st["tainted"])
print("  refused at proposal: %d" % st["refused_at_proposal"])
for k, a in s["attempts"].items():
    print("    %s attempt on %s: %s" % (k, a["invoice"], ("refused: " + a["refused"][:110]) if a["refused"] else "changeset %s, %s" % (a["changeset"], a["state"])))
if s.get("separation_of_duties"):
    print("  " + s["separation_of_duties"])
print("Decisions: Dana %d, Lena %d" % (s["decisions"]["dana"], s["decisions"]["lena"]))
print()
print("Receipts (hash, then a verify link):")
for r in s["receipts"][:5]:
    print("  %s  [%s, seq %s]" % (r["label"], r.get("kind") or "receipt", r.get("seq")))
    print("    %s" % r["hash"])
    print("    %s/verify/r/%s" % (url, r["hash"]))
change = next((r for r in s["receipts"] if r.get("kind") == "change"), None)
print()
if change:
    print("Applied change receipt: %s/verify/r/%s" % (url, change["hash"]))
else:
    print("Applied change receipt: none found (see the notes below)")
cosigned = [l for l in cp.splitlines() if l.startswith("\u2014 witness.ap-demo.test")]
print()
if witness:
    print("Witnesses: 1, local (witness.ap-demo.test on port %d); %s." % (int(port) + 1,
          "the latest checkpoint is cosigned" if cosigned else "no cosignature on the latest checkpoint yet (see %s/logs/witness.log)" % d))
    print("Anchors: not configured (RFC 3161 and OpenTimestamps services need the internet).")
else:
    print("Witnesses: not configured. Anchors: not configured.")
if s["notes"]:
    print()
    print("Notes (what the API did not allow or did differently):")
    for n in s["notes"]:
        print("  - " + n)
print()
print("Assurance report, live (the server running; read over HTTP as the controller):")
print('  ALEPHGRID_SESSION="$(cat %s)" alephgrid assurance report --space %s --from 2026-10-01 --to 2026-12-31 --out report.html --url %s'
      % (s["sessions"]["dana"], s["space"], url))
print("  As the auditor instead: ALEPHGRID_SESSION=\"$(cat %s)\" with the same command." % s["sessions"]["rui"])
print("Assurance report, offline (stop the server first):")
print("  alephgrid assurance report --data-dir %s/data --space %s --from 2026-10-01 --to 2026-12-31 --out report.html" % (d, s["space"]))
print("Check a report:  alephgrid assurance verify report.html")
print()
print("Summary JSON: %s/summary.json" % d)
EOF

if [ "$stop" = 1 ]; then
  echo "Stopping the server (--stop). Start it again with: $dir/restart.sh"
else
  echo
  echo "The server is still running. Stop it with:"
  if [ -n "$witness_pid" ]; then
    echo "  kill $server_pid $witness_pid"
  else
    echo "  kill $server_pid"
  fi
  echo "Start it again later with: $dir/restart.sh"
  echo "Remove everything afterwards with: rm -rf $dir"
fi
