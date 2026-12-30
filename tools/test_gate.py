"""Checks that keep the CI test tiers honest (docs/TEST_STRATEGY.md, docs/CI.md).

Run from the repository root: `python3 tools/test_gate.py`. It fails when

* a Rust test is `#[ignore]`d, or a Playwright test is skipped, marked `fixme` or `fail`,
  without a row in the "Skipped and quarantined tests" table of docs/TEST_STRATEGY.md
  (quarantined rows need an owner and a follow-up), or a row names nothing that exists;
* a Playwright test is focused with `.only`, or Playwright is configured to retry;
* a suite a tier depends on (authorization, protocol, reconnect, crash recovery,
  install/restore, browser journeys, property and fuzz targets) is missing or has no tests;
* a test command in .circleci/config.yml is made to pass regardless (`|| true`, `|| :`,
  `; true`, `|| exit 0`), or a job, step or workflow is run again by CircleCI when it fails
  (`max_auto_reruns`);
* the Rust test runner is told to retry: any `retries` but 0 in .config/nextest.toml, or
  `--retries` or `NEXTEST_RETRIES` in .circleci/config.yml. A `default-filter` in
  .config/nextest.toml is refused too: it would leave tests out quietly;
* a browser test command in .circleci/config.yml does not go through tools/e2e_shares.py, which gives
  each machine its share, or has any option but `--reporter`: others pick tests
  (`-g`, `--project`, `--last-failed`), pass without tests, take another configuration (`-c`) or
  overlook differences (`--ignore-snapshots`, `--update-snapshots`);
* one of the lines that run the Rust and browser tests and check their shares (`LINES` below) is not in
  its job in .circleci/config.yml exactly once, in the form given there;
* web/playwright.config.ts picks tests by title or overlooks differences (`grep`, `grepInvert`,
  `ignoreSnapshots`, `updateSnapshots`). Which files it takes is compared in tools/e2e_shares.py;
* a `filter` leaves Rust tests out in .circleci/config.yml, but for the engine's own in `pr-server`.

Standard library only, so it runs in any CI job.
"""
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
STRATEGY = ROOT / "docs/TEST_STRATEGY.md"
TABLE_HEADING = "## Skipped and quarantined tests"
KINDS = {"benchmark", "generator", "platform", "quarantined"}

# Suites the PR, nightly and release tiers rely on (9.10). Each must exist and hold tests.
REQUIRED = {
    "authorization": ["crates/alephgrid-server/tests/teams.rs", "crates/alephgrid-server/tests/security.rs",
                      "web/e2e/teams.spec.ts", "web/e2e/security.spec.ts"],
    "protocol": ["crates/alephgrid-server/tests/protocol.rs", "crates/alephgrid-server/tests/api.rs"],
    "reconnect": ["crates/alephgrid-server/tests/collaboration.rs", "web/e2e/resilience.spec.ts",
                  "web/e2e/collaboration.spec.ts"],
    "crash recovery": ["crates/alephgrid-server/tests/crash.rs", "crates/alephgrid-server/tests/shutdown.rs",
                       "crates/alephgrid-server/tests/storage_faults.rs"],
    "install and restore": ["crates/alephgrid-server/tests/backup.rs", "tools/release/smoke.sh"],
    "browser journeys": ["web/e2e/journey.spec.ts"],
    "property and fuzz": ["crates/alephgrid-core/src/tests/props.rs", "crates/alephgrid-core/src/tests/fuzz.rs"],
}
TEST_MARKERS = {".rs": re.compile(r"#\[(tokio::)?test\b|proptest!"), ".ts": re.compile(r"^\s*test\(", re.M),
                ".sh": re.compile(r".")}

problems = []


def rel(p):
    return p.relative_to(ROOT).as_posix()


def allowlist():
    text = STRATEGY.read_text()
    if TABLE_HEADING not in text:
        problems.append(f"docs/TEST_STRATEGY.md has no '{TABLE_HEADING}' section")
        return []
    rows = []
    for line in text.split(TABLE_HEADING, 1)[1].splitlines()[1:]:
        if line.startswith("## "):
            break
        if not line.startswith("|") or set(line) <= set("|- "):
            continue
        cells = [c.strip() for c in line.strip().strip("|").split("|")]
        if cells[0] == "Kind":
            continue
        if len(cells) != 6:
            problems.append(f"TEST_STRATEGY.md skip table: expected 6 columns: {line}")
            continue
        kind, where, what, reason, owner, follow = cells
        where, what = where.strip("`"), what.strip("`").strip('"')
        if kind not in KINDS:
            problems.append(f"TEST_STRATEGY.md skip table: unknown kind {kind!r} (one of {sorted(KINDS)})")
        if not reason or reason == "—":
            problems.append(f"TEST_STRATEGY.md skip table: {where} {what} has no reason")
        if kind == "quarantined" and (owner in ("", "—") or follow in ("", "—")):
            problems.append(f"quarantined {where} {what} needs an owner and a follow-up")
        rows.append({"kind": kind, "where": where, "what": what, "seen": False})
    return rows


