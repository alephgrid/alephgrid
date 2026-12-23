#!/usr/bin/env python3
"""Render target/scoreboard.json as docs/FORMULA_SCOREBOARD.md and the website's data.

    cargo test -p alephgrid-core scoreboard -- --nocapture
    python3 tools/scoreboard/render.py           write both files
    python3 tools/scoreboard/render.py --check   exit 1 if either file is out of date

Never edit the two outputs by hand. Standard library only.
"""
import argparse
import collections
import json
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent.parent
STATES = ["pass", "fail", "known-gap", "disputed-only", "stub", "volatile", "untested", "not-available"]
MEANING = {
    "pass": "Every verified case gives the expected result.",
    "fail": "At least one verified case gives another result.",
    "known-gap": "Every verified case passes, but for one input or more the result differs and we know why. Those cases are listed below.",
    "disputed-only": "All its cases are disputed, so we make no claim.",
    "stub": "The engine knows the name but does not calculate it. It answers `#N/IMPL!`.",
    "volatile": "It changes on every calculation. We check the range and the shape, and those cases pass.",
    "untested": "No cases yet.",
    "not-available": "It needs the network or a desktop application. The engine keeps the formula and always answers with an error that says why.",
}


def scalar(v):
    kind = v["type"]
    if kind == "blank":
        return "(blank)"
    if kind == "number" and "value" not in v:
        return f"{v['min']} to {v['max']}"
    value = v["value"]
    if kind == "text":
        return json.dumps(value, ensure_ascii=False)
    if kind == "boolean":
        return "TRUE" if value else "FALSE"
    if kind == "number":
        return repr(int(value)) if value == int(value) and abs(value) < 1e15 else repr(value)
    if kind in ("panic", "refused", "too_large"):
        return f"{kind.replace('_', ' ')}: {value}"
    return str(value)


def shown(v):
    if v["type"] == "array":
        return "{" + "; ".join(", ".join(scalar(c) for c in row) for row in v["value"]) + "}"
    return scalar(v)


def got(case):
    """What the engine gave. A result that changes every time is not shown, so that a new run
    writes the same page."""
    want = shown(case["expected"])
    if " to " in want and case["pass"] and '"' not in want:
        return "within the range"
    return shown(case["got"])


def code(text, limit=160):
    """Inline code that is safe in a table cell."""
    text = "".join(c if c.isprintable() else f"\\u{ord(c):04x}" for c in text)
    if len(text) > limit:
        text = text[: limit - 1] + "…"
    text = text.replace("|", "\\|")
    ticks = "`" * (max((len(run) for run in re.findall("`+", text)), default=0) + 1)
    pad = " " if text.startswith("`") or text.endswith("`") else ""
    return f"{ticks}{pad}{text}{pad}{ticks}"


def prose(text):
    text = " ".join(text.split()).replace("|", "\\|").replace("<", "&lt;")
    return re.sub(r"([*_`])", r"\\\1", text)


def totals(data):
    cases = data["cases"]
    verified = [c for c in cases if c["status"] == "verified"]
    disputed = [c for c in cases if c["status"] == "disputed"]
    gaps = [c for c in cases if c["status"] == "known_gap"]
    state = collections.Counter(f["state"] for f in data["functions"])
    return {
        "functions": len(data["functions"]),
        "states": {s: state[s] for s in STATES},
        "cases": len(cases),
        "verified": len(verified),
        "verified_passed": sum(c["pass"] for c in verified),
        "disputed": len(disputed),
        "disputed_passed": sum(c["pass"] for c in disputed),
        "known_gaps": len(gaps),
    }


