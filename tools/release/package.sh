#!/usr/bin/env bash
# Package one release binary (docs/RELEASING.md):
#
#   tools/release/package.sh VERSION TARGET BINARY OUTDIR
#
# writes OUTDIR/alephgrid-VERSION-TARGET.tar.gz (the binary, LICENSE, NOTICE,
# THIRD-PARTY-NOTICES.md, README.md and CHANGELOG.md in a folder of the same name) and its
# .sha256. For Windows it is a .zip, which Windows opens by itself, and the binary is
# alephgrid.exe; writing it needs Python 3. The binary must report VERSION.
set -euo pipefail

version=$1 target=$2 bin=$3 out=$4
# CROSS=1: built for another CPU than this machine's, so it cannot be run here; the version
# is checked where it can run (the smoke test of a native build of the same commit).
if [ -z "${CROSS:-}" ]; then reported=$("$bin" --version 2>/dev/null || true); else reported="alephgrid $version"; fi
if [ "$reported" != "alephgrid $version" ]; then
  echo "the binary reports \"$reported\", expected \"alephgrid $version\"" >&2
  exit 1
fi

name="alephgrid-$version-$target"
case "$target" in
  *-windows-*) exe=alephgrid.exe archive="$name.zip" ;;
  *) exe=alephgrid archive="$name.tar.gz" ;;
esac
work=$(mktemp -d)
mkdir -p "$work/$name" "$out"
cp "$bin" "$work/$name/$exe"
chmod 755 "$work/$name/$exe"
cp LICENSE NOTICE THIRD-PARTY-NOTICES.md README.md CHANGELOG.md "$work/$name/"
if [ "$exe" = alephgrid.exe ]; then
  python=python3; "$python" -c "" 2>/dev/null || python=python
  "$python" -c 'import shutil, sys; shutil.make_archive(sys.argv[1], "zip", sys.argv[2], sys.argv[3])' "$out/$name" "$work" "$name"
else
  tar -C "$work" -czf "$out/$archive" "$name"
fi
rm -rf "$work"
cd "$out"
# Written here, not by sha256sum: on Windows it puts a "*" before the name.
sum=$(if command -v sha256sum >/dev/null; then sha256sum "$archive"; else shasum -a 256 "$archive"; fi | cut -d' ' -f1)
printf '%s  %s\n' "$sum" "$archive" > "$archive.sha256"
echo "packaged $out/$archive"
