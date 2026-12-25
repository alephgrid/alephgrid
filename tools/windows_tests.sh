#!/usr/bin/env bash
# Every Rust test suite, one at a time, to the end, then a table of the results and the output
# of the suites that failed (.github/workflows/windows.yml).
set -uo pipefail
logs=$(mktemp -d)
summary=${GITHUB_STEP_SUMMARY:-/dev/null}
failed=()
rows=()

suite() {
  local name=$1; shift
  local log="$logs/$name.log" state=ok
  echo "== $name"
  timeout 2400 cargo test --locked --no-fail-fast "$@" >"$log" 2>&1 || { state=FAILED; failed+=("$name"); }
  rows+=("| $name | $state | $(grep '^test result' "$log" | awk '{p+=$4; f+=$6; i+=$8} END {printf "%d | %d | %d", p, f, i}') |")
  echo "   ${rows[-1]}"
}

suite auth -p alephgrid-auth
suite core -p alephgrid-core
suite server-lib -p alephgrid-server --lib --bins
for t in crates/alephgrid-server/tests/*.rs; do
  n=$(basename "$t" .rs)
  suite "$n" -p alephgrid-server --test "$n"
done

for n in "${failed[@]}"; do
  echo; echo "######## $n"
  # From the first compile error or the list of failures on, without the tests that passed.
  grep -v -E '^test .* \.\.\. ok$|^ +(Compiling|Downloaded|Downloading) ' "$logs/$n.log" | tail -n 400
done
{ echo "| suite | state | passed | failed | ignored |"; echo "|---|---|---|---|---|"; printf '%s\n' "${rows[@]}"; } | tee -a "$summary"
[ ${#failed[@]} -eq 0 ]
