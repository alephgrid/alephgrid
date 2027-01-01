#!/bin/sh
# Install Alephgrid as a service on this machine (docs/OPERATIONS.md, "Install").
#
#   sh install.sh --version 0.7.0                       # download, check, install, start
#   sh install.sh --version 0.7.0 --auth accounts --host 0.0.0.0 --public-url https://grid.example.com
#   sh install.sh --version 0.7.0 --archive dist/alephgrid-0.7.0-aarch64-apple-darwin.tar.gz
#   sh install.sh --version 0.7.0 --dry-run              # show what it would do, change nothing
#
# It downloads the release archive for this OS and CPU, checks its SHA-256, installs the
# binary, and runs it as a service: a systemd unit on Linux (as the system user `alephgrid`)
# or a launchd agent on macOS (as you). Scheduled backups are on (every 6 hours, newest 7
# kept). It prints the address to open.
#
# On Linux, run it again to upgrade: it keeps /etc/alephgrid/alephgrid.env and changes only the
# settings you name with an option. Only root can read that file. It stops when somebody else could
# have written it. Data and backup folders that exist keep their owner and mode.
#
# Release artifacts it expects under --base-url (default
# https://github.com/alephgrid/alephgrid/releases/download/vVERSION), as
# tools/release/package.sh writes them:
#
#   alephgrid-VERSION-TARGET.tar.gz          a folder alephgrid-VERSION-TARGET/ holding `alephgrid`
#   alephgrid-VERSION-TARGET.tar.gz.sha256   "<sha256>  alephgrid-VERSION-TARGET.tar.gz"
#   SHA256SUMS                               (used when the .sha256 file is missing)
#
# TARGET is x86_64-unknown-linux-gnu, aarch64-unknown-linux-gnu, aarch64-apple-darwin or
# x86_64-apple-darwin. Nothing runs from the archive before its checksum matches.
set -eu

version="${ALEPHGRID_VERSION:-}"
base_url=""
archive=""
prefix=""
data_dir=""
backup_dir=""
backup_every="6h"
backup_keep="7"
host="127.0.0.1"
port="7878"
auth=""
public_url=""
service_user="alephgrid"
service=1
dry_run=0
dry=""
sudo=""
named=""   # the settings that options of this run name, as ALEPHGRID_* keys
settings=/etc/alephgrid/alephgrid.env
settings_owner=0:0

