# Agent benchmark

What does an AI agent gain from working on a big table through Alephgrid's MCP tools, compared
with the same agent that gets the data file? This kit measures it for each question:

- the tokens the agent used;
- the time it took;
- whether the answer is right.

The claim to test: an agent with a file pulls far too much data into its context, and through
Alephgrid it gets a description, samples and small results instead. **No AI agent has been run
with this kit yet.** The numbers below come from scripts. They show that the kit works and how
many bytes the MCP tools give back. They do not show that the claim is true.

You need Node 22 or later and the `alephgrid` program, on macOS or Linux. There are no packages
to install.

## Run it

```sh
# 1. Make the data, import it and work out the right answers.
node tools/agent-bench/bench.mjs prepare --rows 200000 --data /big/disk/bench

# 2. Prove that everything works. No AI, no cost, about a minute.
node tools/agent-bench/bench.mjs selftest --data /big/disk/bench

# 3. Run the agent: 20 questions, 3 times, in both modes. THIS COSTS MONEY.
#    It stops before the runs together pass 20 USD, so perhaps before all 120 are done.
BENCH_MODEL=... node tools/agent-bench/bench.mjs run --data /big/disk/bench \
  --agent tools/agent-bench/agents/claude-code.json --repeats 3 --max-cost 1 --max-total-cost 20
```

Give `--bin FILE` when `alephgrid` is not on the path. `--help` lists every option. Try one
question first: `--questions q04 --repeats 1 --max-total-cost 2`. `probe` runs only the table of MCP calls, and
`node --test tools/agent-bench/test.mjs` tests the kit without a server.

A run writes to its own folder: `results.md`, `results.json`, `runs.jsonl` (one line per run),
`run.json` (the settings) and `raw/` (all that the agent printed). The connection's token is
taken out of what is saved, and so are the values of the variables that the agent file names in `env`,
when they have 8 characters or more: they become `[token]` and `[secret]`. The kit finds them only as
they are, not when the agent wrote them in another form, and it does not know other secrets of your
computer. So read the raw logs for secrets, names and paths before you publish them.
To add up runs that were made apart, with the same settings: `score DIR DIR --out DIR`.

## The data

One table, `orders`, with made-up orders of 2024 and 2025. The same `--seed` and `--rows` give the
same CSV file, byte for byte.

`order_id`, `ordered_at`, `shipped_on`, `customer_id`, `region`, `product`, `quantity`,
`unit_price`, `status`, `note`

It has the faults of real exports: 1 row in 200 is an exact copy of an earlier one, about 2% of
the rows have no status, and some notes hold commas. Seven customers have a fixed number of rows,
so that fifth place is a tie at every size.

The Parquet file is Alephgrid's own export of the imported CSV file. The workbook that agents see
is imported from that Parquet file.

## The questions and the right answers

`questions.json` holds 20 questions: look-ups and counts (3), filters (2), group and rank (2),
months and days (3), ratios (2), a top five with a tie (1), customers in two periods (2), free
text (1), traps (2), and questions that the data cannot answer (2). In the last two, the right
answer is `NOT IN DATA`.

`prepare` works out each right answer in two ways that share no code: with SQL over the workbook,
and with one pass over the CSV file in JavaScript, with money in whole cents. When they disagree on
any question, it stops with an error and writes no answers. Because the workbook came from the
Parquet file, agreement also says that the three copies hold the same data.

Two rules decide the traps. They are in the prompt or follow from it: every row counts unless the
question says otherwise, and a row with no status is not marked as cancelled.

## The two modes

| | `file` | `alephgrid` |
|---|---|---|
| Working folder | new for each run; holds `orders.csv` and `orders.parquet`, read-only, and nothing else (`--files` picks one) | new for each run; empty |
| Tools | those the agent has itself: a shell, code, reading files | only the MCP server of a running Alephgrid |
| Alephgrid | not running | started by the kit on 127.0.0.1, with the same data already imported |
| Access | the files | a new connection for each run, which reads this one workbook and cannot change it |

Both get the same prompt (`prompt.md`), word for word, as standard input. Each run is a new process
and must be a new session. Rounds take turns at which mode goes first.

The kit cannot take an agent's own tools away. **The command in the agent file must do that**: in
the `alephgrid` mode it must switch off the shell, files and the web. In the `file` mode it must
switch off other MCP servers and the web.

## The agent file

A JSON file says how to start an agent and how to read what it prints. `agents/claude-code.json`
is a worked example for the client that [docs/MCP.md](../../docs/MCP.md) uses. **It has not been
run.** Check its options against your version first.

