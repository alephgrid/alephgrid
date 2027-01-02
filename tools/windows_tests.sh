#!/usr/bin/env bash
# Every Rust test suite on Windows, one at a time, to the end, then the output of those that
# failed and a table of the results (the `windows` job in .circleci/config.yml).
#
#   bash tools/windows_tests.sh [deadline, in seconds since 1970] [libraries-1|libraries-2|server]
#
# Without the second argument all parts run.
#
# After the deadline the remaining suites are listed as "not run", which also fails.
set -uo pipefail
deadline=${1:-9999999999}
part=${2:-all}
case "$part" in all|libraries-1|libraries-2|server) ;; *) echo "unknown part $part" >&2; exit 2 ;; esac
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
# All of them took 1,610 to more than 1,800 seconds on one machine (30 December 2026), and nearly
# all of that is the engine's. So two machines share them: one runs the test modules named here,
# which hold the tests that take more than a minute, the other everything else. The What-if tests
# came to the first on 2 January 2027, when the second was stopped after 1,800 seconds. The same words choose for one and skip for the other, so
# each test runs on exactly one. If one half gets much longer than the other, move a module.
long=(tests::kepttotals tests::props tests::steps tests::table_formulas tests::fuzz tests::whatiftables)
rest=(); for m in "${long[@]}"; do rest+=(--skip "$m"); done
libraries() { # name, then what chooses the tests
  local name=$1; shift
  LIMIT=1800 suite "$name" --workspace --lib --bins -- --nocapture "$@"
  case " ${failed[*]-} " in *" $name "*) return ;; esac
  # Names that fit no test any more would pass without a test.
  if ! grep -qE '^test result: .* [1-9][0-9]* passed' "$logs/$name.log" 2>/dev/null; then rows+=("| $name | no test ran | | | | |"); failed+=("$name"); fi
}
case "$part" in all|libraries-1) libraries libraries-1 "${long[@]}" ;; esac
case "$part" in all|libraries-2) libraries libraries-2 "${rest[@]}" ;; esac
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
echo; echo "| suite | state | passed | failed | ignored | time |"; echo "|---|---|---|---|---|---|"; printf '%s\n' "${rows[@]}"
[ ${#failed[@]} -eq 0 ]
