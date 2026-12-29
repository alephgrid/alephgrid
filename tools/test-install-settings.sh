#!/bin/sh
# Tests for how tools/install.sh treats the settings file (alephgrid.env).
#
#   sh tools/test-install-settings.sh [FOLDER]     # temp files go into FOLDER (default: $TMPDIR)
#   TEST_SHELL=/bin/bash /bin/bash tools/test-install-settings.sh
#
# It needs no root, no systemd and no network, and changes nothing outside its own temp folder.
# Part 1 calls the functions of install.sh on temp files. Part 2 runs a copy of install.sh whose
# /etc paths point into the temp folder, with stand-ins for sudo, systemctl, uname and the like
# first in PATH, and with a small shell script in the place of the program.
set -u

here=$(cd "$(dirname "$0")" && pwd)
shell="${TEST_SHELL:-/bin/sh}"
base="${1:-${TMPDIR:-/tmp}}"
tmp=$(mktemp -d "${base%/}/install-settings.XXXXXX") || exit 1
tmp=$(cd "$tmp" && pwd -P)
trap 'rm -rf "$tmp"' EXIT
trap 'exit 1' INT TERM
umask 022   # the usual one: a file made without care is readable by all

ran=0
failed=0
ok() { # NAME, then a command that must succeed
  ran=$((ran + 1)); name="$1"; shift
  if "$@"; then echo "ok   $name"; else echo "FAIL $name"; failed=$((failed + 1)); fi
}
same() { [ "$1" = "$2" ] || { printf '  expected: %s\n  got:      %s\n' "$2" "$1"; return 1; }; }
has() { case "$1" in *"$2"*) ;; *) printf '  no "%s" in: %s\n' "$2" "$1"; return 1 ;; esac; }
hasnt() { case "$1" in *"$2"*) printf '  "%s" is in: %s\n' "$2" "$1"; return 1 ;; esac; }
mode() { stat -c %a "$1" 2>/dev/null || stat -f %Lp "$1"; }   # GNU, else BSD
is_file() { # FILE, printf FORMAT of the bytes it must hold
  # shellcheck disable=SC2059
  printf "$2" > "$tmp/expected"
  cmp "$1" "$tmp/expected" || { diff "$tmp/expected" "$1"; return 1; }
}

# ------------------------------------------------------------------ 1. the functions

ALEPHGRID_INSTALL_FUNCTIONS_ONLY=1
. "$here/install.sh"
ALEPHGRID_INSTALL_FUNCTIONS_ONLY=""
set +e
settings_owner="$(id -u):$(id -g)"   # stands in for root
f="$tmp/alephgrid.env"

defaults() {
  data_dir=""; backup_dir=""; backup_every=6h; backup_keep=7; host=127.0.0.1; port=7878
  auth=accounts; public_url=""; named=""; dry_run=0; dry=""
}
# update NAME MODE BEFORE AFTER: write BEFORE, update with the settings of this run, expect AFTER.
update() {
  rm -f "$f"
  # shellcheck disable=SC2059
  printf "$3" > "$f"; chmod "$2" "$f"
  out=$(settings_update "$f" 2>&1); status=$?
  ok "$1" same "$status" 0
  ok "$1: content" is_file "$f" "$4"
  ok "$1: mode" same "$(mode "$f")" 600
}

defaults
printf 'ALEPHGRID_HOST=x\n' | settings_write "$tmp/new dir/a.env"
ok "a new file: content" is_file "$tmp/new dir/a.env" 'ALEPHGRID_HOST=x\n'
ok "a new file: mode" same "$(mode "$tmp/new dir/a.env")" 600
ok "a new file: nothing left beside it" same "$(ls "$tmp/new dir")" a.env
# The mode while it is being written: the writer waits in the middle.
mkfifo "$tmp/pipe"
settings_write "$tmp/slow.env" < "$tmp/pipe" & writer=$!
exec 3> "$tmp/pipe"; printf 'ALEPHGRID_SMTP_PASSWORD=made-up\n' >&3
tries=0; while slow=$(ls "$tmp"/slow.env.* 2>/dev/null); [ ! -s "$slow" ] && [ $tries -lt 50 ]; do sleep 0.1; tries=$((tries + 1)); done
ok "a new file: mode while written" same "$(mode "$slow")" 600
exec 3>&-; wait "$writer"
ok "a new file: mode after" same "$(mode "$tmp/slow.env")" 600

