#!/usr/bin/env bash
# Install the built Windows files the ways a person does, and use each (the
# `release-windows-install` job in .circleci/config.yml). For Git Bash on Windows, from the
# repository root; it changes the user's PATH and puts it back.
#
#   tools/release/windows_install.sh VERSION DIST
#
# DIST holds the Windows zip and its .sha256. Nothing is published or taken from a release.
set -euo pipefail

version=$1 dist=$2 target=x86_64-pc-windows-msvc
repo=$(pwd)
name="alephgrid-$version-$target"
work=$(mktemp -d)
says() { # command...: it reports the version
  local got; got=$("$@" --version | tr -d '\r')
  [ "$got" = "alephgrid $version" ] || { echo "$* reports \"$got\"" >&2; exit 1; }
}

echo "== npm: the platform package and the launcher, from their files"
node tools/release/npm.mjs "$version" "$dist" "$work/npm" "$target"
for d in cli-win32-x64 alephgrid; do (cd "$work/npm/$d" && npm pack --silent --pack-destination ..); done
mkdir "$work/project"
(
  cd "$work/project"
  npm init -y >/dev/null
  npm install --no-audit --no-fund "../npm/alephgridhq-win32-x64-$version.tgz" "../npm/alephgrid-$version.tgz"
  says npx --no-install alephgrid
  # The launcher itself, not npx: Ctrl-Break would make cmd.exe ask a question.
  python "$repo/tools/windows_smoke.py" node node_modules/alephgrid/bin/alephgrid.js
)

echo "== PyPI: the wheel"
python tools/release/pypi.py "$version" "$dist" "$work/wheels" --target "$target"
python -m venv "$work/venv"
"$work/venv/Scripts/python" -m pip install --quiet --no-index "$work"/wheels/*-win_amd64.whl
says "$work/venv/Scripts/alephgrid"
python tools/windows_smoke.py "$work/venv/Scripts/alephgrid.exe"

echo "== tools/install.ps1, from a file server on this machine"
mkdir "$work/site" "$work/site/bad" "$work/site/none"
cp tools/install.ps1 "$dist/$name.zip" "$dist/$name.zip.sha256" "$work/site/"
cp "$dist/$name.zip" "$work/site/none/"
{ cat "$dist/$name.zip"; printf x; } > "$work/site/bad/$name.zip"
cp "$dist/$name.zip.sha256" "$work/site/bad/"
port=$(( 20000 + RANDOM % 20000 ))
python -m http.server "$port" --bind 127.0.0.1 --directory "$(cygpath -w "$work/site")" >/dev/null 2>&1 &
files=$!
trap 'kill $files 2>/dev/null || true' EXIT
for _ in $(seq 50); do curl -fs "http://127.0.0.1:$port/install.ps1" >/dev/null && break; sleep 0.2; done
SITE="http://127.0.0.1:$port" VERSION="$version" \
  powershell.exe -NoProfile -ExecutionPolicy Bypass -File tools/release/windows_install_test.ps1
echo "every way to install works"
