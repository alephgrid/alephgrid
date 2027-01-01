#!/usr/bin/env bash
# Write the winget and Scoop packages of a published release (docs/RELEASING.md, "winget and Scoop"):
#
#   tools/release/windows_packages.sh VERSION SHA256SUMS [OUT]
#
# SHA256SUMS is the release's checksum file. OUT is `packaging` unless given. It writes
#   OUT/winget/manifests/a/Alephgrid/Alephgrid/VERSION/   three files, for Microsoft's winget-pkgs;
#                                                         the folder of an earlier version goes
#   OUT/scoop/alephgrid.json                              for a Scoop bucket
# Both install the release's own zip, so nothing is built. Stable versions (X.Y.Z) only.
set -euo pipefail

usage="usage: tools/release/windows_packages.sh VERSION SHA256SUMS [OUT]"
version=${1:?$usage} sums=${2:?$usage} out=${3:-packaging}
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "not a stable version (X.Y.Z): $version" >&2; exit 1; }
[ -f "$sums" ] || { echo "no checksum file at $sums" >&2; exit 1; }

name="alephgrid-$version-x86_64-pc-windows-msvc"
# The zip's SHA-256, listed exactly once.
hash=$(awk -v n="$name.zip" 'NF == 2 && ($2 == n || $2 == "*" n) { print $1 }' "$sums")
[[ $hash =~ ^[0-9a-f]{64}$ ]] || { echo "$sums has no single SHA-256 for $name.zip" >&2; exit 1; }

repo="https://github.com/alephgrid/alephgrid"
tagline="An open-source spreadsheet for big data that your AI agents can work in too"
id=Alephgrid.Alephgrid
schema=1.28.0   # the one that winget-pkgs asks for in its pull request form

winget="$out/winget/manifests"
dir="$winget/a/Alephgrid/Alephgrid/$version"
rm -rf "$winget"
mkdir -p "$dir" "$out/scoop"
head() { # kind: the first lines of a winget file
  echo "# Written by tools/release/windows_packages.sh in $repo"
  echo "# yaml-language-server: \$schema=https://aka.ms/winget-manifest.$1.$schema.schema.json"
  echo
  echo "PackageIdentifier: $id"
  echo "PackageVersion: $version"
}

{ head version; cat <<YAML
DefaultLocale: en-US
ManifestType: version
ManifestVersion: $schema
YAML
} > "$dir/$id.yaml"

{ head installer; cat <<YAML
InstallerType: zip
NestedInstallerType: portable
NestedInstallerFiles:
- RelativeFilePath: $name\\alephgrid.exe
  PortableCommandAlias: alephgrid
Commands:
- alephgrid
Installers:
- Architecture: x64
  InstallerUrl: $repo/releases/download/v$version/$name.zip
  InstallerSha256: $(tr a-f A-F <<<"$hash")
ManifestType: installer
ManifestVersion: $schema
YAML
} > "$dir/$id.installer.yaml"

{ head defaultLocale; cat <<YAML
PackageLocale: en-US
Publisher: Alephgrid
PublisherUrl: https://alephgrid.dev
PublisherSupportUrl: $repo/issues
PackageName: Alephgrid
PackageUrl: https://alephgrid.dev
License: Apache-2.0
LicenseUrl: $repo/blob/v$version/LICENSE
Copyright: Copyright 2026 The Alephgrid contributors
ShortDescription: $tagline
Description: |-
  It runs on your computer, as one program. Your workbooks are files there.
  Open a CSV, Parquet, Arrow, JSON or XLSX file, or connect to Postgres. Formulas can read a whole
  column by name. Any MCP client can read a workbook, fill cells, add columns and make charts.
Moniker: alephgrid
Tags:
- ai-agents
- csv
- formulas
- mcp
- parquet
- postgres
- spreadsheet
- xlsx
ReleaseNotesUrl: $repo/releases/tag/v$version
InstallationNotes: |-
  Start it with: alephgrid
  It keeps workbooks in the folder alephgrid-data, inside the folder you start it from.
  To find the same workbooks every time, name one folder: alephgrid --data-dir "\$HOME\\alephgrid-data"
Documentations:
- DocumentLabel: Alephgrid on Windows
  DocumentUrl: $repo/blob/v$version/docs/OPERATIONS.md#windows
ManifestType: defaultLocale
ManifestVersion: $schema
YAML
} > "$dir/$id.locale.en-US.yaml"

# persist: a person can start the program inside Scoop's own folder, and Scoop deletes that folder. With
# this line the workbooks made there are in Scoop's folder persist, which stays.
# \$version and \$baseurl below are Scoop's own words: with them a bucket can follow new releases.
cat > "$out/scoop/alephgrid.json" <<JSON
{
    "##": "Written by tools/release/windows_packages.sh in $repo. Change it there.",
    "version": "$version",
    "description": "$tagline.",
    "homepage": "https://alephgrid.dev",
    "license": "Apache-2.0",
    "notes": [
        "Alephgrid keeps workbooks in the folder alephgrid-data, inside the folder you start it from.",
        "To find the same workbooks every time, name one folder:",
        "  alephgrid --data-dir \"\$HOME\\\\alephgrid-data\""
    ],
    "architecture": {
        "64bit": {
            "url": "$repo/releases/download/v$version/$name.zip",
            "hash": "$hash",
            "extract_dir": "$name"
        }
    },
    "bin": "alephgrid.exe",
    "persist": "alephgrid-data",
    "checkver": {
        "github": "$repo"
    },
    "autoupdate": {
        "architecture": {
            "64bit": {
                "url": "$repo/releases/download/v\$version/alephgrid-\$version-x86_64-pc-windows-msvc.zip",
                "extract_dir": "alephgrid-\$version-x86_64-pc-windows-msvc"
            }
        },
        "hash": {
            "url": "\$baseurl/SHA256SUMS"
        }
    }
}
JSON
echo "wrote $dir and $out/scoop/alephgrid.json"
