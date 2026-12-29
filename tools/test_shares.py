#!/usr/bin/env python3
"""Every Rust test runs exactly once over the test machines (docs/CI.md).

    python3 tools/test_shares.py plan DIR MACHINES FILTER
    python3 tools/test_shares.py check DIR JUNIT_XML MACHINE MACHINES

`plan` runs in `rust-build`, where the tests were just compiled. It asks cargo-nextest for all
tests, for those FILTER keeps, and for the share of each machine (`--partition slice:m/n`). It
fails unless the shares together are exactly the tests to run, with none in two shares. It writes
DIR/plan.json, and FILTER to DIR/filter, which the test machines read.

`check` runs on each test machine (MACHINE counts from 1) after its tests, failing ones too. It fails
unless the JUnit report holds exactly the tests planned for that machine, each once, and no failure.

Standard library only: the test machines have no Rust toolchain.
"""
import collections
import json
import pathlib
import re
import subprocess
import sys
import xml.etree.ElementTree as ET


def listed(*args):
    """What cargo-nextest lists: the tests it would run, and the `#[ignore]`d ones."""
    out = subprocess.run(["cargo", "nextest", "list", "--workspace", "--locked", "--message-format", "json", *args],
                         check=True, stdout=subprocess.PIPE, universal_newlines=True).stdout
    return read_list(json.loads(out))


def read_list(data):
    run, ignored = set(), set()
    for suite, s in data["rust-suites"].items():
        for name, case in s["testcases"].items():
            if case["ignored"]:
                ignored.add((suite, name))
            elif case["filter-match"]["status"] == "matches":
                run.add((suite, name))
    return run, ignored


def share_problems(to_run, shares):
    """Why `shares` are not `to_run` split without overlap; empty when they are."""
    times = collections.Counter(t for share in shares for t in share)
    return ([f"on no machine: {s} {n}" for s, n in sorted(to_run - set(times))]
            + [f"not a test to run: {s} {n}" for s, n in sorted(set(times) - to_run)]
            + [f"on {c} machines: {s} {n}" for (s, n), c in sorted(times.items()) if c > 1])


def run_problems(planned, ran):
    """Why the list `ran` is not each test of `planned`, once; empty when it is."""
    times = collections.Counter(ran)
    return ([f"planned but not run: {s} {n}" for s, n in sorted(planned - set(times))]
            + [f"run but not planned: {s} {n}" for s, n in sorted(set(times) - planned)]
            + [f"run {c} times: {s} {n}" for (s, n), c in sorted(times.items()) if c > 1])


def failed(case):
    """Whether a JUnit `testcase` holds a failure or an error, also one of an earlier try."""
    return any(re.search("failure|error", child.tag, re.I) for child in case)


def read_junit(path):
    """The tests of a report, and those of them that failed."""
    cases = [((suite.get("name"), case.get("name")), failed(case)) for suite in ET.parse(path).getroot().iter("testsuite")
             for case in suite.findall("testcase")]
    return [test for test, _ in cases], [test for test, bad in cases if bad]


def result_problems(planned, ran, bad):
    """`run_problems`, and the failed tests. Says which of the two it is: a fault of CI or of the code."""
    problems = run_problems(planned, ran)
    print("NOT every planned test ran exactly once" if problems else "every planned test ran exactly once",
          f"{len(bad)} failed", sep="; ")
    return problems + [f"failed: {s} {n}" for s, n in bad]


def finish(problems):
    for p in problems:
        print(p)
    sys.exit(1 if problems else 0)


def plan(folder, machines, keep):
    everything, ignored = listed()
    to_run = listed("-E", keep)[0]
    shares = [listed("-E", keep, "--partition", f"slice:{m}/{machines}")[0] for m in range(1, machines + 1)]
    print(f"{len(everything)} tests in the workspace ({len(ignored)} more are #[ignore]d); "
          f"{len(to_run)} to run, {len(everything) - len(to_run)} left out by the filter {keep!r}")
    for m, share in enumerate(shares, 1):
        print(f"machine {m} of {machines}: {len(share)} tests")
    problems = share_problems(to_run, shares)
    if not to_run:
        problems.append("no tests to run")
    if keep == "all()" and to_run != everything:
        problems.append("the filter all() leaves tests out")
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "plan.json").write_text(json.dumps([sorted(s) for s in shares]))
    (folder / "filter").write_text(keep)
    finish(problems)


def check(folder, junit, machine, machines):
    for path in (folder / "plan.json", junit):
        if not path.is_file():
            finish([f"{path} is missing: the tests did not run to their end"])
    shares = [{(s, n) for s, n in share} for share in json.loads((folder / "plan.json").read_text())]
    if len(shares) != machines:
        finish([f"the tests were split for {len(shares)} machines, and {machines} run them"])
    planned, (ran, bad) = shares[machine - 1], read_junit(junit)
    print(f"machine {machine} of {machines}: {len(planned)} tests planned, {len(ran)} ran; "
          f"{sum(map(len, shares))} over all machines")
    finish(result_problems(planned, ran, bad))


if __name__ == "__main__":
    a = sys.argv[1:]
    if len(a) == 4 and a[0] == "plan":
        plan(pathlib.Path(a[1]), int(a[2]), a[3])
    elif len(a) == 5 and a[0] == "check":
        check(pathlib.Path(a[1]), pathlib.Path(a[2]), int(a[3]), int(a[4]))
    else:
        sys.exit(__doc__)