usage() {
  sed -n '2,30p' "$0" 2>/dev/null | sed 's/^# \{0,1\}//'
  cat <<'EOF'
Options:
  --version V          release to install (required; or ALEPHGRID_VERSION)
  --base-url URL       where the release artifacts are (default: the GitHub release of V)
  --archive FILE       install from this archive instead of downloading (FILE.sha256 next to it)
  --prefix DIR         install the binary into DIR/bin (default /usr/local; ~/.local on macOS without sudo)
  --data-dir DIR       where workbooks live (Linux: /var/lib/alephgrid; macOS: ~/Library/Application Support/Alephgrid)
  --backup-dir DIR     where scheduled backups go (default: a folder next to the data directory)
  --backup-every T     interval of scheduled backups, e.g. 6h, 1d (default 6h; "off" for none)
  --backup-keep N      backups kept (default 7)
  --host H --port P    address to listen on (default 127.0.0.1:7878)
  --auth MODE          accounts (default on Linux) or local (default on macOS: one person, no sign-in)
  --public-url URL     the address people use (https://grid.example.com); needed for single sign-on
  --user NAME          Linux: the system user the service runs as (default alephgrid)
  --no-service         install the binary only
  --dry-run            print what would be done; download and check nothing, change nothing
EOF
}

die() { echo "install.sh: $*" >&2; exit 1; }
say() { echo "==> $*"; }

# ------------------------------------------------------------------ the settings file (Linux)
#
# systemd reads it (EnvironmentFile=), so these functions follow its rules:
# - One line is one setting. All after the first "=" is the value, with any spaces, "#" or "=".
#   A changed line is replaced whole. Values that go over several lines are not understood here.
# - A line that starts with "#" is a comment. It is never changed; the setting is added at the end.
# - When a key is there twice, systemd takes the last. A named setting is changed on every line
#   that has it, so that they agree.
# - A changed line keeps its line ending (systemd reads Windows ones too). Added lines end in \n.
# - A missing newline at the end of the file is added, but only when something else changes.

# settings_awk get|set|unset KEY [VALUE]: works on the settings on stdin. The value travels in
# the environment, because awk -v would read backslashes in it.
settings_awk() {
  LC_ALL=C DO="$1" KEY="$2" VALUE="${3:-}" awk '
    function has_key(line) {
      sub(/^[ \t]+/, "", line)
      return index(line, key) == 1 && substr(line, length(key) + 1) ~ /^[ \t]*=/
    }
    BEGIN { what = ENVIRON["DO"]; key = ENVIRON["KEY"]; value = ENVIRON["VALUE"] }
    what == "get" {
      if (has_key($0)) {
        found = $0
        sub(/^[^=]*=[ \t]*/, "", found)
        sub(/[ \t\r]+$/, "", found)
        quote = substr(found, 1, 1)
        if (length(found) > 1 && (quote == "\"" || quote == "\047") && substr(found, length(found)) == quote)
          found = substr(found, 2, length(found) - 2)
      }
      next
    }
    has_key($0) {
      if (what == "set") print key "=" value (/\r$/ ? "\r" : "")
      done = 1
      next
    }
    { print }
    END {
      if (what == "get") print found
      if (what == "set" && !done) print key "=" value
    }'
}

# Write stdin to FILE so that only root can read it. 600 is enough: systemd reads the file as
# root before it starts the service as its own user. mktemp makes the new file with that mode and
# a name that nobody can prepare (it refuses a name that exists). Then it takes the place of the
# old one, so it is never open to others and never half written.
settings_write() {
  settings_to="$1"
  # A link stays a link: the file behind it is replaced. (</dev/null: stdin is for cat alone.)
  if $sudo test -L "$1" </dev/null; then settings_to=$($sudo readlink -f "$1" </dev/null) || return 1; fi
  $sudo mkdir -p "$(dirname "$settings_to")" </dev/null &&
    settings_tmp=$($sudo mktemp "$settings_to.XXXXXX" </dev/null) || return 1
  $sudo sh -c 'cat > "$1"' sh "$settings_tmp" && $sudo mv -f "$settings_tmp" "$settings_to" && return 0
  $sudo rm -f "$settings_tmp" </dev/null
  return 1
}

# When FILE is a link, stop unless only root can change the folder of the file behind it. Whoever
# owns that folder can swap the file after it was checked, or while a new one is written.
settings_check_link() {
  $sudo test -L "$1" || return 0
  settings_to=$($sudo readlink -f "$1") && settings_dir=$(dirname "$settings_to") &&
    settings_ls=$($sudo ls -lnd "$settings_dir") || die "$1 is a link, and the folder it leads to could not be read"
  settings_mode=$(echo "$settings_ls" | cut -c1-10)
  settings_uid=$(echo "$settings_ls" | awk '{ print $3 }')
  settings_why=""
  case "$settings_mode" in ?????w*|????????w*) settings_why="other users can write to that folder" ;; esac
  [ "$settings_uid" = "${settings_owner%:*}" ] || settings_why="that folder does not belong to root"
  [ -n "$settings_why" ] || return 0
  die "$1 is not safe to use: it is a link to a file in $settings_dir, and $settings_why (it is $settings_mode, owner $settings_uid). Nothing was changed.
    Read the file, correct what is not yours, and put it in the place of the link or in a folder that only root can change. Then run this script again."
}

# Stop when somebody other than root could have written FILE: root makes folders where it says and
# lets the service write there. Read access for others is not a reason to stop; settings_close
# takes that away.
settings_check() {
  settings_ls=$($sudo ls -lnLd "$1") || die "could not read the owner and mode of $1"
  settings_mode=$(echo "$settings_ls" | cut -c1-10)
  settings_uid=$(echo "$settings_ls" | awk '{ print $3 }')
  settings_why=""
  case "$settings_mode" in ?????w*|????????w*) settings_why="other users can write to it" ;; esac
  [ "$settings_uid" = "${settings_owner%:*}" ] || settings_why="it does not belong to root"
  [ -n "$settings_why" ] || return 0
  die "$1 is not safe to use: $settings_why (it is $settings_mode, owner $settings_uid). Nothing was changed.
    Read the file first, above all ALEPHGRID_DATA_DIR and ALEPHGRID_BACKUP_DIR, and correct what is not yours. Then:
      sudo chown root:root '$1' && sudo chmod 600 '$1'
    and run this script again."
}

