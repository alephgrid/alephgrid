"""Check the winget and Scoop files against the official schemas and the released zip, without
installing anything (the jobs of `tools/ci.sh windows-packages-check`).

    python tools/release/windows_packages_schema.py [PACKAGING]

It reads the schemas from the repositories of winget and Scoop, and the zip from the address in the
files. It needs PyYAML and jsonschema. It does not prove that an install works.
"""
import hashlib
import io
import json
import pathlib
import sys
import urllib.request
import zipfile

import jsonschema
import yaml

WINGET = "https://raw.githubusercontent.com/microsoft/winget-cli/master/schemas/JSON/manifests/v{0}/manifest.{1}.{0}.json"
SCOOP = "https://raw.githubusercontent.com/ScoopInstaller/Scoop/master/schema.json"


def fetch(url):
    with urllib.request.urlopen(url, timeout=120) as reply:
        return reply.read()


def check(ok, what):
    print("ok  " if ok else "FAILED  ", what, sep="")
    if not ok:
        sys.exit(1)


def valid(data, url, what):
    schema = json.loads(fetch(url))
    errors = list(jsonschema.validators.validator_for(schema)(schema).iter_errors(data))
    for e in errors:
        print(f"  {'/'.join(map(str, e.absolute_path))}: {e.message}")
    check(not errors, f"{what} matches {url}")


def main(packaging):
    winget = {}
    files = sorted(packaging.glob("winget/manifests/a/Alephgrid/Alephgrid/*/*.yaml"))
    for path in files:
        # Every value as text: the schemas want text where YAML would see a number or a date.
        data = yaml.load(path.read_text(encoding="utf-8"), Loader=yaml.BaseLoader)
        valid(data, WINGET.format(data["ManifestVersion"], data["ManifestType"]), path.name)
        winget[data["ManifestType"]] = data
        check(path.parent.name == data["PackageVersion"], f"{path.name} is in the folder of its version")
    check(len(files) == 3 and set(winget) == {"version", "installer", "defaultLocale"}, "three winget files, of one version")
    check(len({(d["PackageIdentifier"], d["PackageVersion"], d["ManifestVersion"]) for d in winget.values()}) == 1,
          "they name the same package, version and schema")

    scoop = json.loads((packaging / "scoop/alephgrid.json").read_text(encoding="utf-8"))
    valid(scoop, SCOOP, "alephgrid.json")

    installer, = winget["installer"]["Installers"]
    bits = scoop["architecture"]["64bit"]
    check(scoop["version"] == winget["installer"]["PackageVersion"] and bits["url"] == installer["InstallerUrl"]
          and bits["hash"] == installer["InstallerSha256"].lower(), "winget and Scoop name the same version, zip and checksum")

    body = fetch(bits["url"])
    check(hashlib.sha256(body).hexdigest() == bits["hash"], f"the zip at {bits['url']} has that checksum")
    inside = zipfile.ZipFile(io.BytesIO(body)).namelist()
    nested, = winget["installer"]["NestedInstallerFiles"]
    check(nested["RelativeFilePath"].replace("\\", "/") in inside, "the zip holds the program that winget looks for")
    check(f"{bits['extract_dir']}/{scoop['bin']}" in inside, "the zip holds the program that Scoop looks for")


main(pathlib.Path(sys.argv[1] if len(sys.argv) > 1 else "packaging"))
