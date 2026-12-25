#!/usr/bin/env bash
# Check a release's artifacts against the tagged source before the draft release is made
# (docs/RELEASING.md). Run from the repository root:
#
#   tools/release/verify.sh VERSION DIST [TARGET...]   (default: every release target)
#
# Fails unless DIST holds, for every release target, alephgrid-VERSION-TARGET.tar.gz
# (.zip for Windows) with a matching .sha256, holding exactly the binary, LICENSE, NOTICE,
# THIRD-PARTY-NOTICES.md, README.md and CHANGELOG.md in a folder of the same name, with the notices and licence
# identical to this checkout's; a CycloneDX SBOM (.cdx.json, with a matching .sha256) for
# every target and for the web bundle; and, on Linux x86_64, the x86_64 binary reports
# VERSION.
set -euo pipefail

version=${1:?usage: tools/release/verify.sh VERSION DIST} dist=${2:?usage: tools/release/verify.sh VERSION DIST}
shift 2
targets=${*:-x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu aarch64-apple-darwin x86_64-apple-darwin x86_64-pc-windows-msvc}
repo=$(pwd)
fail() { echo "release check failed: $*" >&2; exit 1; }
digest() { if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi | awk '{print $1}'; }
checksum() { # file: its .sha256 names it and matches
  [ -f "$1" ] || fail "missing $1"
  [ -f "$1.sha256" ] || fail "missing $1.sha256"
  local want named
  read -r want named < "$1.sha256"
  [ "$named" = "$1" ] || fail "$1.sha256 names \"$named\""
  [ "$(digest "$1")" = "$want" ] || fail "$1 does not match $1.sha256"
}

cd "$dist"
for t in $targets; do
  name="alephgrid-$version-$t"
  case "$t" in
    *-windows-*) exe=alephgrid.exe archive="$name.zip"; list() { unzip -Z1 "$archive"; }; print() { unzip -p "$archive" "$1"; } ;;
    *) exe=alephgrid archive="$name.tar.gz"; list() { tar -tzf "$archive"; }; print() { tar -xzOf "$archive" "$1"; } ;;
  esac
  checksum "$archive"
  expected=$(printf '%s\n' "$exe" CHANGELOG.md LICENSE NOTICE README.md THIRD-PARTY-NOTICES.md | LC_ALL=C sort)
  found=$(list | sed -e "s|^$name/||" -e '/^$/d' | LC_ALL=C sort)
  [ "$found" = "$expected" ] || fail "$archive holds: $(echo $found) (expected: $(echo $expected))"
  for f in LICENSE NOTICE THIRD-PARTY-NOTICES.md; do
    print "$name/$f" | cmp -s - "$repo/$f" || fail "$archive: $f differs from the tagged source"
  done
  echo "ok  $archive"
done

for t in $targets web; do
  sbom="alephgrid-$version-$t.cdx.json"
  checksum "$sbom"
  node -e 'const b = JSON.parse(require("fs").readFileSync(process.argv[1], "utf8"));
    if (b.bomFormat !== "CycloneDX" || !Array.isArray(b.components) || b.components.length === 0) { console.error(process.argv[1] + " is not a CycloneDX SBOM with components"); process.exit(1); }' "$sbom" \
    || fail "$sbom"
  echo "ok  $sbom"
done

if [ "$(uname -s)-$(uname -m)" = "Linux-x86_64" ] && [ -f "alephgrid-$version-x86_64-unknown-linux-gnu.tar.gz" ]; then
  work=$(mktemp -d)
  tar -xzf "alephgrid-$version-x86_64-unknown-linux-gnu.tar.gz" -C "$work"
  reported=$("$work/alephgrid-$version-x86_64-unknown-linux-gnu/alephgrid" --version)
  rm -rf "$work"
  [ "$reported" = "alephgrid $version" ] || fail "the x86_64 Linux binary reports \"$reported\""
  echo "ok  the x86_64 Linux binary reports $version"
else
  echo "--  the version is checked here only for the Linux x86_64 binary, on Linux x86_64"
fi
echo "release artifacts for $version verified"