# Take FILE from other users, when they could read it or it is not root's.
settings_close() {
  settings_ls=$($sudo ls -lnLd "$1") || return 1
  settings_mode=$(echo "$settings_ls" | cut -c1-10)
  settings_uid=$(echo "$settings_ls" | awk '{ print $3 }')
  case "$settings_mode" in
    ????------) [ "$settings_uid" != "${settings_owner%:*}" ] || return 0 ;;
  esac
  if [ $dry_run -eq 1 ]; then
    say "would make $1 readable by root only (it is $settings_mode, owner $settings_uid)"
    return 0
  fi
  $sudo chown "$settings_owner" "$1" && $sudo chmod 600 "$1" || return 1
  say "made $1 readable by root only (it was $settings_mode, owner $settings_uid)"
}

# Change the settings in $named in FILE to this run's values, and leave the rest as it is.
settings_update() {
  settings_close "$1" || return 1
  # The "x" keeps the newlines at the end, which $(...) would drop.
  settings_old=$($sudo cat "$1" && echo x) || return 1
  settings_old="${settings_old%x}"
  case "$settings_old" in
    *"
") ;;
    *) settings_old="$settings_old
" ;;
  esac
  settings_new="$settings_old"
  settings_changed=""
  for settings_key in $named; do
    settings_do=set
    case "$settings_key" in
      ALEPHGRID_DATA_DIR) settings_value="$data_dir" ;;
      ALEPHGRID_HOST) settings_value="$host" ;;
      ALEPHGRID_PORT) settings_value="$port" ;;
      ALEPHGRID_AUTH) settings_value="$auth" ;;
      ALEPHGRID_BACKUP_DIR) settings_value="$backup_dir" ;;
      ALEPHGRID_BACKUP_KEEP) settings_value="$backup_keep" ;;
      # As in a first install, "off" and an empty address mean: no such line.
      ALEPHGRID_BACKUP_EVERY) settings_value="$backup_every"; [ "$backup_every" != off ] || settings_do=unset ;;
      ALEPHGRID_PUBLIC_URL) settings_value="$public_url"; [ -n "$public_url" ] || settings_do=unset ;;
      *) return 1 ;;
    esac
    settings_next=$(printf '%s' "$settings_new" | settings_awk $settings_do "$settings_key" "$settings_value" && echo x) || return 1
    settings_next="${settings_next%x}"
    [ "$settings_next" = "$settings_new" ] || settings_changed="$settings_changed $settings_key"
    settings_new="$settings_next"
  done
  # Names only: the values in this file can be secrets.
  if [ -z "$settings_changed" ]; then
    say "${dry:-}kept the settings in $1; none changed"
    return 0
  fi
  if [ $dry_run -eq 0 ]; then printf '%s' "$settings_new" | settings_write "$1" || return 1; fi
  say "${dry:-}kept the settings in $1; changed only:$settings_changed"
}

# For the settings this run does not name, use what FILE says: the unit and the messages below
# must fit the settings the service starts with.
settings_load() {
  settings_old=$($sudo cat "$1") || return 1
  for settings_key in DATA_DIR BACKUP_DIR HOST PORT AUTH PUBLIC_URL; do
    case " $named " in *" ALEPHGRID_$settings_key "*) continue ;; esac
    settings_value=$(printf '%s\n' "$settings_old" | settings_awk get "ALEPHGRID_$settings_key") || return 1
    case "$settings_key" in
      DATA_DIR) data_dir="$settings_value" ;;
      BACKUP_DIR) backup_dir="$settings_value" ;;
      HOST) host="${settings_value:-$host}" ;;
      PORT) port="${settings_value:-$port}" ;;
      AUTH) auth="${settings_value:-local}" ;;   # the server's own default
      PUBLIC_URL) public_url="$settings_value" ;;
    esac
  done
}

# tools/test-install-settings.sh reads the functions above and stops here. The line is for a real
# run that has the variable by accident.
if [ -n "${ALEPHGRID_INSTALL_FUNCTIONS_ONLY:-}" ]; then
  echo "install.sh: ALEPHGRID_INSTALL_FUNCTIONS_ONLY is set (it is for tests), so nothing was installed" >&2
  return 0 2>/dev/null || exit 0
fi