keep='# mine\n\n  ALEPHGRID_TIME_ZONE = Asia/Kolkata\nALEPHGRID_SMTP_PASSWORD=made up # x=y \\\\ "z" &\nOTHER=1\n'
update "no option: all kept, file closed" 644 "$keep" "$keep"
ok "no option: says kept" has "$out" "kept the settings in $f; none changed"
ok "no option: says closed" has "$out" "made $f readable by root only (it was -rw-r--r--"
update "no option, already closed" 600 "$keep" "$keep"
ok "already closed: says nothing of it" hasnt "$out" "readable by"
update "no newline at the end, no option: same bytes" 600 'A=1\nB=2' 'A=1\nB=2'

defaults; port=9000; named=" ALEPHGRID_PORT"
update "changed in place" 640 "ALEPHGRID_PORT=7878\n$keep" "ALEPHGRID_PORT=9000\n$keep"
ok "changed: names the setting" has "$out" "changed only: ALEPHGRID_PORT"
ok "changed: shows no secret" hasnt "$out" "made up"
update "missing: added" 600 "$keep" "${keep}ALEPHGRID_PORT=9000\n"
update "missing, no newline at the end" 600 'A=1' 'A=1\nALEPHGRID_PORT=9000\n'
update "present, no newline at the end" 600 'A=1\nALEPHGRID_PORT=1' 'A=1\nALEPHGRID_PORT=9000\n'
update "commented out: comment stays, added" 600 '#ALEPHGRID_PORT=1\n # ALEPHGRID_PORT=2\nA=1\n' \
  '#ALEPHGRID_PORT=1\n # ALEPHGRID_PORT=2\nA=1\nALEPHGRID_PORT=9000\n'
update "twice: both changed" 600 'ALEPHGRID_PORT=1\nA=1\nALEPHGRID_PORT=2\n' 'ALEPHGRID_PORT=9000\nA=1\nALEPHGRID_PORT=9000\n'
update "spaces around the key" 600 ' ALEPHGRID_PORT = 1\nA=1\n' 'ALEPHGRID_PORT=9000\nA=1\n'
update "longer and shorter keys are others" 600 'ALEPHGRID_PORT_X=1\nX_ALEPHGRID_PORT=1\nA=ALEPHGRID_PORT=1\n' \
  'ALEPHGRID_PORT_X=1\nX_ALEPHGRID_PORT=1\nA=ALEPHGRID_PORT=1\nALEPHGRID_PORT=9000\n'
update "Windows line endings" 600 '# c\r\nALEPHGRID_PORT=1\r\nA=1\r\n' '# c\r\nALEPHGRID_PORT=9000\r\nA=1\r\n'
update "Windows line endings, added" 600 'A=1\r\n' 'A=1\r\nALEPHGRID_PORT=9000\n'
update "same value: same bytes" 600 'ALEPHGRID_PORT=9000\nA=1' 'ALEPHGRID_PORT=9000\nA=1'
ok "same value: says none changed" has "$out" "none changed"

defaults; data_dir='/srv/my data #1/a=b&c\1'; named=" ALEPHGRID_DATA_DIR"
update "a value with spaces, #, =, & and a backslash" 600 'ALEPHGRID_DATA_DIR=/old # a=b\nB=2\n' \
  'ALEPHGRID_DATA_DIR=/srv/my data #1/a=b&c\\1\nB=2\n'
defaults; host=0.0.0.0; public_url=https://grid.example.com; named=" ALEPHGRID_HOST ALEPHGRID_PUBLIC_URL"
update "two options" 600 'ALEPHGRID_HOST=h\nA=1\n' 'ALEPHGRID_HOST=0.0.0.0\nA=1\nALEPHGRID_PUBLIC_URL=https://grid.example.com\n'
defaults; backup_every=off; named=" ALEPHGRID_BACKUP_EVERY ALEPHGRID_PUBLIC_URL"
update "backups off, address empty: lines go" 600 \
  'ALEPHGRID_BACKUP_EVERY=6h\n#ALEPHGRID_BACKUP_EVERY=1d\nALEPHGRID_PUBLIC_URL=u\nALEPHGRID_BACKUP_EVERY=1h\n' '#ALEPHGRID_BACKUP_EVERY=1d\n'

