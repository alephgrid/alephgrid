#!/usr/bin/env python3
"""Every browser test runs exactly once over the machines (docs/CI.md).

    python3 tools/e2e_shares.py list                         the units, for `circleci tests run`
    python3 tools/e2e_shares.py run DIR REPORTS COMMAND...   run COMMAND on the units on stdin
    python3 tools/e2e_shares.py check DIR REPORTS            this machine ran all of its tests
    python3 tools/e2e_shares.py compare DIR BROWSER...       the machines together ran every test

A unit is a spec file, named by its path below web/e2e (`journey.spec.ts`), or a part of a file in
PARTS (`entries.spec.ts:part-1-of-4`). Playwright writes the file's name as `classname` in its JUnit
report; for a part, `run` puts the unit's name there. So CircleCI finds the time of every unit.

`run` first lets Playwright list all tests, and fails unless they are in exactly the files that `list`
finds. It keeps the tests of its own files, and its units, in DIR/<browser>-<machine>.json. `check`
compares that with the reports in the folder REPORTS, fails for a failed test too, and adds what
ran. `compare` runs in a job after all machines, against the files of the checkout.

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

from test_shares import failed, finish, result_problems, share_problems

SPECS = pathlib.Path(__file__).resolve().parent.parent / "web/e2e"
# Files too long for one machine, and in how many parts they run. Only a file whose tests need nothing
# from one another may stand here: each part has its own worker, so `beforeAll` runs once per part.
PARTS = {"entries.spec.ts": 4}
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


def units(files):
    gone = sorted(set(PARTS) - set(files))
    if gone:
        sys.exit(f"PARTS in tools/e2e_shares.py names files that do not exist: {' '.join(gone)}")
    return [u for f in files for u in ([f"{f}:part-{i}-of-{PARTS[f]}" for i in range(1, PARTS[f] + 1)] if f in PARTS else [f])]


def file_of(unit):
    return unit.split(":")[0]


def only(file):
    """The argument that makes Playwright run this file and no other: it takes regular expressions,
    and `table.spec.ts` alone would also match `pivottable.spec.ts`."""
    return "/e2e/" + re.escape(file) + "$"


def record():
    return f"{os.environ['E2E_BROWSER']}-{os.environ['CIRCLE_NODE_INDEX']}.json"


def where():
    return f"machine {int(os.environ['CIRCLE_NODE_INDEX']) + 1} of {os.environ['CIRCLE_NODE_TOTAL']}"


def playwright(command, report, *args, **kwargs):
    env = {**os.environ, "PLAYWRIGHT_JUNIT_OUTPUT_FILE": str(report.resolve())}
    return subprocess.run([*command, *args], env=env, **kwargs)


def run(folder, reports, command, given):
    every = units(spec_files())
    print(f"{where()}: {len(given)} of {len(every)} spec files and parts")
    for u in given:
        print(f"  {u}")
    sys.stdout.flush()
    if not given:
        sys.exit("this machine was given no spec file")
    unknown = sorted(set(given) - set(every))
    if unknown:
        sys.exit(f"not spec files: {' '.join(unknown)}")
    folder.mkdir(parents=True, exist_ok=True)
    reports.mkdir(parents=True, exist_ok=True)

    # All tests, as Playwright finds them with its own configuration. A pattern there (testMatch,
    # testIgnore, projects) that takes other files than `spec_files` does would leave tests out.
    plan = folder / "list.xml"
    listing = playwright(command, plan, "--list", stdout=subprocess.PIPE, universal_newlines=True)
    if listing.returncode:
        print(listing.stdout)
        sys.exit(listing.returncode)
    listed = collections.defaultdict(list)
    for file, name, *_ in cases(plan):
        listed[file].append(name)
    plan.unlink()
    here = set(spec_files())
    problems = [f"Playwright finds no test in {f}" for f in sorted(here - set(listed))]
    problems += [f"Playwright finds tests in {f}, and tools/e2e_shares.py does not know the file" for f in sorted(set(listed) - here)]
    if problems:
        finish(problems)
    # Of these files, parts or not: what must have run in the end.
    files = sorted(set(map(file_of, given)))
    listed = {f: listed[f] for f in files}
    print(f"{sum(map(len, listed.values()))} tests in {len(files)} files")
    sys.stdout.flush()
    (folder / record()).write_text(json.dumps({"machines": int(os.environ["CIRCLE_NODE_TOTAL"]), "units": given, "listed": listed}))

    # Playwright empties its output folder when it starts, so each start has one of its own.
    codes = []
    whole = [u for u in given if u == file_of(u)]
    if whole:
        codes.append(playwright(command, reports / "files.xml", "--output=test-results/files", *map(only, whole)).returncode)
    for unit in given:
        if unit in whole:
            continue
        file, part = unit.split(":")
        i, n = re.fullmatch(r"part-(\d+)-of-(\d+)", part).groups()
        report = reports / f"{file}.{part}.xml"
        # With --fully-parallel a shard is a part of the tests, not of the files. One worker still
        # runs them one after another, in their order.
        codes.append(playwright(command, report, f"--output=test-results/{file}.{part}", "--fully-parallel", "--workers=1",
                                f"--shard={i}/{n}", only(file)).returncode)
        if report.is_file():
            name_unit(report, unit)
    sys.exit(next((c for c in codes if c), 0))


def name_unit(report, unit):
    tree = ET.parse(report)
    for case in tree.getroot().iter("testcase"):
        case.set("classname", unit)
    tree.write(report, encoding="utf-8", xml_declaration=True)


def cases(report):
    return [(c.get("classname"), c.get("name"), float(c.get("time") or 0) / 60, failed(c)) for c in ET.parse(report).getroot().iter("testcase")]


def check(folder, reports):
    path = folder / record()
    if not path.is_file():
        sys.exit(f"{where()} was given no spec file, or did not start its tests")
    share, times, ran = json.loads(path.read_text()), collections.defaultdict(float), []
    bad = []
    for report in sorted(reports.glob("*.xml")):
        for unit, name, minutes, wrong in cases(report):
            times[unit] += minutes
            ran.append((unit, name))
            if wrong:
                bad.append((unit, name))
    for u, t in sorted(times.items(), key=lambda x: -x[1]):
        print(f"{t:6.1f} min  {u} ({sum(unit == u for unit, _ in ran)} tests)")
    print(f"{sum(times.values()):6.1f} min  {where()}, {len(ran)} tests")

    parts = {u: [n for unit, n in ran if unit == u] for u in share["units"] if u != file_of(u)}
    # A whole file: exactly the tests that were listed. A part: some of them; `compare` adds the parts up.
    planned = {(u, n) for u in share["units"] if u not in parts for n in share["listed"].get(u, [])}
    planned |= {(u, n) for u, names in parts.items() for n in names if n in share["listed"].get(file_of(u), [])}
    problems = result_problems(planned, ran, bad)
    problems += [f"no test ran: {u}" for u in share["units"] if u not in times]
    path.write_text(json.dumps({**share, "minutes": sum(times.values()), "tests": len(ran), "failed": bad, "parts": parts}))
    finish(problems)


def compare(folder, browsers):
    every, problems = units(spec_files()), []
    for browser in browsers:
        shares = [json.loads(p.read_text()) for p in sorted(folder.glob(f"{browser}-*.json"))]
        minutes = ", ".join(f"{s['minutes']:.1f}" for s in shares)
        print(f"{browser}: {sum(s['tests'] for s in shares)} tests in {len(every)} spec files and parts; "
              f"{len(shares)} machines, minutes of tests on each: {minutes}")
        if not shares or any(s["machines"] != len(shares) for s in shares):
            problems.append(f"{browser}: there are not as many shares as machines")
        problems += [f"{browser}: failed: {unit} {name}" for s in shares for unit, name in s["failed"]]
        problems += share_problems({(browser, u) for u in every}, [[(browser, u) for u in s["units"]] for s in shares])
        for file in PARTS:
            lists = [s["listed"][file] for s in shares if file in s["listed"]]
            ran = {u: names for s in shares for u, names in s["parts"].items() if file_of(u) == file}
            print(f"{browser}: {file} has {len(lists[0]) if lists else 0} tests; its parts ran "
                  f"{' + '.join(str(len(ran[u])) for u in sorted(ran))} = {sum(map(len, ran.values()))}")
            if not lists or any(sorted(one) != sorted(lists[0]) for one in lists):
                problems.append(f"{browser}: the machines do not list the same tests in {file}")
                continue
            problems += share_problems({(f"{browser} {file}", n) for n in lists[0]},
                                       [[(f"{browser} {file}", n) for n in names] for names in ran.values()])
    finish(problems)


if __name__ == "__main__":
    a = sys.argv[1:]
    if a == ["list"]:
        print("\n".join(units(spec_files())))
    elif len(a) >= 4 and a[0] == "run":
        run(pathlib.Path(a[1]), pathlib.Path(a[2]), a[3:], sys.stdin.read().split())
    elif len(a) == 3 and a[0] == "check":
        check(pathlib.Path(a[1]), pathlib.Path(a[2]))
    elif len(a) >= 3 and a[0] == "compare":
        compare(pathlib.Path(a[1]), a[2:])
    else:
        sys.exit(__doc__)
