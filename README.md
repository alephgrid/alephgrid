<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/brand/alephgrid-horizontal-inverse.svg">
  <img src="assets/brand/alephgrid-horizontal-primary.svg" alt="Alephgrid" width="340">
</picture>

<h3>An open-source spreadsheet for big data that your AI agents can work in too.</h3>

<p>
<a href="https://github.com/alephgrid/alephgrid/stargazers"><img src="https://img.shields.io/github/stars/alephgrid/alephgrid?style=flat-square&labelColor=18181b&color=0a7a53&logo=github&logoColor=fafafa" alt="GitHub stars"></a>
<a href="https://github.com/alephgrid/alephgrid/releases"><img src="https://img.shields.io/github/v/release/alephgrid/alephgrid?style=flat-square&labelColor=18181b&color=0a7a53" alt="Latest release"></a>
<a href="https://app.circleci.com/pipelines/github/alephgrid/alephgrid?branch=main"><img src="https://img.shields.io/github/checks-status/alephgrid/alephgrid/main?style=flat-square&labelColor=18181b&label=tests&logo=circleci&logoColor=fafafa" alt="Tests on main, run on CircleCI"></a>
<a href="https://www.npmjs.com/package/alephgrid"><img src="https://img.shields.io/npm/v/alephgrid?style=flat-square&labelColor=18181b&color=3f3f46&label=npm" alt="npm version"></a>
<a href="https://pypi.org/project/alephgrid/"><img src="https://img.shields.io/pypi/v/alephgrid?style=flat-square&labelColor=18181b&color=3f3f46&label=pypi" alt="PyPI version"></a>
<a href="LICENSE"><img src="https://img.shields.io/badge/licence-Apache--2.0-3f3f46?style=flat-square&labelColor=18181b" alt="Licence: Apache-2.0"></a>
<a href="https://registry.modelcontextprotocol.io/?q=alephgrid"><img src="https://img.shields.io/badge/MCP_registry-listed-0a7a53?style=flat-square&labelColor=18181b&logo=modelcontextprotocol&logoColor=fafafa" alt="Listed in the MCP registry"></a>
<a href="https://glama.ai/mcp/servers/alephgrid/alephgrid"><img src="https://glama.ai/mcp/servers/alephgrid/alephgrid/badges/score.svg" height="20" alt="Alephgrid MCP server: quality and maintenance score on Glama"></a>
<img src="https://img.shields.io/badge/built_with-Rust_+_TypeScript-3f3f46?style=flat-square&labelColor=18181b&logo=rust&logoColor=fafafa" alt="Built with Rust and TypeScript">
</p>

<p>
<a href="https://alephgrid.dev"><b>Website</b></a> ·
<a href="docs/README.md">Documentation</a> ·
<a href="#quick-start">Quick start</a> ·
<a href="docs/MCP.md">Connect an agent</a> ·
<a href="#how-it-is-built">How it is built</a>
</p>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/hero-dark.gif">
  <img src="docs/assets/readme/hero-light.gif" width="100%" alt="From Home, a workbook of 10,000,000 made-up flights opens. The grid scrolls past row five million, a filter keeps 500,089 rows, and Summarize makes a table by carrier and then a column chart.">
</picture>

</div>

It runs on your computer or your server, as one program. Your data stays there.

<div align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/explainer-dark.svg">
  <img src="docs/assets/readme/explainer-light.svg" width="100%" alt="Rows flow from a file and a Postgres database into a sheet. A formula adds them up. An agent asks to delete a test row, and the row goes only after a person ticks yes.">
</picture>
</div>

## Get data in

Open a CSV, Parquet, Arrow, JSON or XLSX file, or connect to Postgres. You see the first rows
and the column types before anything is added.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/getdata-dark.gif">
  <img src="docs/assets/readme/getdata-light.gif" width="100%" alt="Get data shows a place to drop a file, then a connected Postgres database with five tables. The orders table is chosen, its columns and types are shown, and it opens as a read-only table of 250,000 rows.">
</picture>

## Use formulas on whole tables

A table and ordinary cells share one grid. `SUMIFS`, `XLOOKUP` and others can read a whole
column by name. Edit a cell, and the totals follow.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/formula-dark.gif">
  <img src="docs/assets/readme/formula-light.gif" width="100%" alt="A SUMIFS formula is typed beside an orders table and filled down for four regions. One quantity is changed from 10 to 500, and the total for North goes from 6441 to 6931.">
</picture>

## Let your agent work in the sheet

Any [MCP](docs/MCP.md) client can read a workbook, fill cells, add columns and make charts.
On your own computer, a small change that can be undone applies at once, with a blue mark. A
delete or a large overwrite waits for you. On a team server, every change waits until an owner
allows more. The server decides, not the agent.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/agent-dark.gif">
  <img src="docs/assets/readme/agent-light.gif" width="100%" alt="An agent adds a total column, which applies with a mark and an Undo. Then it asks to delete six orders. The rows are outlined in red, and the person clicks Keep rows.">
</picture>