defaults; port=9000; named=" ALEPHGRID_PORT"
printf 'ALEPHGRID_PORT=1\n' > "$tmp/real.env"; chmod 644 "$tmp/real.env"; ln -s real.env "$tmp/link.env"
settings_update "$tmp/link.env" >/dev/null
ok "a link stays a link" test -L "$tmp/link.env"
ok "a link: the file behind it changed" is_file "$tmp/real.env" 'ALEPHGRID_PORT=9000\n'
ok "a link: mode of the file" same "$(mode "$tmp/real.env")" 600

printf 'ALEPHGRID_PORT=1\n' > "$f"; chmod 644 "$f"; dry_run=1; dry="(dry run) "
out=$(settings_update "$f")
ok "dry run: content" is_file "$f" 'ALEPHGRID_PORT=1\n'
ok "dry run: mode" same "$(mode "$f")" 644
ok "dry run: says what would change" has "$out" "changed only: ALEPHGRID_PORT"

# A failed write leaves the old file whole, and nothing beside it.
defaults; port=9000; named=" ALEPHGRID_PORT"
mkdir "$tmp/full"; printf 'ALEPHGRID_PORT=1\n' > "$tmp/full/a.env"
for c in mktemp mv; do
  eval "$c() { return 1; }"
  settings_update "$tmp/full/a.env" >/dev/null 2>&1; status=$?
  unset -f $c
  ok "failed write ($c): reported" same "$status" 1
  ok "failed write ($c): old file whole" is_file "$tmp/full/a.env" 'ALEPHGRID_PORT=1\n'
  ok "failed write ($c): nothing left beside it" same "$(ls "$tmp/full")" a.env
done

# A name that somebody prepared beside the file is neither followed nor removed.
printf 'mine\n' > "$tmp/victim"; ln -s "$tmp/victim" "$tmp/full/a.env.new"
settings_update "$tmp/full/a.env" >/dev/null 2>&1; status=$?
ok "a prepared a.env.new: works" same "$status" 0
ok "a prepared a.env.new: not followed" is_file "$tmp/victim" 'mine\n'
ok "a prepared a.env.new: still there" test -L "$tmp/full/a.env.new"
ok "a prepared a.env.new: the settings are a file of their own" test ! -L "$tmp/full/a.env"
ok "a prepared a.env.new: content" is_file "$tmp/full/a.env" 'ALEPHGRID_PORT=9000\n'

# Who could have written the file? (settings_check stops the script, so it runs in a subshell.)
for m in 600 400 640 644; do
  chmod $m "$f"; out=$(settings_check "$f" 2>&1); ok "check: mode $m is fine" same "$?$out" 0
done
for m in 620 602 660 666; do
  chmod $m "$f"; out=$(settings_check "$f" 2>&1); ok "check: mode $m stops" same "$?" 1
  ok "check: mode $m says why" has "$out" "other users can write to it"
done
chmod 600 "$f"
out=$(settings_owner=54321:0; settings_check "$f" 2>&1); ok "check: another owner stops" same "$?" 1
ok "check: another owner says why" has "$out" "does not belong to root"
chmod 666 "$tmp/real.env"
out=$(settings_check "$tmp/link.env" 2>&1); ok "check: a link counts as the file behind it" same "$?" 1
chmod 600 "$tmp/real.env"
out=$(settings_check_link "$tmp/real.env" 2>&1); ok "check link: a file that is no link is fine" same "$?$out" 0
mkdir "$tmp/behind"; printf 'A=1\n' > "$tmp/behind/b.env"; ln -s behind/b.env "$tmp/far.env"
for m in 755 700; do
  chmod $m "$tmp/behind"; out=$(settings_check_link "$tmp/far.env" 2>&1); ok "check link: folder mode $m is fine" same "$?$out" 0
done
for m in 775 757; do
  chmod $m "$tmp/behind"; out=$(settings_check_link "$tmp/far.env" 2>&1); ok "check link: folder mode $m stops" same "$?" 1
  ok "check link: folder mode $m says why" has "$out" "in $tmp/behind, and other users can write to that folder"
done
chmod 755 "$tmp/behind"
out=$(settings_owner=54321:0; settings_check_link "$tmp/far.env" 2>&1); ok "check link: folder of another user stops" same "$?" 1
ok "check link: folder of another user says why" has "$out" "that folder does not belong to root"

