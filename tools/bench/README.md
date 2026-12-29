# Timing and equal results

A change that makes Alephgrid faster must show a time before and after, and must return
exactly the same results. These files check both.

| File | What it does |
|---|---|
| `steps.mjs` | Starts a server, runs named steps, and writes one CSV row per run: the time and a checksum of the result |
| `compare.mjs` | Compares two such files, step by step |
| `data.mjs` | Makes the test Tables with a fixed seed: a big one of made-up orders with 10 columns, and a small one with difficult values |
| `kinds.mjs` | The checked, untimed steps over the small Table |
| `lib.mjs` | What they share: the server process, the WebSocket client, the result file |
| `statements.mjs` | Lists the SQL statements behind one operation, with times and a plan |
| `bench.mjs` | An older tool: a mixed load with 1, 5 and 20 clients. See [OPERATIONS.md](../../docs/OPERATIONS.md#benchmarks) |

They need Node 22 or later, `lsof`, and no packages. The server listens on 127.0.0.1 only.

## Compare two versions

```sh
node tools/bench/steps.mjs --bin OLD/alephgrid --rows 2000000 --label before --out before.csv
node tools/bench/steps.mjs --bin NEW/alephgrid --rows 2000000 --label after --out after.csv
node tools/bench/compare.mjs before.csv after.csv
```

Run both on the same computer, one after the other, with nothing else running. The second run
uses the data files of the first (`--data`, by default `tools/bench/.work/data`). Keep them until
both runs are done: the program writes the Parquet file, so another version could write
another file.

`compare.mjs` prints a table and ends with code 1 when:

- a checksum differs, between the files or between the runs of one file;
- a step has no checksum. Only `server_start` may have none;
- a step failed, is in one file only, or did not run `--runs` times in each file;
- the settings differ: rows, memory, people, seconds, runs, formulas, steps, the computer, the
  hashes of the data files, or the harness itself. The first row of a file (`_settings`) holds
  them. The version and the hash of the program are printed but may differ, because they are
  what is compared;
- a file has no settings, or the harness did not get to its end;
- the median of a step got slower by more than 15%. `--slower 30` changes the limit.

### How far to trust the times

A checksum that differs is a fault. A time that differs is only a reason to measure again.
Two baselines of the same program, with 3 runs each and 2,000,000 rows, differed by up to 27%
on one step. So 15% with 3 runs neither proves that a step got slower nor that it did not.

To decide, use more runs and alternate the versions, so that a computer that gets warm or
busy affects both:

```sh
for i in 1 2 3; do
  node tools/bench/steps.mjs --bin OLD/alephgrid --steps sorts,export --runs 7 --out before-$i.csv
  node tools/bench/steps.mjs --bin NEW/alephgrid --steps sorts,export --runs 7 --out after-$i.csv
done
node tools/bench/compare.mjs before-1.csv before-2.csv   # how much the same program moves
node tools/bench/compare.mjs before-1.csv after-1.csv    # and the same for 2 and 3
```

Believe a change when all three pairs show it in the same direction and it is clearly larger
than the difference between two files of the same version.

## Options of steps.mjs

| Option | Default | Meaning |
|---|---|---|
| `--bin FILE` | | The program to test. Needed |
| `--out FILE` | | The CSV file. It must not exist yet. Needed |
| `--rows N` | 2000000 | Rows of the Table, at least 10000 |
| `--steps a,b` | all | `import_csv import_parquet pages sorts filters sql pivot edit view_edits insert delete export formulas kinds mcp people open` |
| `--runs N` | 3 | Runs of each step |
| `--port P`, `--memory SIZE` | 7931, 1GB | For the server |
| `--label TEXT` | | Goes to the `config` column |
| `--formulas LIST` | 1,100,1000 | How many formulas to enter |
| `--people N`, `--seconds N` | 10, 30 | The step with several people |
| `--data DIR` | `.work/data` | Where the CSV and Parquet files are kept |

`node tools/bench/steps.mjs selftest --bin FILE` checks the harness itself. It runs a Table of
10,000 rows through every step twice and expects equal checksums. It spoils result files in
several ways (a changed or missing checksum, a slower, failed or missing step, other run counts,
settings or data) and expects `compare.mjs` to refuse each. It also checks that a port in use,
an answer from another program, and a server that exited by itself are noticed.

## What is timed

- The server restarts before every run of a step, so nothing it kept in memory helps the next
  run. The operating system still has the files in memory. Within one run of `mcp` the five
  calls follow each other on one server, so the later ones find it warm.
- The harness checks that the port was free, and that the process it started is the one that
  listens. A server that exits by itself makes the run fail.
- A sort or filter (`sort_amount`) and the pages after it (`fetch_sort_amount_first`) are
  timed apart.
- `fetch_plain_first` is the first page read after a restart. No page was read before it.
- Formulas are timed until every cell has its value, not until the reply. If cells were old
  and the server sent no message about it, the time ends when they were first seen ready.
  `..._first_read` is the first read of the cells after the change: a program that calculates
  when cells are read shows it there.
- The checksum is worked out after the clock stops. The exports it needs are not timed.
- Steps named `kinds_*` have no time, only results.
- An export is timed until the file is saved.
- `people10_paced_*` holds the median and the 95th percentile of one 30-second run.
- `rss_peak_mb` is the server's memory while the step ran, sampled five times a second. A
  short step can have a peak that no sample saw.

## What the checksums cover

| Step | Checksum of |
|---|---|
| Import, edit, insert, delete and each undo | The row count, the columns and types, every byte of a CSV export of the whole Table in its order, and the ids and cells of the first, middle and last page |
| Pages | The row ids in order and all cells |
| Sorts and filters | The row count, every byte of a CSV export of the view in its order, and the ids of three pages. The pages must hold the rows that the export has there. Rows with equal values must keep the order of the Table, because the engine promises that |
| An edit in an open sorted or filtered view | The page of the open view, which keeps its arrangement, and the three pages and the export of a view opened after the edit. The same view after a restart must be equal, and the undo must bring the Table back |
| SQL | The whole result, with the names and types of the columns |
| Pivot | The shown cells, and the exact numbers where the text does not tell them |
| CSV export | Every byte of the file, and the row count |
| Parquet export | The file read back by the server and written as CSV, the names and types of its columns, and the row count |
| Formulas | All shown values and their exact numbers. Each is also checked against a query |
| MCP | What the tool returned about the data, and what is in the cells after a write. Ids, times and receipts are left out |
| Several people | The first ten pages of each person, and the Table at the end. All other pages and every edit are checked too, but not in the checksum, because their number depends on speed |
| First open | The sheets, the columns, the first page, and the list of what agents did |

Money in the test data is a multiple of 0.25. Sums of such numbers are exact, so they are the
same whatever order the engine adds them in. Ids of added rows count from the first added row,
because an undo does not give ids back.

### The small Table

The big Table has no empty cells, and its rows are in the order of their numbers. The small one
(3,000 rows, step `kinds`) has what is missing there: empty cells in every kind of column,
negative numbers, cents that a DOUBLE cannot hold exactly, integers beyond 2^53, decimals, dates,
true and false, equal values, text with commas, quotes and line breaks, other alphabets, and text
of 20,000 characters. No column is in order.

It is imported, sorted by each column both ways, filtered, exported in both formats and read
back, edited in a plain, a sorted and a filtered view, undone, and used in formulas. Every row
is compared with what `kinds.mjs` works out by itself, so a result that is wrong in both versions
is found too. After a CSV export the values that come back are only compared between runs and
versions, apart from the order of the rows: CSV does not tell an empty cell from empty text.

All of it is exact, with one exception. The last digits of a sum or average of inexact numbers
depend on the order of adding. Such a result may be off by 1e-12 of the sum of the absolute
values. The expected number goes into the checksum, not the shown one.

Not covered:

- Sorts by more than two columns, and Tables with more kinds of columns than these.
- A change of the last digits of an inexact sum within the tolerance.
- What a person sees: the browser is not started.
- Cold disks. `server_start` has a time and no checksum.

## Statements behind an operation

`statements.mjs` needs a program that prints its statements. That is a build feature,
`sql-profile`. It is off by default and must stay off in releases, because the statements hold
values from cells. It also needs `ALEPHGRID_SQL_PROFILE` in the environment, which the script
sets.

```sh
cargo build -p alephgrid-server --features sql-profile
node tools/bench/statements.mjs --bin target/debug/alephgrid --rows 2000000 --out DIR
```

It writes `statements-<operation>.txt` for each operation: the statements in the order they
ended, and the plan of the slowest one. Times of a debug build are good for shares and plans,
not for comparing with a release.