def markdown(data, engine):
    t = totals(data)
    out = [
        "# Formula scoreboard",
        "",
        "<!-- Written by tools/scoreboard/render.py. Do not edit by hand. -->",
        "",
        f"This page checks every function in the sheet engine ({engine}, with our local patches)",
        "against expected results. The expected results come from the public function reference or",
        "from an independent calculation. They never come from our own engine.",
        "",
        "A pass covers the listed inputs only. It does not prove that a function is right for every input.",
        "",
        "## Totals",
        "",
        "| What | Count |",
        "|---|---:|",
        f"| Function names the engine knows | {t['functions']} |",
        f"| Functions it calculates | {t['functions'] - t['states']['not-available'] - t['states']['stub']} |",
        *(f"| Functions: {s} | {t['states'][s]} |" for s in STATES),
        f"| Verified cases that pass | {t['verified_passed']} of {t['verified']} |",
        f"| Disputed cases (not counted) | {t['disputed']} |",
        f"| Known gaps (not counted) | {t['known_gaps']} |",
        "",
        "What each state means:",
        "",
        *(f"- **{s}**: {MEANING[s]}" for s in STATES),
        "",
        "## Functions",
        "",
        "Groups follow the engine's source. \"Other spreadsheets\" holds functions that other",
        "spreadsheet programs have under these names. \"Cases\" is verified cases that pass, of all verified cases.",
    ]
    groups = collections.defaultdict(list)
    for f in data["functions"]:
        groups[f["group"]].append(f)
    for group in sorted(groups):
        fs = sorted(groups[group], key=lambda f: f["fn"])
        passed, verified = sum(f["passed"] for f in fs), sum(f["verified"] for f in fs)
        out += ["", f"### {group}", "", f"{len(fs)} functions; {passed} of {verified} verified cases pass.", "",
                "| Function | State | Cases | Disputed |", "|---|---|---:|---:|"]
        out += [f"| {f['fn']} | {f['state']} | {f['passed']} of {f['verified']} | {f['disputed'] or ''} |" for f in fs]

    cases = sorted(data["cases"], key=lambda c: (c["fn"], c["id"]))
    failing = [c for c in cases if c["status"] == "verified" and not c["pass"]]
    out += ["", "## Failing cases", ""]
    if failing:
        out += ["The input cells and the source of each case are in",
                "[`function_cases.jsonl`](../crates/alephgrid-core/data/function_cases.jsonl).", "",
                "| Case | Formula | Expected | Got |", "|---|---|---|---|"]
        out += [f"| {c['id']} | {code(c['formula'])} | {code(shown(c['expected']))} | {code(shown(c['got']))} |" for c in failing]
    else:
        out += ["None."]

    gaps = [c for c in cases if c["status"] == "known_gap"]
    out += ["", "## Known gaps", ""]
    if gaps:
        out += ["The expected value is right and the engine gives another one. We know why.", "",
                "| Case | Formula | Expected | Got | Why |", "|---|---|---|---|---|"]
        out += [f"| {c['id']} | {code(c['formula'])} | {code(shown(c['expected']))} | {code(shown(c['got']))} "
                f"| {prose(c['note'])} |" for c in gaps]
    else:
        out += ["None."]

    out += ["", "## Disputed cases", "",
            "A second reviewer disagreed with these cases, could not judge them, or found them ambiguous,",
            "or the reference does not state the result.",
            "We run them and show the result. They never count for or against a function.", "",
            "| Case | Formula | Expected | Got | Agrees | Why it is disputed |", "|---|---|---|---|---|---|"]
    out += [f"| {c['id']} | {code(c['formula'])} | {code(shown(c['expected']))} | {code(got(c))} "
            f"| {'yes' if c['pass'] else 'no'} | {prose(c['note'])} |" for c in cases if c["status"] == "disputed"]
    out += ["", "## Run it again", "", "From the repository root:", "", "```sh",
            "cargo test -p alephgrid-core scoreboard -- --nocapture",
            "python3 tools/scoreboard/render.py", "```", "",
            "The first command writes `target/scoreboard.json`. It does not fail when a case fails.",
            "The second command writes this page and the website's data.", "",
            "To change a case, edit it at its source and merge again with `tools/scoreboard/merge_cases.py`.",
            "Every case needs a source. Never copy an expected value from the engine.", ""]
    return "\n".join(out)


def site(data, engine):
    out = {
        "comment": "Written by tools/scoreboard/render.py from the scoreboard test. Do not edit by hand.",
        "engine": engine,
        "totals": totals(data),
        "functions": [{k: f[k] for k in ("fn", "group", "state", "passed", "verified", "disputed")}
                      for f in sorted(data["functions"], key=lambda f: f["fn"])],
    }
    return json.dumps(out, ensure_ascii=False, indent=1) + "\n"


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--input", type=pathlib.Path, default=ROOT / "target/scoreboard.json")
    ap.add_argument("--out", type=pathlib.Path, default=ROOT, help="folder that holds docs/ and site/ (default: the repository)")
    ap.add_argument("--check", action="store_true")
    args = ap.parse_args()
    if not args.input.exists():
        sys.exit(f"{args.input} is missing: run `cargo test -p alephgrid-core scoreboard` first")
    data = json.loads(args.input.read_text(encoding="utf-8"))
    unknown = {f["state"] for f in data["functions"]} - set(STATES)
    if unknown:
        sys.exit(f"unknown states: {sorted(unknown)}")
    manifest = (ROOT / "vendor/ironcalc_base/Cargo.toml").read_text(encoding="utf-8")
    engine = "IronCalc " + re.search(r'^version = "([^"]+)"', manifest, re.M).group(1)
    stale = []
    for name, text in [("docs/FORMULA_SCOREBOARD.md", markdown(data, engine)), ("site/src/data/scoreboard.json", site(data, engine))]:
        path = args.out / name
        if args.check:
            if not path.exists() or path.read_text(encoding="utf-8") != text:
                stale.append(name)
        else:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text, encoding="utf-8")
            print("wrote", path)
    if stale:
        sys.exit("out of date: " + ", ".join(stale))


if __name__ == "__main__":
    main()