while [ $# -gt 0 ]; do
  case "$1" in
    --version) version="$2"; shift 2 ;;
    --base-url) base_url="$2"; shift 2 ;;
    --archive) archive="$2"; shift 2 ;;
    --prefix) prefix="$2"; shift 2 ;;
    --data-dir) data_dir="$2"; [ -z "$2" ] || named="$named ALEPHGRID_DATA_DIR"; shift 2 ;;
    --backup-dir) backup_dir="$2"; [ -z "$2" ] || named="$named ALEPHGRID_BACKUP_DIR"; shift 2 ;;
    --backup-every) backup_every="$2"; named="$named ALEPHGRID_BACKUP_EVERY"; shift 2 ;;
    --backup-keep) backup_keep="$2"; named="$named ALEPHGRID_BACKUP_KEEP"; shift 2 ;;
    --host) host="$2"; named="$named ALEPHGRID_HOST"; shift 2 ;;
    --port) port="$2"; named="$named ALEPHGRID_PORT"; shift 2 ;;
    --auth) auth="$2"; [ -z "$2" ] || named="$named ALEPHGRID_AUTH"; shift 2 ;;
    --public-url) public_url="$2"; named="$named ALEPHGRID_PUBLIC_URL"; shift 2 ;;
    --user) service_user="$2"; shift 2 ;;
    --no-service) service=0; shift ;;
    --dry-run) dry_run=1; dry="(dry run, nothing changed) "; shift ;;
    -h|--help) usage; exit 0 ;;
    *) die "unknown option $1 (see --help)" ;;
  esac
done

[ -n "$version" ] || die "say which release to install: --version X.Y.Z"
version="${version#v}"
case "$version" in *[!0-9A-Za-z.+-]*) die "not a version: $version" ;; esac
case "$port" in ''|*[!0-9]*) die "not a port: $port" ;; esac
case "$backup_keep" in ''|*[!0-9]*) die "--backup-keep takes a number" ;; esac

# ------------------------------------------------------------------ this machine

os=$(uname -s)
arch=$(uname -m)
case "$arch" in
  x86_64|amd64) cpu=x86_64 ;;
  aarch64|arm64) cpu=aarch64 ;;
  *) die "no release for the CPU $arch (Linux and macOS on x86_64 or arm64)" ;;
esac
case "$os" in
  Linux) target="$cpu-unknown-linux-gnu"; kind=linux ;;
  Darwin) target="$cpu-apple-darwin"; kind=macos ;;
  *) die "no release for $os; use Docker (docs/OPERATIONS.md, \"Docker\")" ;;
esac
[ -n "$auth" ] || { [ "$kind" = linux ] && auth=accounts || auth=local; }
case "$auth" in accounts|local) ;; *) die "--auth is accounts or local" ;; esac
check_auth() {
  if [ "$auth" = local ] && [ "$host" != 127.0.0.1 ] && [ "$host" != localhost ]; then
    die "--auth local serves this machine only; use --auth accounts with --host $host"
  fi
}
check_auth

name="alephgrid-$version-$target"
[ -n "$base_url" ] || base_url="https://github.com/alephgrid/alephgrid/releases/download/v$version"
base_url="${base_url%/}"

if [ "$(id -u)" -ne 0 ]; then
  if [ "$kind" = linux ] && [ $service -eq 1 ]; then
    command -v sudo >/dev/null 2>&1 || die "run as root, or install sudo (the service needs system files)"
    sudo="sudo"
  fi
fi
if [ -z "$prefix" ]; then
  if [ "$kind" = macos ] && [ "$(id -u)" -ne 0 ] && [ ! -w /usr/local/bin ]; then prefix="$HOME/.local"; else prefix=/usr/local; fi
fi
if [ "$(id -u)" -ne 0 ] && [ -z "$sudo" ] && ! { { [ $dry_run -eq 1 ] || mkdir -p "$prefix/bin" 2>/dev/null; } && [ -w "$prefix/bin" ]; }; then
  command -v sudo >/dev/null 2>&1 && sudo="sudo" || die "$prefix/bin is not writable; pass --prefix"
fi

run() {
  if [ $dry_run -eq 1 ]; then echo "    would run: $*"; else "$@"; fi
}

# Write stdin to a file (as root when needed).
put() {
  if [ $dry_run -eq 1 ]; then
    echo "    would write $1:"
    sed 's/^/      | /'
  else
    $sudo mkdir -p "$(dirname "$1")"
    $sudo tee "$1" >/dev/null
  fi
}