- `command.file` and `command.alephgrid`: shell commands. These are filled in, with quotes:
  `{prompt_file}`, `{workdir}`, `{mcp_url}`, `{mcp_config}` (a JSON file with `mcpServers`),
  `{max_tokens}`, `{max_cost_usd}`, `{time_limit}`. The connection's token is also in
  `ALEPHGRID_AGENT_TOKEN`. `{data_dir}` and `{kit}` are for the scripted agents only: they lead to the
  right answers.
- `env`: the names of the variables that this agent needs from your environment, such as the one with
  the model's key or the place of the sign-in. See below.
- `price`: USD for a million tokens of each kind that the agent reports: `input`, `cache_write`,
  `cache_read`, `output`. Needed when the agent does not report its cost.
- `output.format`: `text`, `json` (one object) or `jsonl` (one object per line).
- `output.answer`: which object holds the reply, and where in it.
- `output.usage`: where the final counts are: `input`, `cache_write`, `cache_read`, `output`, `cost_usd`.
- `output.live`: the same for each step. With it, the kit can stop a run at its cap.

**What the agent can see of your computer.** It gets only these variables of your environment: `PATH`,
`HOME`, `TMPDIR`, `LANG`, `LC_*`, `TERM`, and those that `env` names. All others are left out, in both
modes. If your agent needs one more, such as a proxy, add its name. This does not protect your files: in
the `file` mode the agent has a shell, and can read every file that the user who runs it can read, and
the variables above. Run it as a user of the computer who has nothing to hide.

## Limits

**For the whole benchmark:** `--max-total-cost USD`. There is no default, and only the scripted agents
of this kit run without it. Before each run, the kit adds the cost so far and `--max-cost`. If the sum
would pass the limit, it stops, scores the runs that were made, and marks the results as not complete.
It prints the total after each run and at the end. The limit is for one `run` command, not for several.

A run counts with the cost that the agent reports, or else with its tokens at the `price` in the agent
file. If the agent reports no cost and the file has no price, the benchmark does not start. A run that
was stopped before it reported its whole use counts as `--max-cost` at least. The limit is as good as
these numbers: set a spending limit at the provider too. The total can be passed only by what the last
run costs above `--max-cost`, and the kit can stop a run only as fast as the agent reports its steps.

**For each run:** `--time-limit` (300 seconds), `--max-tokens` (250,000, with what is read from a cache)
and `--max-cost` (1 USD). The kit stops a run at its time limit. It can stop a run at
its token cap only when the agent reports tokens step by step. A cost is often known only at the end,
so pass `{max_cost_usd}` to the agent too. A run over a cap counts as no answer.

Why 250,000 tokens: that many cost 1 USD at 4 USD for a million tokens of new input, a list price
in December 2026 of a large model that `agents/claude-code.json` can run. Written to a cache or as
output, tokens cost more, and `--max-cost` ends the run first. Read from a cache they cost much
less, so a long run can reach 250,000 tokens well below 1 USD. If runs end "over the cap" at a low
cost, raise `--max-tokens`, for both modes. For a model with another price, divide `--max-cost` by the
price of one token.

## How answers are scored

The agent ends with a line `ANSWER: ` and JSON. Numbers have a tolerance for each question, lists
must be in order, and sets must hold the same items. Each run is right, wrong, or no answer (out of
time, over a cap, failed, or no such line). Medians are over all runs, not only over right ones.
Tokens come in two counts:

- **New tokens**: input that was not read from a cache, input written to a cache, and output. This
  is closest to "how much was pulled in".
- **All tokens**: the same and what was read from a cache. Agents send the whole conversation again
  at each step, so this grows with the number of steps.

## What is not fair, and what the kit does about it

- **We wrote both the tool and the test.** The questions suit SQL, and so does Alephgrid. The kit
  publishes the questions, the right answers and the raw logs. Add your own questions.
- **The tools in the `file` mode decide much.** An agent whose computer has a good query program for
  Parquet files can write the same SQL and get small results too. With only a shell that is harder.
  Write down what was installed, and publish it with the results.
- **Importing is not free.** It is done before the clock starts. `manifest.json` has the seconds.
  Reading the file is on the clock in the `file` mode.
- **The MCP tools have a fixed cost.** Their descriptions are in the context of every session. The
  kit does not take that out of the counts.
- **The prompt.** It is the same in both modes, and names both ways to reach the table. Another
  wording can change the results of either mode.
- **Caching.** Providers charge less for text they have seen lately, and later runs gain from it.
  Hence the two counts, and the modes take turns. The operating system also keeps files in memory.
