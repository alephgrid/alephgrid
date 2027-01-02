#!/usr/bin/env bash
# Every Rust test suite on Windows, one at a time, to the end, then the output of those that
# failed and a table of the results (the `windows` job in .circleci/config.yml).
#
#   bash tools/windows_tests.sh [deadline, in seconds since 1970] [libraries-1|libraries-2|libraries-3|server]
#
# Without the second argument all parts run.
#
# After the deadline the remaining suites are listed as "not run", which also fails.
set -uo pipefail
deadline=${1:-9999999999}
part=${2:-all}
case "$part" in all|libraries-1|libraries-2|libraries-3|server) ;; *) echo "unknown part $part" >&2; exit 2 ;; esac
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
  local limit=${LIMIT:-600}
  timeout $((left < limit ? left : limit)) cargo test --locked --no-fail-fast "$@" >"$log" 2>&1
  local code=$?
  [ $code -eq 124 ] && state="timed out"
  [ $code -ne 0 ] && [ $code -ne 124 ] && state=FAILED
  [ $code -ne 0 ] && failed+=("$name")
  rows+=("| $name | $state | $(grep '^test result' "$log" | awk '{p+=$4; f+=$6; i+=$8} END {printf "%d | %d | %d", p, f, i}') | $((SECONDS - began)) s |")
  echo "${rows[${#rows[@]}-1]}"
}

# Built as one workspace, as the tests were compiled: a crate alone gets other features, and
# DuckDB would be compiled again.
# Its output is not held back, so that a run cut short still says what failed.
#
# Nearly all of their time is the engine's. Three machines share them: one runs the test modules in
# `long`, one the What-if tests, and one everything else. On 2 January 2027 (pipeline 652) the
# first took 1,212 seconds, and the last, which still had the What-if tests, was stopped after
# 1,800. The same words choose for one and skip for the last, so each test runs on exactly one. If
# one part gets much longer than the others, move a module: the tests of more than a minute are
# named at the end of every run.
long=(tests::kepttotals tests::props tests::steps tests::table_formulas tests::fuzz)
what_if=(tests::whatiftables)
rest=(); for m in "${long[@]}" "${what_if[@]}"; do rest+=(--skip "$m"); done
libraries() { # name, then what chooses the tests
  local name=$1; shift
  LIMIT=1800 suite "$name" --workspace --lib --bins -- --nocapture "$@"
  case " ${failed[*]-} " in *" $name "*) return ;; esac
  # Names that fit no test any more would pass without a test.
  if ! grep -qE '^test result: .* [1-9][0-9]* passed' "$logs/$name.log" 2>/dev/null; then rows+=("| $name | no test ran | | | | |"); failed+=("$name"); fi
}
case "$part" in all|libraries-1) libraries libraries-1 "${long[@]}" ;; esac
case "$part" in all|libraries-2) libraries libraries-2 "${rest[@]}" ;; esac
case "$part" in all|libraries-3) libraries libraries-3 "${what_if[@]}" ;; esac
case "$part" in all|server) for t in crates/alephgrid-server/tests/*.rs; do
  n=$(basename "$t" .rs)
  suite "$n" -p alephgrid-server --test "$n"
done ;; esac

# How a connection ends depends on timing, and this test failed now and then: run it often.
closing() { for _ in $(seq 15); do cargo test --locked -p alephgrid-server --test compute heartbeats_alone || return 1; done; }
if [[ "$part" = libraries-* ]]; then :; elif closing >"$logs/closing.log" 2>&1; then rows+=("| closing, 15 times | ok | 15 | 0 | 0 | |"); else rows+=("| closing, 15 times | FAILED | | | | |"); failed+=(closing); fi

for n in ${failed[@]+"${failed[@]}"}; do
  [ -f "$logs/$n.log" ] || continue
  echo; echo "######## $n"
  grep -E -A6 '\.\.\. FAILED|^test result: FAILED|^error|^    [a-z_:]+$' "$logs/$n.log" | tail -n 200
  grep -E -A4 'panicked at' "$logs/$n.log" | tail -n 200
done
# The test programs name each test that is still running after a minute. One without an end is what
# a suite waited for when it was stopped. Its own count is missing then, so the ends are counted.
ended='^test .* \.\.\. (ok|FAILED)'
for log in "$logs"/*.log; do
  n=$(basename "$log" .log)
  sed -nE 's/^test (.*) has been running for over ([0-9]+) seconds.*/\1 \2/p' "$log" | while read -r name seconds; do
    grep -F "test $name ... " "$log" | grep -qE "$ended" && end= || end=", and no end was seen"
    echo "$n: $name took more than $seconds seconds$end"
  done
done
for row in ${rows[@]+"${rows[@]}"}; do
  case "$row" in *"| timed out |"*) n=$(echo "$row" | cut -d' ' -f2); echo "$n was stopped; at least $(grep -cE "$ended" "$logs/$n.log") tests had ended" ;; esac
done
echo; echo "| suite | state | passed | failed | ignored | time |"; echo "|---|---|---|---|---|---|"; printf '%s\n' "${rows[@]}"
[ ${#failed[@]} -eq 0 ]