defaults; port=9000; named=" ALEPHGRID_PORT"
printf 'ALEPHGRID_DATA_DIR="/srv/my data"\r\nALEPHGRID_HOST=a\nALEPHGRID_HOST= 0.0.0.0 \nALEPHGRID_PORT=1\n#ALEPHGRID_PUBLIC_URL=no\n' > "$f"
settings_load "$f"
ok "load: quotes and Windows ending" same "$data_dir" "/srv/my data"
ok "load: the last one counts" same "$host" 0.0.0.0
ok "load: an option of this run wins" same "$port" 9000
ok "load: a comment is no value" same "$public_url" ""
ok "load: no sign-in mode means the server's own default" same "$auth" local

# ------------------------------------------------------------------ 2. the whole script

root="$tmp/root"; bin="$tmp/bin"; mkdir -p "$root/etc/systemd/system" "$bin" "$tmp/dist"
env="$root/etc/alephgrid/alephgrid.env"; unit="$root/etc/systemd/system/alephgrid.service"
stub() { printf '#!/bin/sh\n%s\n' "$2" > "$bin/$1"; chmod 755 "$bin/$1"; }
stub uname 'case "$1" in -m) echo x86_64 ;; *) echo Linux ;; esac'
stub id 'echo 0'          # looks like root, and every user exists
stub sudo 'echo "sudo was called: $*" >&2; exit 99'
for c in systemctl useradd chown curl wget; do stub $c "echo \"$c \$*\" >> '$tmp/calls'"; done
sed "s|/etc/|$root/etc/|g; s|^settings_owner=.*|settings_owner=$(id -u):0|" "$here/install.sh" > "$tmp/install.sh"

for v in 9.0.0 9.0.1; do   # the archive holds a stand-in that only tells its version
  n="alephgrid-$v-x86_64-unknown-linux-gnu"; mkdir -p "$tmp/dist/$n"
  printf '#!/bin/sh\necho "alephgrid %s"\n' "$v" > "$tmp/dist/$n/alephgrid"
  tar -czf "$tmp/dist/$n.tar.gz" -C "$tmp/dist" "$n"
  { sha256sum "$tmp/dist/$n.tar.gz" 2>/dev/null || shasum -a 256 "$tmp/dist/$n.tar.gz"; } > "$tmp/dist/$n.tar.gz.sha256"
done
script="$tmp/install.sh"
install() { # VERSION [OPTION...]
  v="$1"; shift
  out=$(PATH="$bin:$PATH" "$shell" "$script" --version "$v" --prefix "$root/usr" \
    --archive "$tmp/dist/alephgrid-$v-x86_64-unknown-linux-gnu.tar.gz" "$@" 2>&1); status=$?
}
data="$root/data"

install 9.0.0 --data-dir "$data" --public-url https://grid.example.com --dry-run
ok "dry first install: works" same "$status" 0
ok "dry first install: shows the file" has "$out" "| ALEPHGRID_PUBLIC_URL=https://grid.example.com"
ok "dry first install: writes nothing" test ! -e "$root/etc/alephgrid"

stub id '[ "$*" = -u ] && echo 1000; exit 0'
install 9.0.0 --data-dir "$data" --dry-run
ok "dry first install as an ordinary user: works" same "$status" 0
ok "dry first install as an ordinary user: no sudo, so no password" hasnt "$out" "sudo was called"
stub id 'echo 0'

install 9.0.0 --data-dir "$data" --public-url https://grid.example.com
ok "first install: works" same "$status" 0
ok "first install: content as before" is_file "$env" "# Alephgrid's settings (every flag has an ALEPHGRID_* variable: alephgrid --help).
# Change them, then: sudo systemctl restart alephgrid
ALEPHGRID_DATA_DIR=$data
ALEPHGRID_HOST=127.0.0.1
ALEPHGRID_PORT=7878
ALEPHGRID_AUTH=accounts
ALEPHGRID_PUBLIC_URL=https://grid.example.com
ALEPHGRID_BACKUP_DIR=$data-backups
ALEPHGRID_BACKUP_EVERY=6h
ALEPHGRID_BACKUP_KEEP=7
ALEPHGRID_NO_BROWSER=true
ALEPHGRID_LOG_FORMAT=json
"
ok "first install: mode" same "$(mode "$env")" 600
cp "$unit" "$tmp/unit.first"
ok "first install: folders get the service's user" has "$(cat "$tmp/calls")" "chown alephgrid: $data-backups"
ok "first install: folder mode" same "$(mode "$data") $(mode "$data-backups")" "750 750"