- **Models vary.** Use at least 3 repeats, better 5, and look at the spread in `runs.jsonl`. A
  difference of one or two questions is noise.
- **Settings of the person.** Instructions, memory and plug-ins of your own account reach the agent
  in both modes. Use a clean account on the computer.
- **An agent with a shell can look around.** The right answers are outside its folder, but on the same
  disk. A run whose output names `truth.json` or `questions.json` is flagged. For results you publish,
  run the agent as another user of the computer who cannot read the `--data` folder.

## What the numbers will show, and what not

They will show how one agent with one model did on these questions, this table and this computer.
They will not show how agents do on several tables, on messy names, on writing data, or on
questions that need judgement. They say nothing about other models. If the `file` mode wins on
some questions, publish that too.

## What the MCP tools give back (measured)

`probe` answers every question with a script over MCP: a new connection, `list_workbooks`,
`describe_workbook`, then one call. All 20 are right at both sizes. The script knows the SQL. A real
agent will need more calls. Bytes are the text parts of the replies.

Alephgrid 0.6.0, seed 1, Apple M2 with 8 GB, `--memory-budget 1GB`, 28 December 2026:

| Question | Kind | Calls after the first two | Bytes of that reply, 200,000 rows | 2,000,000 rows | Bytes in all, 2,000,000 rows |
|---|---|---|---|---|---|
| q01 | look-up | `preview_table` | 1,015 | 1,015 | 3,126 |
| q02 | count | none | – | – | 2,111 |
| q03 | look-up | `run_query` | 891 | 891 | 3,002 |
| q04 | filter | `run_query` | 1,027 | 1,028 | 3,139 |
| q05 | filter | `run_query` | 1,042 | 1,043 | 3,154 |
| q06 | group and rank | `run_query` | 1,080 | 1,080 | 3,191 |
| q07 | group and rank | `run_query` | 966 | 965 | 3,076 |
| q08 | time series | `run_query` | 1,260 | 1,263 | 3,374 |
| q09 | time series | `run_query` | 958 | 959 | 3,070 |
| q10 | time series | `run_query` | 1,074 | 1,074 | 3,185 |
| q11 | ratio | `run_query` | 1,016 | 1,014 | 3,125 |
| q12 | ratio | `run_query` | 1,074 | 1,074 | 3,185 |
| q13 | top five with a tie | `run_query` | 1,070 | 1,070 | 3,181 |
| q14 | customers in two periods | `run_query` | 1,014 | 1,015 | 3,126 |
| q15 | customers in two periods | `run_query` | 994 | 995 | 3,106 |
| q16 | free text | `run_query` | 901 | 902 | 3,013 |
| q17 | trap: repeated rows, end of month | `run_query` | 1,040 | 1,040 | 3,151 |
| q18 | trap: empty values | `run_query` | 975 | 976 | 3,087 |
| q19 | the data does not say | none | – | – | 2,111 |
| q20 | the data does not say | none | – | – | 2,111 |

- `list_workbooks` gives 158 bytes and `describe_workbook` 1,953. Ten times the rows changed no
  reply by more than 4 bytes.
- The fixed cost is larger than any session: the list of tools is 30,508 bytes, and the server's
  introduction 2,106.
- A careless `SELECT *` gives 15,155 bytes: the first 100 rows, and a handle for more.
- Median times at 200,000 and 2,000,000 rows: `describe_workbook` 112 and 369 ms, `run_query` 52 and
  77 ms.

## Disk and memory

| Rows | CSV | Parquet | Kept after `prepare` | Most disk during `prepare` | Time of `prepare` |
|---|---|---|---|---|---|
| 200,000 | 25 MB | 4 MB | 75 MB | not measured | 3 s |
| 2,000,000 | 248 MB | 38 MB | 370 MB | about 550 MB | 17 s |
| 20,000,000 (estimate) | 2.5 GB | 0.4 GB | 4 GB | 6 GB | 3 to 5 minutes |
| 100,000,000 (estimate) | 12.4 GB | 2 GB | 19 GB | 28 GB | 15 to 30 minutes |

The estimates only multiply the row for 2,000,000. Have half as much again free. The kit itself
needs little memory: about 0.4 GB at 100,000,000 rows, by the size of its arrays. The server's memory
is `--memory` (1 GB) for the database and some more for the rest. It was enough at 2,000,000 rows. For
20,000,000 rows and more, plan 4 GB or more: this is a guess, not a measurement. Raise
`--time-limit` too, or slow reading will count as no answer.
