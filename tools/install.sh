#!/bin/sh
# Install Alephgrid as a service on this machine (docs/OPERATIONS.md, "Install").
#
#   sh install.sh --version 0.1.0                       # download, check, install, start
#   sh install.sh --version 0.1.0 --auth accounts --host 0.0.0.0 --public-url https://grid.example.com
#   sh install.sh --version 0.1.0 --archive dist/alephgrid-0.1.0-aarch64-apple-darwin.tar.gz
#   sh install.sh --version 0.1.0 --dry-run              # show what it would do, change nothing
#
# It downloads the release archive for this OS and CPU, checks its SHA-256, installs the
# binary, and runs it as a service: a systemd unit on Linux (as the system user `alephgrid`)
# or a launchd agent on macOS (as you). Scheduled backups are on (every 6 hours, newest 7
# kept). It prints the address to open.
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

while [ $# -gt 0 ]; do
  case "$1" in
    --version) version="$2"; shift 2 ;;
    --base-url) base_url="$2"; shift 2 ;;
    --archive) archive="$2"; shift 2 ;;
    --prefix) prefix="$2"; shift 2 ;;
    --data-dir) data_dir="$2"; shift 2 ;;
    --backup-dir) backup_dir="$2"; shift 2 ;;
    --backup-every) backup_every="$2"; shift 2 ;;
    --backup-keep) backup_keep="$2"; shift 2 ;;
    --host) host="$2"; shift 2 ;;
    --port) port="$2"; shift 2 ;;
    --auth) auth="$2"; shift 2 ;;
    --public-url) public_url="$2"; shift 2 ;;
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
if [ "$auth" = local ] && [ "$host" != 127.0.0.1 ] && [ "$host" != localhost ]; then
  die "--auth local serves this machine only; use --auth accounts with --host $host"
fi

name="alephgrid-$version-$target"
[ -n "$base_url" ] || base_url="https://github.com/alephgrid/alephgrid/releases/download/v$version"
base_url="${base_url%/}"

sudo=""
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
  run $sudo mkdir -p "$data_dir" "$backup_dir"
  run $sudo chown "$service_user:" "$data_dir" "$backup_dir"
  run $sudo chmod 750 "$data_dir" "$backup_dir"
  say "writing /etc/alephgrid/alephgrid.env and /etc/systemd/system/alephgrid.service"
  put /etc/alephgrid/alephgrid.env <<EOF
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
  put /etc/systemd/system/alephgrid.service <<EOF
[Unit]
Description=Alephgrid
Documentation=https://alephgrid.dev
After=network-online.target
Wants=network-online.target

[Service]
User=$service_user
EnvironmentFile=/etc/alephgrid/alephgrid.env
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
  run $sudo systemctl enable --now alephgrid
  say "${dry:-}Alephgrid is running at $url"
  if [ "$auth" = accounts ]; then
    echo "    First start: open $url/setup with the one-time code from:"
    echo "      sudo journalctl -u alephgrid | grep -i 'setup code'"
  fi
  echo "    Logs: journalctl -u alephgrid -f · settings: /etc/alephgrid/alephgrid.env"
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