# An existing settings file is kept: "yes", or "unreadable" for a dry run without the rights to
# read it (a dry run does not ask for a password). An empty file has nothing to keep.
keep=no
if [ "$kind" = linux ] && [ $service -eq 1 ]; then
  if [ $dry_run -eq 0 ]; then
    # First see that sudo works: a refused password must not look like "no settings file".
    $sudo true || die "could not become root"
    if $sudo test -s "$settings"; then keep=yes; fi
  elif [ -r "$settings" ] && [ -s "$settings" ]; then keep=yes
  elif [ -s "$settings" ] || { [ -d "$(dirname "$settings")" ] && [ ! -x "$(dirname "$settings")" ]; }; then keep=unreadable
  fi
fi
# Before anything in the file is used. A dry run looks without sudo, which could ask for a password.
if [ "$kind" = linux ] && [ $service -eq 1 ] && [ $keep != unreadable ]; then
  sudo_kept="$sudo"; [ $dry_run -eq 0 ] || sudo=""
  settings_check_link "$settings"
  [ $keep = no ] || settings_check "$settings"
  sudo="$sudo_kept"
fi
if [ $keep = yes ]; then
  settings_load "$settings" || die "could not read $settings"
  # A new --auth or --host must also fit the one that is kept.
  case "$named" in *ALEPHGRID_AUTH*|*ALEPHGRID_HOST*) check_auth ;; esac
fi

fetch() {
  if command -v curl >/dev/null 2>&1; then curl -fsSL --proto '=https,http' --retry 3 -o "$2" "$1"
  elif command -v wget >/dev/null 2>&1; then wget -q -O "$2" "$1"
  else die "needs curl or wget"; fi
}

sha256() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | cut -d' ' -f1
  elif command -v shasum >/dev/null 2>&1; then shasum -a 256 "$1" | cut -d' ' -f1
  else die "needs sha256sum or shasum to check the download"; fi
}

# ------------------------------------------------------------------ download and check

work=$(mktemp -d 2>/dev/null || mktemp -d -t alephgrid)
trap 'rm -rf "$work"' EXIT INT TERM

if [ $dry_run -eq 1 ]; then
  say "would download $base_url/$name.tar.gz and its SHA-256, and check it"
else
  if [ -n "$archive" ]; then
    [ -f "$archive" ] || die "no archive at $archive"
    say "using $archive"
    cp "$archive" "$work/$name.tar.gz"
    if [ -f "$archive.sha256" ]; then cp "$archive.sha256" "$work/$name.tar.gz.sha256"
    elif [ -f "$(dirname "$archive")/SHA256SUMS" ]; then grep " $name.tar.gz\$" "$(dirname "$archive")/SHA256SUMS" > "$work/$name.tar.gz.sha256" || true
    fi
  else
    say "downloading $base_url/$name.tar.gz"
    fetch "$base_url/$name.tar.gz" "$work/$name.tar.gz" || die "could not download $base_url/$name.tar.gz (is $version released for $target?)"
    if ! fetch "$base_url/$name.tar.gz.sha256" "$work/$name.tar.gz.sha256" 2>/dev/null; then
      fetch "$base_url/SHA256SUMS" "$work/SHA256SUMS" || die "the release has no checksum ($name.tar.gz.sha256 or SHA256SUMS)"
      grep " \*\{0,1\}$name.tar.gz\$" "$work/SHA256SUMS" > "$work/$name.tar.gz.sha256" || true
    fi
  fi
  expected=$(cut -d' ' -f1 "$work/$name.tar.gz.sha256" 2>/dev/null | head -n 1)
  [ -n "$expected" ] || die "no checksum for $name.tar.gz: refusing to install an unchecked file"
  actual=$(sha256 "$work/$name.tar.gz")
  [ "$expected" = "$actual" ] || die "checksum mismatch for $name.tar.gz: expected $expected, got $actual. Nothing was installed."
  say "checksum ok ($actual)"
  tar -xzf "$work/$name.tar.gz" -C "$work"
  bin="$work/$name/alephgrid"
  [ -f "$bin" ] || die "the archive has no $name/alephgrid"
  chmod 755 "$bin"
  [ "$kind" = macos ] && xattr -d com.apple.quarantine "$bin" 2>/dev/null || true
  reported=$("$bin" --version 2>/dev/null || true)
  [ "$reported" = "alephgrid $version" ] || die "the binary reports \"$reported\", expected \"alephgrid $version\""
fi