def find(rows, where, what):
    for r in rows:
        if r["where"] == where and r["what"] == what:
            r["seen"] = True
            return True
    return False


def check_rust(rows):
    for path in sorted(ROOT.glob("crates/**/*.rs")):
        lines = path.read_text().splitlines()
        for i, line in enumerate(lines):
            if not re.match(r"\s*#\[ignore\b", line):
                continue
            name = next((m.group(1) for l in lines[i + 1:i + 8] if (m := re.search(r"\bfn\s+(\w+)", l))), "?")
            if not find(rows, rel(path), name):
                problems.append(f"{rel(path)}:{i + 1}: #[ignore] on {name} is not listed in docs/TEST_STRATEGY.md")


SKIP = re.compile(r"\btest(?:\.describe)?\.(skip|fixme|fail)\((.*)")
ONLY = re.compile(r"\b(test|describe)(\.describe)?\.only\(")


def check_playwright(rows):
    for path in sorted(ROOT.glob("web/e2e/**/*.ts")):
        for i, line in enumerate(path.read_text().splitlines()):
            if ONLY.search(line):
                problems.append(f"{rel(path)}:{i + 1}: a focused test (.only) runs nothing else")
            if re.search(r"\bconfigure\(.*\bretries\s*:(?!\s*0\b)", line):
                problems.append(f"{rel(path)}:{i + 1}: a failing test is not retried; fix or quarantine it")
            m = SKIP.search(line)
            if not m:
                continue
            reason = re.findall(r"""(["'`])((?:(?!\1).)*)\1""", m.group(2))
            reason = reason[-1][1] if reason else "?"
            if not find(rows, rel(path), reason):
                problems.append(f"{rel(path)}:{i + 1}: test.{m.group(1)} ({reason!r}) is not listed in docs/TEST_STRATEGY.md")
    config = (ROOT / "web/playwright.config.ts").read_text()
    if re.search(r"\bretries\s*:(?!\s*0\b)", config):
        problems.append("web/playwright.config.ts retries failing tests; fix or quarantine them instead")
    for key in re.findall(r"\b(grep|grepInvert|ignoreSnapshots|updateSnapshots)\b", config):
        problems.append(f"web/playwright.config.ts: {key} leaves tests or differences out quietly")


def check_required():
    for what, paths in REQUIRED.items():
        for p in paths:
            f = ROOT / p
            if not f.is_file():
                problems.append(f"{what}: {p} is missing")
            elif not TEST_MARKERS[f.suffix].search(f.read_text()):
                problems.append(f"{what}: {p} holds no tests")


FORGIVING = re.compile(r"\|\|\s*(true\b|:(?!\w)|exit 0\b)|;\s*true\s*$")
TEST_COMMAND = re.compile(r"cargo (test|clippy|build)|nextest (run|list|archive)|playwright test|mutants\.py|test_gate\.py|test_shares\.py|"
                          r"e2e_shares\.py|circleci tests|licenses\.py|smoke\.sh|verify\.sh|test-ci-scope\.sh|test-install-settings\.sh|verify-scope")
RETRIES = re.compile(r"--retries\b|\bNEXTEST_RETRIES\b|auto_rerun")
# Folders are plain names: anything the shell reads as more than a word (`||`, `;`, `$(`) is refused.
BROWSER_TESTS = re.compile(r"python3 \.\./tools/e2e_shares\.py run [\w./-]+ [\w./-]+ npx playwright test --reporter=[\w,]+")
MACHINE = r'\$\(\(CIRCLE_NODE_INDEX \+ 1\)\)'
# The job, and the line that must stand in it once. Without one of them tests are left out, or nobody notices.
LINES = [
    ("rust-build", re.compile(r"cargo nextest archive --workspace --locked --archive-file [\w./-]+")),
    ("rust-build", re.compile(r"cargo test --workspace --locked --doc")),
    ("rust-build", re.compile(r'python3 tools/test_shares\.py plan [\w./-]+ "\$TEST_MACHINES" "\$TEST_FILTER"')),
    ("rust-test", re.compile(r"cargo-nextest nextest run --profile ci --archive-file [\w./-]+ "
                             r'-E "\$\(cat [\w./-]+\)" --partition "slice:' + MACHINE + r'/\$CIRCLE_NODE_TOTAL" --no-fail-fast')),
    ("rust-test", re.compile(r'python3 tools/test_shares\.py check [\w./-]+ [\w./-]+ "' + MACHINE + r'" "\$CIRCLE_NODE_TOTAL"')),
    ("e2e", BROWSER_TESTS),
    ("e2e", re.compile(r"python3 tools/e2e_shares\.py check [\w./-]+ [\w./-]+")),
    ("e2e-shares", re.compile(r"python3 tools/e2e_shares\.py compare [\w./-]+ << parameters\.browsers >>")),
]
FILTER = re.compile(r"\bfilter[\"']?\s*:\s*(.*)")