printf 'ALEPHGRID_OIDC_CLIENT_SECRET=made-up-value\n' >> "$env"; chmod 644 "$env"; cp "$env" "$tmp/env.before"
chmod 770 "$data-backups"; : > "$tmp/calls"   # a shared folder, as an administrator may set it
install 9.0.1 --dry-run
ok "dry upgrade: works" same "$status" 0
ok "dry upgrade: says the folder stays" has "$out" "nothing changed) left the owner and mode of $data-backups"
ok "dry upgrade: shows no secret" hasnt "$out" made-up-value
ok "dry upgrade: mode as it was" same "$(mode "$env")" 644
install 9.0.1
ok "upgrade: works" same "$status" 0
ok "upgrade: settings the same" cmp "$env" "$tmp/env.before"
ok "upgrade: mode" same "$(mode "$env")" 600
ok "upgrade: the unit still fits the data folder" cmp "$unit" "$tmp/unit.first"
ok "upgrade: the address is the kept one" has "$out" "running at https://grid.example.com"
ok "upgrade: new program" same "$("$root/usr/bin/alephgrid")" "alephgrid 9.0.1"
ok "upgrade: says kept" has "$out" "kept the settings in $env; none changed"
ok "upgrade: folders keep their mode" same "$(mode "$data") $(mode "$data-backups")" "750 770"
ok "upgrade: folders keep their owner" hasnt "$(cat "$tmp/calls")" "chown alephgrid:"
ok "upgrade: says so" has "$out" "left the owner and mode of $data-backups as they are"
ok "upgrade: restarts the service" has "$(cat "$tmp/calls")" "systemctl restart alephgrid"

install 9.0.1 --port 9000
sed 's/^ALEPHGRID_PORT=.*/ALEPHGRID_PORT=9000/' "$tmp/env.before" > "$tmp/env.after"
ok "upgrade with --port: only that line" cmp "$env" "$tmp/env.after"

# A kept file that somebody else could have written stops the run before any step.
cp -p "$env" "$tmp/env.good"; mkdir "$tmp/other"; chmod 755 "$tmp/other"
sed "s|^ALEPHGRID_BACKUP_DIR=.*|ALEPHGRID_BACKUP_DIR=$tmp/other|; s|^ALEPHGRID_DATA_DIR=.*|ALEPHGRID_DATA_DIR=$tmp/made|" "$tmp/env.good" > "$env"
sed "s|^settings_owner=.*|settings_owner=54321:0|" "$tmp/install.sh" > "$tmp/install-owner.sh"
cp "$env" "$tmp/env.bad"
refused() { # NAME MODE SCRIPT [OPTION...]
  chmod "$2" "$env"; script="$3"; : > "$tmp/calls"; name_="$1"; mode_="$2"; shift 3
  install 9.0.0 "$@"
  script="$tmp/install.sh"
  ok "$name_: stops" same "$status" 1
  ok "$name_: says how to put it right" has "$out" "sudo chown root:root '$env' && sudo chmod 600 '$env'"
  ok "$name_: no step was taken" same "$(cat "$tmp/calls")" ""
  ok "$name_: no folder was made" test ! -e "$tmp/made"
  ok "$name_: folder as it was" same "$(mode "$tmp/other")" 755
  ok "$name_: the file as it was" same "$(mode "$env")$(cmp "$env" "$tmp/env.bad")" "$mode_"
  ok "$name_: the program as it was" same "$("$root/usr/bin/alephgrid")" "alephgrid 9.0.1"
}
refused "kept file of another user" 600 "$tmp/install-owner.sh"
refused "kept file its group can write" 660 "$tmp/install.sh"
refused "kept file others can write" 602 "$tmp/install.sh"
refused "kept file others can write, dry run" 666 "$tmp/install.sh" --dry-run
rm -f "$env"; cp -p "$tmp/env.good" "$env"

# The same for a link into a folder that others can change, also when the file there is empty.
mkdir "$tmp/shared"; chmod 777 "$tmp/shared"
for what in kept empty; do
  rm -f "$env"; : > "$tmp/shared/s.env"; [ $what = empty ] || cat "$tmp/env.bad" > "$tmp/shared/s.env"
  chmod 600 "$tmp/shared/s.env"; ln -s "$tmp/shared/s.env" "$env"; : > "$tmp/calls"
  install 9.0.0
  ok "link into an open folder, $what: stops" same "$status" 1
  ok "link into an open folder, $what: says why" has "$out" "other users can write to that folder"
  ok "link into an open folder, $what: no step was taken" same "$(cat "$tmp/calls")$(ls "$tmp/shared")" s.env