say "installing $prefix/bin/alephgrid"
if [ $dry_run -eq 0 ]; then
  $sudo mkdir -p "$prefix/bin"
  $sudo install -m 755 "$bin" "$prefix/bin/alephgrid.new" 2>/dev/null || { $sudo cp "$bin" "$prefix/bin/alephgrid.new"; $sudo chmod 755 "$prefix/bin/alephgrid.new"; }
  $sudo mv -f "$prefix/bin/alephgrid.new" "$prefix/bin/alephgrid"
  for f in LICENSE NOTICE THIRD-PARTY-NOTICES.md; do
    [ -f "$work/$name/$f" ] && { $sudo mkdir -p "$prefix/share/doc/alephgrid"; $sudo cp "$work/$name/$f" "$prefix/share/doc/alephgrid/"; }
  done
fi

if [ $service -eq 0 ]; then
  say "installed. Run: $prefix/bin/alephgrid --data-dir ./alephgrid-data"
  exit 0
fi

shown_host="$host"; [ "$host" = 0.0.0.0 ] && shown_host=localhost
url="${public_url:-http://$shown_host:$port}"
every_line=""
[ "$backup_every" = off ] || every_line="ALEPHGRID_BACKUP_EVERY=$backup_every"

# ------------------------------------------------------------------ Linux: systemd

if [ "$kind" = linux ]; then
  command -v systemctl >/dev/null 2>&1 || die "no systemd here; use --no-service and run it yourself, or Docker"
  [ -n "$data_dir" ] || data_dir=/var/lib/alephgrid
  [ -n "$backup_dir" ] || backup_dir="${data_dir%/}-backups"
  if ! id "$service_user" >/dev/null 2>&1; then
    say "creating the system user $service_user"
    run $sudo useradd --system --home-dir "$data_dir" --no-create-home --shell /usr/sbin/nologin "$service_user"
  fi
  folder_warned=""
  service_uid=$(id -u "$service_user" 2>/dev/null) || service_uid=""   # a dry run made no user
  for folder in "$data_dir" "$backup_dir"; do
    # With kept settings, a folder that exists is the administrator's: it may be a shared mount.
    if [ $keep != no ] && { if [ $dry_run -eq 1 ]; then test -d "$folder"; else $sudo test -d "$folder"; fi; }; then
      say "${dry:-}left the owner and mode of $folder as they are ($service_user must be able to write there)"
      if [ $dry_run -eq 1 ]; then folder_ls=$(ls -lnLd "$folder"); else folder_ls=$($sudo ls -lnLd "$folder"); fi
      folder_uid=$(echo "$folder_ls" | awk '{ print $3 }')
      if [ -n "$service_uid" ] && [ -n "$folder_uid" ] && [ "$folder_uid" != "$service_uid" ]; then
        folder_warned=1
        echo "WARNING: $folder belongs to user $folder_uid, not to $service_user. If $service_user cannot write there, the service does not work. To give it the folder:" >&2
        echo "      sudo chown $service_user: '$folder'" >&2
      fi
      continue
    fi
    run $sudo mkdir -p "$folder"
    run $sudo chown "$service_user:" "$folder"
    run $sudo chmod 750 "$folder"
  done
  if [ $keep = yes ]; then
    settings_update "$settings" || die "could not update $settings"
  elif [ $keep = unreadable ]; then
    say "would keep the settings in $settings and change only:${named:- none}"
    echo "    This user cannot read that file, so the steps here show the defaults. Run as root to see yours."
  else
    say "writing $settings (only root can read it)"
    if [ $dry_run -eq 1 ]; then write=put; else write=settings_write; fi
    $write "$settings" <<EOF
# Alephgrid's settings (every flag has an ALEPHGRID_* variable: alephgrid --help).
# Change them, then: sudo systemctl restart alephgrid
ALEPHGRID_DATA_DIR=$data_dir
ALEPHGRID_HOST=$host
ALEPHGRID_PORT=$port
ALEPHGRID_AUTH=$auth
${public_url:+ALEPHGRID_PUBLIC_URL=$public_url}
ALEPHGRID_BACKUP_DIR=$backup_dir
$every_line
ALEPHGRID_BACKUP_KEEP=$backup_keep
ALEPHGRID_NO_BROWSER=true
ALEPHGRID_LOG_FORMAT=json
EOF
  fi
  say "writing /etc/systemd/system/alephgrid.service"
  put /etc/systemd/system/alephgrid.service <<EOF
