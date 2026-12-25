#!/usr/bin/env python3
"""Merge the collected formula cases into crates/alephgrid-core/data/function_cases.jsonl.

    python3 tools/scoreboard/merge_cases.py CASES_DIR CROSSCHECK_DIR [--out FILE] [--check]

CASES_DIR holds the collected `<group>.jsonl` files and CROSSCHECK_DIR a second reviewer's
`<group>.md` report for each. Every case the reviewer disagreed with, could not judge or
called ambiguous becomes `disputed`, with the reason in its note; all others are `verified`.
Triage of the engine's results can dispute a case too, when its sources turn out to conflict.
A case whose expected value is right but that the engine answers differently for a reason we
know and accept is a `known_gap`; KNOWN_GAPS holds the reasons.
The script never changes an expected value. It stops when a report names a case that DISPUTED
does not explain (or the other way round), so a new report cannot be merged unread.

--check compares with the file on disk and writes nothing.
"""
import argparse
import collections
import json
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent.parent
OUT = ROOT / "crates/alephgrid-core/data/function_cases.jsonl"

# Merge order. When two groups used the same id, the later group's case gets the next free
# number, so the ids quoted in the math-logical report stay valid.
GROUPS = ["math-logical", "lookup-array", "text-date-info", "stat-1", "stat-2", "financial",
          "engineering-database", "missing-functions"]
# Collected when the functions were added, from their references, with no second reviewer.
ONE_REVIEWER = {"missing-functions"}

PLATFORM = "cannot judge: the function's availability and result depend on the platform."
ONE_SHEET = "agrees, but the result depends on the workbook having exactly one sheet."
TIES = "agrees, but the reference does not promise that ties keep their input order."
ROUNDING = "cannot judge: the last digits are too sensitive to rounding for a strict tolerance."

PORTS = ("cannot judge: the reference counts the actual days to the next coupon, while published ports of the "
         "function (ours too) take the length of the period less the accrued days. For this basis they differ.")
NOT_STATED = "none; the reference does not state this result, so the collector could not confirm it."

# What the second reviewer said, per group and id.
DISPUTED = {
    "math-logical": {
        "power-04": "disagrees: expects a number, about -2 (the real cube root), not an error.",
        "column-01": "cannot judge: the result depends on which cell holds the formula (here Z100).",
    },
    "lookup-array": {
        "randarray-05": "cannot judge: the reference asks for a minimum below the maximum, and here they are equal.",
        "randarray-03": "agrees, but the case does not check that the results are whole numbers.",
        "match-03": "agrees, but the data is not in the order this match type requires.",
        "sortby-01": TIES,
        "sortby-02": TIES,
    },
    "text-date-info": {
        **{f"encodeurl-0{n}": PLATFORM for n in (1, 2, 3)},
        **{f"info-0{n}": PLATFORM for n in (1, 2, 3)},
        "sheet-01": ONE_SHEET,
        "sheet-02": ONE_SHEET,
        "sheets-01": ONE_SHEET,
        "sheet-03": "agrees, provided that no sheet has the name used in the formula.",
    },
    "stat-1": {"growth-01": ROUNDING, "growth-02": ROUNDING, "linest-03": ROUNDING},
    "stat-2": {
        "mode.mult-03": "disagrees on the type only: expects a 1x1 array holding the same value.",
        "prob-06": "disagrees: expects the number 0, because a zero probability is accepted in practice.",
    },
    "financial": {
        "pmt-05": "disagrees: expects #DIV/0! when the number of periods is zero.",
        "amordegrc-04": "cannot judge: sources conflict on asset lives between four and five years.",
    },
    "engineering-database": {},
    "missing-functions": {
        "pow-03": "cannot judge: the same question as power-04, where the reviewers disagree about the real cube root.",
        **{i: NOT_STATED for i in (
        "countuniqueifs-04", "filterxml-06", "phonetic-01", "phonetic-02", "pivotby-06",
        "query-05", "query-06", "regexmatch-04", "split-06")},
    },
}

# Disputed later, when the engine gave another result and its sources were compared.
DISPUTED_IN_TRIAGE = {
    "price-03": PORTS,
    "yield-03": PORTS,
}

# The expected value is right, and the engine gives another one. Every entry says why.
KNOWN_GAPS = {
    "areas-03": "The formula reader has no operator for the intersection of two references (a space).",
}

SCALARS = {"number": (int, float), "text": str, "boolean": bool, "error": str}
CONFIDENCE = {"doc", "calc", "doc+calc"}


def scalar_problem(e):
    kind = e.get("type")
    if kind == "blank":
        return None
    if kind not in SCALARS:
        return f"unknown type {kind!r}"
    if kind == "number" and "value" not in e:
        if all(isinstance(e.get(k), (int, float)) for k in ("min", "max")) and e["min"] <= e["max"]:
            return None
        return "a number needs a value, or min and max"
    value = e.get("value")
    if not isinstance(value, SCALARS[kind]) or (kind == "number" and isinstance(value, bool)):
        return f"value {value!r} is not a {kind}"
    if kind == "error" and not value.startswith("#"):
        return f"{value!r} is not an error value"
    return None


