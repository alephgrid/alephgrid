#!/usr/bin/env python3
"""Every browser spec file runs on exactly one machine (docs/CI.md).

    python3 tools/e2e_shares.py list                    the spec files, for `circleci tests run`
    python3 tools/e2e_shares.py run DIR COMMAND...      run COMMAND on the files named on stdin
    python3 tools/e2e_shares.py check DIR JUNIT_XML     the files given to this machine all ran
    python3 tools/e2e_shares.py compare DIR BROWSER...  the machines ran every file, each once

A file is named by its path below web/e2e (`journey.spec.ts`). Playwright writes the same name as
`classname` in its JUnit report, so CircleCI finds the times of the last runs under it.

`run` keeps this machine's files in DIR/<browser>-<machine>.json, and `check` adds their minutes.
`compare` runs in a job after all machines, against the files of the checkout.

Standard library only.
"""
import collections
import json
import os
import pathlib
import re
import subprocess
import sys
import xml.etree.ElementTree as ET

from test_shares import finish, run_problems, share_problems

SPECS = pathlib.Path(__file__).resolve().parent.parent / "web/e2e"
# What Playwright takes for a test file when its configuration names no pattern.
TEST_FILE = re.compile(r"\.(spec|test)\.[cm]?[jt]sx?$")


def spec_files(folder=SPECS):
    files = sorted(p.relative_to(folder).as_posix() for p in folder.rglob("*") if TEST_FILE.search(p.name))
    if not files:
        sys.exit(f"no spec files in {folder}")
    for f in files:
        if re.search(r"\s", f):
            sys.exit(f"a spec file's name must not hold a space: {f!r}")
    return files


def only(file):
    """The argument that makes Playwright run this file and no other: it takes regular expressions,
    and `table.spec.ts` alone would also match `pivottable.spec.ts`."""
    return "/e2e/" + re.escape(file) + "$"


def record():
    return f"{os.environ['E2E_BROWSER']}-{os.environ['CIRCLE_NODE_INDEX']}.json"


def where():
    return f"machine {int(os.environ['CIRCLE_NODE_INDEX']) + 1} of {os.environ['CIRCLE_NODE_TOTAL']}"


def run(folder, command, given):
    print(f"{where()}: {len(given)} of {len(spec_files())} spec files")
    for f in given:
        print(f"  {f}")
    sys.stdout.flush()
    if not given:
        sys.exit("this machine was given no spec file")
    unknown = sorted(set(given) - set(spec_files()))
    if unknown:
        sys.exit(f"not spec files: {' '.join(unknown)}")
    folder.mkdir(parents=True, exist_ok=True)
    (folder / record()).write_text(json.dumps({"machines": int(os.environ["CIRCLE_NODE_TOTAL"]), "files": given}))
    sys.exit(subprocess.run([*command, *map(only, given)]).returncode)


def minutes_by_file(junit):
    """Minutes of each file that ran at least one test."""
    times = collections.defaultdict(float)
    for case in ET.parse(junit).getroot().iter("testcase"):
        times[case.get("classname")] += float(case.get("time") or 0) / 60
    return dict(times)


def check(folder, junit):
    path = folder / record()
    if not path.is_file():
        sys.exit(f"{where()} was given no spec file, or did not start its tests")
    share, times = json.loads(path.read_text()), minutes_by_file(junit)
    for f, t in sorted(times.items(), key=lambda x: -x[1]):
        print(f"{t:6.1f} min  {f}")
    print(f"{sum(times.values()):6.1f} min  {where()}, {len(times)} files")
    share["minutes"] = sum(times.values())
    path.write_text(json.dumps(share))
    finish(run_problems({("web/e2e", f) for f in share["files"]}, [("web/e2e", f) for f in times]))


def compare(folder, browsers):
    everything, problems = spec_files(), []
    for browser in browsers:
        shares = [json.loads(p.read_text()) for p in sorted(folder.glob(f"{browser}-*.json"))]
        minutes = ", ".join(f"{s['minutes']:.1f}" for s in shares)
        print(f"{browser}: {len(everything)} spec files; {len(shares)} machines, minutes of tests on each: {minutes}")
        if not shares or any(s["machines"] != len(shares) for s in shares):
            problems.append(f"{browser}: there are not as many shares as machines")
        problems += share_problems({(browser, f) for f in everything}, [[(browser, f) for f in s["files"]] for s in shares])
    finish(problems)


if __name__ == "__main__":
    a = sys.argv[1:]
    if a == ["list"]:
        print("\n".join(spec_files()))
    elif len(a) >= 3 and a[0] == "run":
        run(pathlib.Path(a[1]), a[2:], sys.stdin.read().split())
    elif len(a) == 3 and a[0] == "check":
        check(pathlib.Path(a[1]), a[2])
    elif len(a) >= 3 and a[0] == "compare":
        compare(pathlib.Path(a[1]), a[2:])
    else:
        sys.exit(__doc__)