<sub>All pictures are recordings of the app with made-up data. Waiting time is cut. The agent here is a small script that speaks MCP.</sub>

<!-- mcp-name: dev.alephgrid/alephgrid -->
## Quick start

One command, on macOS, Linux and Windows (on Windows, 0.6.0 and earlier need Docker or WSL). Nothing
to build.

```sh
npx alephgrid        # or: uvx alephgrid
brew install alephgrid/tap/alephgrid   # Homebrew, then run: alephgrid
```

It opens http://127.0.0.1:7878. Choose **Sample: US flights** for 10 million rows to try. With Docker:

```sh
docker run -p 127.0.0.1:7878:7878 -v alephgrid-data:/data ghcr.io/alephgrid/alephgrid
```

**Windows without npm or Python.** In PowerShell, with the version you want in place of both `X.Y.Z`
(see [Releases](https://github.com/alephgrid/alephgrid/releases); versions after 0.6.0 have a Windows build):

```powershell
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/alephgrid/alephgrid/vX.Y.Z/tools/install.ps1))) -Version X.Y.Z
```

It checks the download's SHA-256 and needs no administrator rights. The Windows program is not
code-signed yet, so Windows may warn about it: [what you will see, and what is different on
Windows](docs/OPERATIONS.md#windows).

**Check a download** (releases after 0.7.0) with [cosign](https://github.com/sigstore/cosign), for
example `SHA256SUMS`; [more, and what it shows](docs/OPERATIONS.md#check-who-built-a-download):
`cosign verify-blob --bundle SHA256SUMS.sigstore.json --certificate-identity https://circleci.com/api/v2/projects/c4504935-cf49-492d-b833-4af3ee0f2dde/pipeline-definitions/266aeef3-3829-5fe0-adeb-65a667c49bf3 --certificate-oidc-issuer https://oidc.circleci.com/org/88c3dc48-7d14-428d-9f5d-0e4a1c7c2a39 SHA256SUMS`

To let an agent in, open a workbook, choose **Connect agent**, and copy the command it shows. For
Claude Code it looks like this:

```sh
claude mcp add --transport http alephgrid http://127.0.0.1:7878/mcp \
  --header "Authorization: Bearer YOUR_KEY"
```

`alephgrid --help` lists every option. What an agent reads goes to its model provider, under that provider's terms.

**From source.** You need Rust 1.89 or newer and Node 20 or newer. The first build compiles DuckDB
and takes several minutes.

```sh
git clone https://github.com/alephgrid/alephgrid && cd alephgrid
(cd web && npm install && npm run build)
cargo build --release
./target/release/alephgrid            # opens http://127.0.0.1:7878
```

## How it is built

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/architecture-dark.svg">
  <img src="docs/assets/readme/architecture-light.svg" width="100%" alt="The browser talks to the Alephgrid server over HTTP and WebSocket, and AI agents talk to it over MCP. An agent's changes pass a write policy: small, undoable ones apply, and deletes and large overwrites wait for a person. The engine keeps each workbook in one file, with DuckDB for tables, IronCalc for sheets and formulas, and a history. Data comes from files, Postgres and ADBC drivers.">
</picture>

More in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## What works today

- **Big tables:** scroll, sort, filter with counts, find and edit. Measured at 100 million rows on a 16 GB machine and at
  1 billion rows on a 128 GB server: a page of rows shows in under 0.1 s at every size. [All numbers and limits](https://alephgrid.dev/performance/).
- **Sheets:** formats, charts, merged cells, frozen panes, comments, XLSX and ODS in and out.
- **Formulas:** 561 functions, checked by [2,510 test cases](docs/FORMULA_SCOREBOARD.md), and [your own](docs/FUNCTIONS.md) in formulas, SQL or Python.
- **Analysis:** summaries, pivots and charts without SQL, and a SQL workspace when you want one.
- **Data:** files, connected Postgres and [MySQL](docs/MYSQL.md) tables, edits [sent back to Postgres](docs/SHEET_TOOLS.md#connected-tables) after you review them, and [ADBC drivers](docs/ADBC_AND_ARROW.md) that you allow.
- **Agents:** [MCP tools](docs/MCP.md) to read and change a workbook, with undo, stop and a feed of every step.
- **Assistant:** ask about the open workbook, or for a change, on your own Anthropic API key. [What is sent](docs/SECURITY.md#the-built-in-assistant).
- **Teams:** [accounts, spaces, roles and single sign-on](docs/TEAMS.md), and live editing together.

**In progress:** more databases and more grid tools. What is missing is listed in
[docs/SPREADSHEET_FEATURES.md](docs/SPREADSHEET_FEATURES.md).

## More

[Documentation](docs/README.md) · [Run a server](docs/OPERATIONS.md) · [Contributing](CONTRIBUTING.md) · [Security policy](SECURITY.md) · [Code of conduct](CODE_OF_CONDUCT.md) · [Changelog](CHANGELOG.md)

[Apache-2.0](LICENSE), every feature included. Started by [Sparsh Prakash](https://sparsh.build) and built with its contributors.