def problem(case):
    """What is wrong with one case, or None."""
    for key in ("fn", "id", "formula", "source", "status", "confidence"):
        if not isinstance(case.get(key), str) or not case[key].strip():
            return f"{key} is missing"
    if not re.fullmatch(re.escape(case["fn"].lower()) + r"-\d\d", case["id"]):
        return "the id does not follow the function name"
    if not case["formula"].startswith("="):
        return "the formula does not start with ="
    if case["status"] not in ("verified", "disputed", "known_gap"):
        return "unknown status"
    if case["status"] != "verified" and not case.get("note"):
        return "a case that is not verified needs a note"
    if case["confidence"] not in CONFIDENCE:
        return "unknown confidence"
    if not isinstance(case.get("tol"), (int, float)) or not 0 < case["tol"] < 1:
        return "tol is missing or out of range"
    for address, text in case.get("cells", {}).items():
        if not re.fullmatch(r"[A-Z]{1,3}[1-9]\d*", address) or address == "Z100":
            return f"bad input cell {address}"
        if not isinstance(text, str):
            return f"cell {address} is not text"
    expect = case.get("expect")
    if not isinstance(expect, dict):
        return "expect is missing"
    if expect.get("type") != "array":
        return scalar_problem(expect)
    rows = expect.get("value")
    if not isinstance(rows, list) or not rows or not rows[0] or any(len(r) != len(rows[0]) for r in rows):
        return "an array needs rows of equal length"
    return next((p for r in rows for c in r if (p := scalar_problem(c))), None)


def merge(cases_dir, crosscheck_dir):
    found = {p.stem for p in cases_dir.glob("*.jsonl")}
    if found != set(GROUPS):
        sys.exit(f"case files do not match GROUPS: {sorted(found ^ set(GROUPS))}")
    merged, renamed = {}, []
    for group in GROUPS:
        lines = (cases_dir / f"{group}.jsonl").read_text(encoding="utf-8").split("\n")
        cases = [json.loads(line) for line in lines if line.strip()]
        ids = {c["id"] for c in cases}
        if group in ONE_REVIEWER:
            named = set(DISPUTED[group]) & ids
        else:
            report = (crosscheck_dir / f"{group}.md").read_text(encoding="utf-8")
            named = set(re.findall(r"[a-z][a-z0-9.]*-\d\d\b", report)) & ids
        if named != set(DISPUTED[group]):
            sys.exit(f"{group}: the report and DISPUTED differ: {sorted(named ^ set(DISPUTED[group]))}")
        for case in cases:
            status, note = "verified", case.get("note", "")
            if case["id"] in DISPUTED[group]:
                status = "disputed"
                note = f"Second reviewer {DISPUTED[group][case['id']]}" + (f" Collector's note: {note}" if note else "")
            elif case["id"] in DISPUTED_IN_TRIAGE:
                status = "disputed"
                note = f"Triage {DISPUTED_IN_TRIAGE[case['id']]}" + (f" Collector's note: {note}" if note else "")
            new_id = case["id"]
            n = int(new_id[-2:])
            while new_id in merged or (new_id != case["id"] and new_id in ids):
                n += 1
                new_id = f"{case['id'][:-2]}{n:02}"
            if new_id != case["id"]:
                renamed.append(f"{group} {case['id']} -> {new_id}")
            if new_id in KNOWN_GAPS:
                if status == "disputed":
                    sys.exit(f"{new_id} is disputed and a known gap")
                status = "known_gap"
                note = KNOWN_GAPS[new_id] + (f" Collector's note: {note}" if note else "")
            out = {"fn": case["fn"], "id": new_id, "formula": case["formula"]}
            # "pivot" is the pivot table the cells show (see tests/scoreboard.rs).
            out.update({k: case[k] for k in ("cells", "pivot") if case.get(k)})
            out.update(expect=case["expect"], tol=case.get("tol", 1e-9), status=status,
                       confidence=case.get("confidence"), source=case.get("source"), note=note)
            if (p := problem(out)):
                sys.exit(f"{group} {case['id']}: {p}")
            merged[new_id] = out
    if set(KNOWN_GAPS) - set(merged):
        sys.exit(f"KNOWN_GAPS names cases that are not there: {sorted(set(KNOWN_GAPS) - set(merged))}")
    return sorted(merged.values(), key=lambda c: (c["fn"], c["id"])), renamed


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("cases", type=pathlib.Path)
    ap.add_argument("crosscheck", type=pathlib.Path)
    ap.add_argument("--out", type=pathlib.Path, default=OUT)
    ap.add_argument("--check", action="store_true")
    args = ap.parse_args()
    cases, renamed = merge(args.cases, args.crosscheck)
    text = "".join(json.dumps(c, ensure_ascii=False) + "\n" for c in cases)
    if args.check:
        if not args.out.exists() or args.out.read_text(encoding="utf-8") != text:
            sys.exit(f"{args.out} is out of date")
    else:
        args.out.write_text(text, encoding="utf-8")
    count = collections.Counter(c["status"] for c in cases)
    print(f"{len(cases)} cases, {len({c['fn'] for c in cases})} functions, {dict(count)}")
    for line in renamed:
        print("renumbered:", line)


if __name__ == "__main__":
    main()