done
chmod 755 "$tmp/shared"; cat "$tmp/env.good" > "$tmp/shared/s.env"
install 9.0.1
ok "link into a closed folder: works" same "$status" 0
ok "link into a closed folder: stays a link" test -L "$env"

# With kept settings, a folder that is missing is made as in a first install.
: > "$tmp/calls"
install 9.0.1 --backup-dir "$root/new-backups"
ok "kept settings, a new folder: made for the service" has "$(cat "$tmp/calls")" "chown alephgrid: $root/new-backups"
ok "kept settings, a new folder: no warning about it" hasnt "$out" "$root/new-backups belongs to"
ok "kept settings, a new folder: mode" same "$(mode "$root/new-backups")" 750
rm -f "$env"; cp -p "$tmp/env.good" "$env"

# A kept folder of another user than the service: a warning, and the folder stays as it is.
stub id 'case "$*" in "-u alephgrid") echo 54321 ;; *) echo 0 ;; esac'
mkdir "$root/grid"; chmod 755 "$root/grid"; : > "$tmp/calls"
install 9.0.1 --data-dir "$root/grid"
ok "folder of another user: works" same "$status" 0
ok "folder of another user: warns" has "$out" "WARNING: $root/grid belongs to user $(command id -u), not to alephgrid"
ok "folder of another user: shows the command" has "$out" "sudo chown alephgrid: '$root/grid'"
ok "folder of another user: reminds at the end" has "$out" "systemctl status alephgrid"
ok "folder of another user: not changed" same "$(mode "$root/grid")$(grep chown "$tmp/calls")" 755
stub id "case \"\$*\" in '-u alephgrid') echo $(command id -u) ;; *) echo 0 ;; esac"
install 9.0.1 --data-dir "$root/grid"
ok "folder of the service: no warning" hasnt "$out" "WARNING"
stub id 'echo 0'
rm -f "$env"; cp -p "$tmp/env.good" "$env"

out=$(ALEPHGRID_INSTALL_FUNCTIONS_ONLY=1 "$shell" "$tmp/install.sh" --version 9.0.1 2>&1 >/dev/null); status=$?
ok "functions only: stops without an error" same "$status" 0
ok "functions only: says so on standard error" has "$out" "nothing was installed"

# As an ordinary user: every step on the settings must go through sudo (here a stand-in that
# makes the file readable for the time of its command only).
stub id '[ "$*" = -u ] && echo 1000; exit 0'
stub sudo "[ ! -e '$env' ] || chmod 600 '$env'
\"\$@\"; s=\$?
[ ! -e '$env' ] || chmod 000 '$env'
exit \$s"
install 9.0.1 --port 9001
chmod 600 "$env"
sed 's/^ALEPHGRID_PORT=.*/ALEPHGRID_PORT=9001/' "$tmp/env.before" > "$tmp/env.after"
ok "with sudo: works" same "$status" 0
ok "with sudo: only that line" cmp "$env" "$tmp/env.after"
stub sudo 'exit 1'
install 9.0.1 --port 9002
ok "sudo refused: stops" same "$status" 1
ok "sudo refused: settings the same" cmp "$env" "$tmp/env.after"
stub id 'echo 0'
stub sudo 'echo "sudo was called: $*" >&2; exit 99'

sed 's/^ALEPHGRID_AUTH=.*/ALEPHGRID_AUTH=local/' "$tmp/env.after" > "$env"; cp "$env" "$tmp/env.local"
install 9.0.1 --host 0.0.0.0
ok "--host that does not fit the kept sign-in: refused" same "$status" 1
ok "--host refused: settings the same" cmp "$env" "$tmp/env.local"

: > "$env"; chmod 644 "$env"
install 9.0.1 --data-dir "$data"
ok "an empty file is a first install" has "$(cat "$env")" "ALEPHGRID_DATA_DIR=$data"
ok "an empty file: mode" same "$(mode "$env")" 600

if [ "$(command id -u)" -ne 0 ]; then
  chmod 000 "$env"
  install 9.0.1 --dry-run
  ok "dry run without the rights to read: works" same "$status" 0
  ok "dry run without the rights to read: says so" has "$out" "cannot read that file"
  chmod 600 "$env"
fi
ok "no download was tried" hasnt "$(cat "$tmp/calls")" github.com

echo "$ran checks, $failed failed ($shell)"
[ $failed -eq 0 ]
