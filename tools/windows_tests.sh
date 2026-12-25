#!/usr/bin/env bash
# Every Rust test suite on Windows, one at a time, to the end, then the output of those that
# failed and a table of the results (the `windows` job in .circleci/config.yml).
#
#   bash tools/windows_tests.sh [deadline, in seconds since 1970]
#
# After the deadline the remaining suites are listed as "not run", which also fails.
set -uo pipefail
deadline=${1:-9999999999}
logs=windows-test-logs
mkdir -p "$logs"
failed=()
rows=()

suite() {
  local name=$1; shift
  local log="$logs/$name.log" state=ok left=$((deadline - $(date +%s))) began=$SECONDS
  if [ "$left" -lt 5 ]; then
    rows+=("| $name | not run | | | | |"); failed+=("$name"); return
  fi
  timeout $((left < 600 ? left : 600)) cargo test --locked --no-fail-fast "$@" >"$log" 2>&1
  local code=$?
  [ $code -eq 124 ] && state="timed out"
  [ $code -ne 0 ] && [ $code -ne 124 ] && state=FAILED
  [ $code -ne 0 ] && failed+=("$name")
  rows+=("| $name | $state | $(grep '^test result' "$log" | awk '{p+=$4; f+=$6; i+=$8} END {printf "%d | %d | %d", p, f, i}') | $((SECONDS - began)) s |")
  echo "${rows[-1]}"
}

suite auth -p alephgrid-auth
suite server-lib -p alephgrid-server --lib --bins
for t in crates/alephgrid-server/tests/*.rs; do
  n=$(basename "$t" .rs)
  suite "$n" -p alephgrid-server --test "$n"
done
suite core -p alephgrid-core

for n in ${failed[@]+"${failed[@]}"}; do
  [ -f "$logs/$n.log" ] || continue
  echo; echo "######## $n"
  grep -v -E '^test .* \.\.\. ok$|^ +(Compiling|Downloaded|Downloading) ' "$logs/$n.log" | tail -n 300
done
echo; echo "| suite | state | passed | failed | ignored | time |"; echo "|---|---|---|---|---|---|"; printf '%s\n' "${rows[@]}"
[ ${#failed[@]} -eq 0 ]