[Unit]
Description=Alephgrid
Documentation=https://alephgrid.dev
After=network-online.target
Wants=network-online.target

[Service]
User=$service_user
EnvironmentFile=$settings
ExecStart=$prefix/bin/alephgrid
Restart=on-failure
RestartSec=5
# Running work gets --shutdown-grace (30 s) to finish on stop.
TimeoutStopSec=90
LimitNOFILE=65536
NoNewPrivileges=true
ProtectSystem=strict
ProtectHome=true
PrivateTmp=true
PrivateDevices=true
ReadWritePaths=$data_dir $backup_dir

[Install]
WantedBy=multi-user.target
EOF
  run $sudo systemctl daemon-reload
  run $sudo systemctl enable alephgrid
  # restart, not "enable --now": a service that is already running must load the new version.
  run $sudo systemctl restart alephgrid
  say "${dry:-}Alephgrid is running at $url"
  [ -z "$folder_warned" ] || echo "    See the warning above about a folder of another user, and check: systemctl status alephgrid"
  if [ "$auth" = accounts ]; then
    echo "    First start: open $url/setup with the one-time code from:"
    echo "      sudo journalctl -u alephgrid | grep -i 'setup code'"
  fi
  echo "    Logs: journalctl -u alephgrid -f · settings: $settings"
  echo "    Backups: $backup_dir (check them: alephgrid backup verify $backup_dir)"
  [ "$host" = 127.0.0.1 ] && echo "    It listens on this machine only; put a TLS proxy in front (docs/OPERATIONS.md) or pass --host 0.0.0.0."
  exit 0
fi

# ------------------------------------------------------------------ macOS: launchd

support="$HOME/Library/Application Support/Alephgrid"
[ -n "$data_dir" ] || data_dir="$support/data"
[ -n "$backup_dir" ] || backup_dir="$support/backups"
logs="$HOME/Library/Logs/Alephgrid"
label=dev.alephgrid.server
plist="$HOME/Library/LaunchAgents/$label.plist"
run mkdir -p "$data_dir" "$backup_dir" "$logs" "$HOME/Library/LaunchAgents"
xml() { printf '%s' "$1" | sed 's/&/\&amp;/g; s/</\&lt;/g; s/>/\&gt;/g'; }
env_entries="    <key>ALEPHGRID_DATA_DIR</key><string>$(xml "$data_dir")</string>
    <key>ALEPHGRID_HOST</key><string>$(xml "$host")</string>
    <key>ALEPHGRID_PORT</key><string>$port</string>
    <key>ALEPHGRID_AUTH</key><string>$auth</string>
    <key>ALEPHGRID_BACKUP_DIR</key><string>$(xml "$backup_dir")</string>
    <key>ALEPHGRID_BACKUP_KEEP</key><string>$backup_keep</string>
    <key>ALEPHGRID_NO_BROWSER</key><string>true</string>"
[ "$backup_every" = off ] || env_entries="$env_entries
    <key>ALEPHGRID_BACKUP_EVERY</key><string>$(xml "$backup_every")</string>"
[ -z "$public_url" ] || env_entries="$env_entries
    <key>ALEPHGRID_PUBLIC_URL</key><string>$(xml "$public_url")</string>"
say "writing $plist"
put "$plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>$label</string>
  <key>ProgramArguments</key>
  <array><string>$(xml "$prefix/bin/alephgrid")</string></array>
  <key>EnvironmentVariables</key>
  <dict>
$env_entries
  </dict>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>
  <key>ExitTimeOut</key><integer>90</integer>
  <key>StandardOutPath</key><string>$(xml "$logs/alephgrid.log")</string>
  <key>StandardErrorPath</key><string>$(xml "$logs/alephgrid.log")</string>
</dict>
</plist>
EOF
run launchctl bootout "gui/$(id -u)/$label" 2>/dev/null || true
run launchctl bootstrap "gui/$(id -u)" "$plist"
say "${dry:-}Alephgrid is running at $url"
if [ "$auth" = local ]; then
  echo "    To make changes, open it with: $prefix/bin/alephgrid open --data-dir \"$data_dir\""
else
  echo "    First start: open $url/setup with the one-time code from $logs/alephgrid.log"
fi
echo "    Logs: $logs/alephgrid.log · stop: launchctl bootout gui/$(id -u)/$label"
echo "    Backups: $backup_dir (check them: alephgrid backup verify \"$backup_dir\")"
