# Roadmap

What 0.5.0 ships is in [CHANGELOG.md](../CHANGELOG.md) and, feature by feature, in
[SPREADSHEET_FEATURES.md](SPREADSHEET_FEATURES.md). The technical constraints for the planned work
are in [ARCHITECTURE.md](ARCHITECTURE.md#planned-connected-data-clusters-and-extensions).
Nothing below is finished. Where a first part exists, the item says so.

## Next, after 0.5.0

1. **S3 data** (phase 10). Parquet on S3 and Iceberg catalogs can be read today as an
   experiment (`--features warehouses`). They have to be proven against the real services.
2. **More databases.** Postgres is connected and can take changes back, and MySQL is read only.
   MariaDB and Amazon Redshift are written but have to be tried. So is write-back to Snowflake,
   BigQuery, Salesforce, Google Sheets and Excel online. Other databases follow.
3. **Operations and performance**: per-query diagnostics, background jobs that survive restarts,
   measured caching and a faster wire format for wide results. Each change ships only with a
   before/after measurement.
4. **Kubernetes** (phase 11). Several servers can share a Postgres control database today
   (`--control-db`). Still to do: workbooks placed on workers automatically, one owner per workbook,
   a Helm chart, and recovery that refuses writes when ownership is uncertain.
5. **Extensions** (phase E): published contracts for runtime providers, data connectors and
   function runtimes, with conformance tests.

Packaging follows the release: Homebrew and WinGet, signed macOS binaries and a native Windows
build are not done yet.

## Being considered

Each needs demand and an evaluation before it is planned: Google Cloud Storage and Azure,
DuckLake snapshots (needed to replay agent results against old data), a desktop app, a browser-only
mode for small files, Python notebooks, an add-in for using Alephgrid functions in Excel, and more
model providers for the built-in assistant.

## Not planned

Printing and page setup, and macros or VBA. See
[SPREADSHEET_FEATURES.md](SPREADSHEET_FEATURES.md#sheets-files-and-collaboration).
