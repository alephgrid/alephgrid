# Roadmap

What each release brought is in [CHANGELOG.md](../CHANGELOG.md) and, feature by feature, in
[SPREADSHEET_FEATURES.md](SPREADSHEET_FEATURES.md). Bugs we know of are
[on GitHub](https://github.com/alephgrid/alephgrid/issues?q=is%3Aissue+is%3Aopen+label%3Abug). The
technical constraints for the planned work are in
[ARCHITECTURE.md](ARCHITECTURE.md#planned-connected-data-clusters-and-extensions). Nothing below is
finished. Where a first part exists, the item says so.

## Next, after 0.7

1. **Numbers you can trust.** A number that is older than the cells it depends on has to say so, for
   people and for agents. Most of this is done. What is left is in the list of bugs, for example with
   manual calculation (#392) and in workbooks with more than 300,000 formulas (#414).
2. **Speed with big Tables**: sorting, importing, exporting, editing, many formulas over one Table, and
   what an agent's question costs (#262 to #280). Each change ships only with a measurement before
   and after.
3. **S3 data** (phase 10). Parquet on S3 and Iceberg catalogs can be read today as an
   experiment (`--features warehouses`). They have to be proven against the real services.
4. **More databases.** Postgres is connected and can take changes back, and MySQL is read only.
   MariaDB and Amazon Redshift are written but have to be tried. So is write-back to Snowflake,
   BigQuery, Salesforce, Google Sheets and Excel online. Other databases follow.
5. **Operations**: background jobs that survive restarts, and a faster wire format for wide results.
6. **Kubernetes** (phase 11). Several servers can share a Postgres control database today
   (`--control-db`). Still to do: workbooks placed on workers automatically, one owner per workbook,
   a Helm chart, and recovery that refuses writes when ownership is uncertain.
7. **Extensions** (phase E): published contracts for runtime providers, data connectors and
   function runtimes, with conformance tests.

## Installing

Alephgrid comes through an install script, npm, PyPI, Homebrew, Docker and as files for macOS, Linux and
Windows. winget and Scoop for Windows are being prepared. From 0.7.1 on, the release files carry a signature that anyone
can check ([how](OPERATIONS.md#check-who-built-a-download)). They have no certificate from Apple or
Microsoft, so macOS and Windows warn about a file that you download with a browser. An install by
command gives no such warning. On Windows 11, Smart App Control can still block the program.

## Being considered

Each needs demand and an evaluation before it is planned: Google Cloud Storage and Azure,
DuckLake snapshots (needed to replay agent results against old data), a desktop app, a browser-only
mode for small files, Python notebooks, an add-in for using Alephgrid functions in Excel, and more
model providers for the built-in assistant.

## Not planned

Macros or VBA. See
[SPREADSHEET_FEATURES.md](SPREADSHEET_FEATURES.md#sheets-files-and-collaboration).