def commands(text):
    """The lines of a file with their numbers; a line that ends in a backslash goes on in the next."""
    start, whole = 0, ""
    for i, line in enumerate(text.splitlines(), 1):
        if line.lstrip().startswith("#"):
            continue
        start = start or i
        whole += line.rstrip("\\") if line.endswith("\\") else line
        if not line.endswith("\\"):
            yield start, whole
            start, whole = 0, ""
    if whole:
        yield start, whole


def command_of(line):
    """A line of the configuration as the shell gets it, with single spaces."""
    return re.sub(r"^(- )?(run|command): ", "", " ".join(line.split()))


def placed(text):
    """The lines as `commands` gives them, each with its section and the job or workflow it stands in."""
    section = name = ""
    for i, line in commands(text):
        if m := re.match(r"(\w[\w-]*):", line):
            section, name = m.group(1), ""
        elif m := re.match(r"  (\w[\w-]*):", line):
            name = m.group(1)
        yield i, section, name, line


def check_lines(text):
    for job, form in LINES:
        found = sum(section == "jobs" and name == job and bool(form.fullmatch(command_of(line))) for _, section, name, line in placed(text))
        if found != 1:
            problems.append(f".circleci/config.yml: the job {job} must hold this line once, and holds it {found} times: {form.pattern}")


def check_ci():
    config = ROOT / ".circleci/config.yml"
    for i, line in commands(config.read_text()):
        if TEST_COMMAND.search(line) and FORGIVING.search(line):
            problems.append(f".circleci/config.yml:{i}: a test command must fail the job: {line.strip()}")
        if RETRIES.search(line):
            problems.append(f".circleci/config.yml:{i}: a failing test is not retried; fix or quarantine it: {line.strip()}")
        if re.search(r"playwright\s+test\b", line) and not BROWSER_TESTS.fullmatch(command_of(line)):
            problems.append(f".circleci/config.yml:{i}: browser tests run through tools/e2e_shares.py, with no option but --reporter: {line.strip()}")
    check_filter(config.read_text())
    check_lines(config.read_text())


def check_filter(text):
    """rust-build has one parameter that leaves tests out. Only pr-server may set it, to one value."""
    if not re.search(r"^      filter:\n        type: string\n        default: all\(\)\n", text, re.M):
        problems.append(".circleci/config.yml: the parameter filter of rust-build must be a string with the default all()")
    for i, section, name, line in placed(text):
        m = FILTER.search(line)
        if m and (section, name, m.group(1).strip()) not in {("jobs", "rust-build", ""),
                                                             ("workflows", "pr-server", "not package(alephgrid-core)")}:
            problems.append(f".circleci/config.yml:{i}: only pr-server leaves Rust tests out, and only the engine's own: {line.strip()}")


def check_nextest():
    path = ROOT / ".config/nextest.toml"
    if not path.is_file():
        problems.append(".config/nextest.toml is missing (the settings of the Rust tests in CI)")
        return
    # Python's own TOML reader is newer than some machines this runs on; the lines are enough.
    lines = [line.split("#", 1)[0].strip() for line in path.read_text().splitlines()]
    if "[profile.ci]" not in lines:
        problems.append(".config/nextest.toml has no [profile.ci]")
    for i, line in enumerate(lines):
        if "retries" in line and not re.fullmatch(r"retries\s*=\s*0", line):
            problems.append(f".config/nextest.toml:{i + 1}: only 'retries = 0' is allowed; fix or quarantine a failing test instead: {line}")
        if "default-filter" in line:
            problems.append(f".config/nextest.toml:{i + 1}: a default-filter leaves tests out quietly: {line}")


rows = allowlist()
check_rust(rows)
check_playwright(rows)
check_required()
check_ci()
check_nextest()
for r in rows:
    if not r["seen"]:
        problems.append(f"docs/TEST_STRATEGY.md lists {r['where']} {r['what']!r}, which is no longer skipped or no longer exists")
for p in problems:
    print(p)
quarantined = sum(r["kind"] == "quarantined" for r in rows)
print(f"test gate: {len(rows)} listed skips ({quarantined} quarantined), {sum(map(len, REQUIRED.values()))} required suites, "
      f"{'FAILED' if problems else 'ok'}")
sys.exit(1 if problems else 0)
