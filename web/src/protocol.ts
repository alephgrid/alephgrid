// Generated from the Rust types in crates/alephgrid-core and crates/alephgrid-server.
// Do not edit: run `UPDATE_BINDINGS=1 cargo test -p alephgrid-server --test protocol`.

/** A cell as sent by the server: integers beyond ±(2^53 - 1) and decimals arrive as exact strings. */
export type CellValue = string | number | boolean | null;

/** One rendered sheet cell: [display, align, input?]; input is present when it differs from display. */
export type SheetCell = [string, Align, string?];

/** A WebSocket request frame. `mutation_id` makes a retried change apply once; `timeout_ms` caps the wait. */
export type Request = Op & { id: number; mutation_id?: string; timeout_ms?: number };

/** Machine-readable reason of a failed request. */
export type ErrorCode = "overloaded" | "deadline_exceeded" | "cancelled" | "too_large" | "capacity" | "unavailable"
  | "not_allowed" | "sql_change" | "bad_parameter" | "schema_changed"
  | "unauthenticated" | "forbidden" | "not_found" | "bad_request" | "quota" | "conflict";

/** A WebSocket reply frame. Changes carry the revision they committed as (`replayed` for a retry already applied).
 *  A `conflict` with `moved` addressed rows, columns or cells that moved or are gone: refresh, nothing to overwrite. */
export type Reply =
  | { id: number; ok: true; result: unknown; revision?: number; replayed?: boolean }
  | { id: number | null; ok: false; error: string; code?: ErrorCode; moved?: boolean };

/** Pushed after connecting. */
export type Hello = { event: "hello"; session: number; workbook: WorkbookMeta; revision: number; role: SpaceRole };

export type PublicVerification = { receipt: PublicReceipt, 
/**
 * The receipt's log entry, exactly the text hashed into the Merkle leaf
 * (`tlog::leaf_entry`): sequence, time, kind, hash, and the salted fingerprint of the
 * space, workbook and actor (the salt is not sent). v1 entries name those ids.
 */
leaf: string, 
/**
 * The latest published checkpoint.
 */
checkpoint?: PublicCheckpoint, 
/**
 * The leaf (`from` = seq - 1) in the tree of the latest checkpoint.
 */
inclusion?: PublicProof, 
/**
 * The first checkpoint that held the receipt, when older than the latest.
 */
first_checkpoint?: PublicCheckpoint, 
/**
 * From the first checkpoint to the latest: the log was only appended to since.
 */
consistency?: PublicProof, log_key?: PublicLogKey, witnesses: Array<PublicWitness>, witness_quorum: number, 
/**
 * The server sends sealed checkpoints to a public anchor (a time-stamping authority or
 * OpenTimestamps). False: anchors are not configured, which the page says in words.
 */
anchors_configured: boolean, anchors: Array<PublicAnchor>, };

export type PublicReceipt = { hash: string, seq: number, at_ms: number, 
/**
 * The ledger's kind: `change` or `decision`.
 */
kind: string, 
/**
 * The kind in words: "Applied change", "Revert", "Decision: rejected".
 */
kind_text: string, 
/**
 * One sentence of what happened.
 */
summary: string, 
/**
 * The approval rule and how it was met, one sentence each.
 */
rule: Array<string>, 
/**
 * The approval rule's digest (its exact text, hashed), when one applied.
 */
rule_digest?: string, signer: PublicParty, proposer?: PublicParty, commit?: PublicCommit, names?: PublicNames, };

export type PublicParty = { 
/**
 * `person`, `agent`, `rule`, `token`, `operator`, `server` or `other`.
 */
kind: string, 
/**
 * A stable label made with the server's keyed hash, e.g. `Person 7F3A-21C9`.
 */
label: string, };

export type PublicCommit = { 
/**
 * `postgres`, `snowflake`, `bigquery`, `salesforce`.
 */
target: string, 
/**
 * The target's own id of the commit (a Postgres transaction id, a query or job id).
 */
commit_id?: string, 
/**
 * When the target committed it, by its own clock.
 */
committed_at?: string, 
/**
 * A log position at or after the commit (Postgres: the WAL position).
 */
log_position?: string, 
/**
 * How the server knows, in words.
 */
evidence: string, 
/**
 * What was written (`schema.table`): only when the space shows names.
 */
object?: string, };

export type PublicNames = { workbook?: string, tables: Array<string>, rule?: string, };

export type PublicCheckpoint = { size: number, at_ms: number, 
/**
 * The signed note, cosignature lines included, exactly as `/log/checkpoint` serves it.
 */
note: string, cosigned_by: Array<PublicCosigner>, };

export type PublicCosigner = { witness: string, at_ms: number, };

export type PublicProof = { from: number, size: number, proof: Array<string>, };

export type PublicLogKey = { origin: string, 
/**
 * C2SP verifier key: `origin+keyid+base64(0x01 || key)`.
 */
verifier_key: string, };

export type PublicWitness = { name: string, 
/**
 * C2SP verifier key: `name+keyid+base64(0x04 || key)`.
 */
key: string, };

export type PublicAnchor = { 
/**
 * `rfc3161` or `opentimestamps`.
 */
kind: string, service: string, state: string, size: number, digest: string, at_ms: number, };

export type Rule = { "kind": "one_of", values: Array<string>, } | { "kind": "between", min?: number, max?: number, } | { "kind": "whole", min?: number, max?: number, } | { "kind": "date", min?: string, max?: string, } | { "kind": "text", min?: number, max?: number, contains?: string, } | { "kind": "required" };

export type Validation = { column: string, rule: Rule, 
/**
 * Allow what breaks the rule; it is counted and shown, not refused.
 */
warn?: boolean, };

export type ValidationReport = { rules: Array<Validation>, 
/**
 * Rows breaking each rule now, in rule order.
 */
violations: Array<number>, };

export type Transform = { "kind": "dedupe", keys: Array<string>, } | { "kind": "split", column: string, delimiter: string, parts: number, } | { "kind": "trim", column: string, inner: boolean, } | { "kind": "convert", column: string, to: string, };

export type TransformPreview = { 
/**
 * The first rows of the result.
 */
sample: QueryPreview, 
/**
 * Rows the result would have.
 */
rows: number, 
/**
 * Rows left out (dedupe) or values that did not convert (convert).
 */
affected: number, };

export type FormulaInspection = { table: string, column: string, formula: string, 
/**
 * Columns of the table itself, whole columns of other tables, and sheet cells it reads.
 */
reads_columns: Array<string>, reads_tables: Array<string>, reads_cells: Array<string>, 
/**
 * Formula columns (`table.column`) and sheet cells that read this column.
 */
read_by: Array<string>, 
/**
 * How it is evaluated: `lookup join`, `aggregate join`, `nearest-match join`, `row
 * expression`.
 */
plan: Array<string>, 
/**
 * Rows of the table whose value is an error, by code.
 */
errors: Array<[string, number]>, };

export type Aggregate = "count" | "sum" | "average" | "min" | "max" | "count_distinct";

export type Pivot = { column: string, values: Array<string | null>, };

export type PivotSource = { "from": "table", table: string, } | { "from": "cells", sheet_id: number, area: CellArea, };

export type PivotSort = { descending: boolean, 
/**
 * The value to go by, by its place in the list of values.
 */
value?: number, };

export type PivotField = { column: string, 
/**
 * The items to keep (`null`: blank); without it, all of them.
 */
items?: Array<string | null>, sort?: PivotSort, };

export type PivotShow = "plain" | "percent_of_total" | "percent_of_row" | "percent_of_column";

export type PivotValue = { aggregate: Aggregate, 
/**
 * The column it sums up; none counts rows.
 */
column?: string, name?: string, 
/**
 * A number format, as for cells.
 */
format?: string, show?: PivotShow, };

export type PivotSpec = { source: PivotSource, rows: Array<PivotField>, columns: Array<PivotField>, values: Array<PivotValue>, filters: Array<PivotField>, 
/**
 * A line under the rows of each outer row field.
 */
subtotals: boolean, 
/**
 * The last row: totals of the columns.
 */
total_row: boolean, 
/**
 * The last column: totals of the rows.
 */
total_column: boolean, 
/**
 * Read only the rows that the slicers of its Table keep.
 */
slicers: boolean, };

export type PlacedPivot = { id: string, sheet: number, 
/**
 * Its first cell.
 */
row: number, column: number, 
/**
 * The cells it fills.
 */
area: CellArea, spec: PivotSpec, 
/**
 * Its source in words: a table's name, or `Sheet1!A1:D20`.
 */
source_name: string, 
/**
 * Its source changed since, and is too large to be read after every change.
 */
stale: boolean, 
/**
 * Why it still shows an earlier result.
 */
problem?: string, refreshed_at: number, };

export type TableUse = { 
/**
 * Formulas elsewhere: cells (`Sheet1!A10`) and columns of other tables (`invoices[total]`).
 * While there are any, the table cannot be deleted.
 */
formulas: Array<string>, 
/**
 * First cells of the pivot tables, charts and slicers that read it.
 */
pivots: Array<string>, charts: Array<string>, slicers: Array<string>, 
/**
 * Names of the saved queries that read it.
 */
queries: Array<string>, 
/**
 * Names of the saved analyses that read it.
 */
analyses: Array<string>, 
/**
 * Tables made from it by a query, which can no longer be refreshed without it.
 */
results: Array<string>, };

export type PivotColumn = { name: string, kind: Kind, };

export type PivotItems = { items: Array<string | null>, 
/**
 * There are more.
 */
truncated: boolean, };

export type PivotRows = { 
/**
 * What was asked for: `region: East, year: 2026`.
 */
title: string, 
/**
 * The rows of a Table, as a view to open.
 */
view?: ViewSpec, 
/**
 * The rows of a range, the first [`MAX_PIVOT_ROWS`] of them.
 */
columns: Array<string>, rows: Array<Array<string | null>>, total: number, };

export type Measure = { aggregate: Aggregate, value?: string, name: string, };

export type Calculated = { name: string, formula: string, };

export type ChartKind = "bar" | "line" | "scatter" | "column" | "area" | "pie";

export type Slicer = { table: string, column: string, values: Array<string | null>, };

export type Tile = { analysis: string, x: number, y: number, w: number, h: number, };

export type Dashboard = { id: string, name: string, tiles: Array<Tile>, slicers: Array<Slicer>, };

export type TileResult = { tile: Tile, analysis?: SavedAnalysis, result?: AnalysisResult, 
/**
 * Why the tile shows nothing (a deleted analysis, a renamed column, …).
 */
error?: string, };

export type DashboardResult = { dashboard: Dashboard, tiles: Array<TileResult>, };

export type JoinKind = "inner" | "left";

export type AnalysisSpec = { "kind": "summary", table: string, groups: Array<string>, aggregate: Aggregate, value: string | null, pivot: Pivot | null, } | { "kind": "join", left: string, right: string, left_key: string, right_key: string, join: JoinKind, } | { "kind": "profile", table: string, columns: Array<string>, } | { "kind": "report", table: string, groups: Array<string>, measures: Array<Measure>, calculated: Array<Calculated>, totals: boolean, filters: Array<Filter>, pivot?: Pivot, };

export type AnalysisResult = { result: QueryResult, diagnostics: QueryResult | null, };

export type SavedAnalysis = { id: string, name: string, spec: AnalysisSpec, chart: boolean, 
/**
 * How a chart draws it (F.11): bars (default), lines or points.
 */
chart_kind: ChartKind, };

export type ReplaceSpec = { table: string, 
/**
 * The one column to replace in. It is refused when its values cannot be replaced.
 */
column?: string, 
/**
 * The columns to replace in; those that cannot be are skipped, and the reply says why.
 * Without this and `column`: every column, or with `rows` every column the view shows.
 */
columns?: Array<string>, find: string, replacement: string, 
/**
 * Whether capital letters count: they do unless this is false.
 */
match_case?: boolean, 
/**
 * Only the records at these rows of a view; without it, every record of the table.
 */
rows?: ReplaceRows, };

export type ReplaceRows = { view_id: number, start: number, count: number, };

export type SkippedColumn = { column: string, 
/**
 * Why, as a sentence for people.
 */
reason: string, };

export type ReplacePreview = { 
/**
 * Cells that hold the text.
 */
matches: number, 
/**
 * The first 50 of them: `before`, `after` (1,000 characters of each) and `column`.
 */
sample: QueryResult, skipped: Array<SkippedColumn>, };

export type ReplaceOutcome = { table: string, 
/**
 * Records it changed.
 */
rows: number, 
/**
 * Cells it changed. An undo counts records only, and gives their number here too.
 */
cells: number, undo_revision: number, skipped: Array<SkippedColumn>, };

export type DisplayKind = "general" | "number" | "percent" | "currency" | "date" | "datetime";

export type DisplayFormat = { kind: DisplayKind, decimals: number, locale: string, timezone: string, 
/**
 * A number without marks between its thousands (`1234.5`): the code `0`, not `#,##0`.
 */
plain?: boolean, 
/**
 * The symbol of a currency format, `$` when absent.
 */
symbol?: string, };

export type Condition = "greater" | "less" | "equal" | "empty";

export type ColorRule = { column: string, condition: Condition, value: number, color: string, };

export type Presentation = { hidden: Array<string>, frozen: number, formats: { [key in string]: DisplayFormat }, rules: Array<ColorRule>, 
/**
 * Text formats by column: bold, italic, underline, strikethrough, colours, alignment and
 * wrapping (see `tablelook.rs`, as for the rest).
 */
styles?: { [key in string]: CellStyle }, 
/**
 * Colour rules of columns.
 */
colors?: Array<ColumnColorRule>, 
/**
 * The row of totals, by column. It is shown while it names one.
 */
totals?: { [key in string]: TotalKind }, style?: TableStyle, 
/**
 * The first column in bold.
 */
bold_first?: boolean, };

export type ColumnColorRule = { column: string, condition: ColumnCondition, 
/**
 * A number, a date, words, how many (`10`, or `10%`), or a formula over the row
 * (`=[@amount]>[@limit]`).
 */
value: string, 
/**
 * The other end of `between`.
 */
and?: string, color: string, scale?: ColorScale, bar?: DataBar, };

export type ColumnCondition = "greater" | "less" | "between" | "equal" | "contains" | "empty" | "not_empty" | "duplicate" | "unique" | "top" | "bottom" | "above_average" | "below_average" | "formula" | "scale" | "bar";

export type TableStyle = "banded" | "accent" | "accent_banded";

export type TotalKind = "sum" | "average" | "count" | "min" | "max";

export type ColumnRuleValue = { 
/**
 * Which rule, by position in the Table's `colors`.
 */
rule: number, 
/**
 * The average, or the last value that is still in the top or bottom: as the grid holds
 * values.
 */
at?: string | number, 
/**
 * The points of a scale or the ends of a bar.
 */
low?: number, mid?: number, high?: number, };

export type ColumnRuleMarks = { rule: number, records: number[], 
/**
 * Why the rule cannot be worked out any more, such as a column its formula reads.
 */
problem?: string, };

export type ColumnTotal = { column: string, kind: TotalKind, 
/**
 * As the grid holds values; `null` when there is nothing to add up.
 */
value: string | number | null, };

export type SheetSlicer = { 
/**
 * Unique within the sheet.
 */
slicer: string, table: string, 
/**
 * The column whose values it lists. A deleted column keeps a name no column can have,
 * until its deletion is undone.
 */
column: string, place: SlicerPlace, };

export type SlicerPlace = { row: number, column: number, width: number, height: number, };

export type RangeTable = { table: TableInfo, 
/**
 * The Table stands where the cells were. Otherwise it is on a sheet of its own, and the
 * cells are as they were: a Table owns whole columns from row 1, and there was something
 * else in these, or the range began lower.
 */
in_place: boolean, };

export type TableRange = { sheet: number, area: CellArea, };

export type ResultType = "number" | "text" | "boolean";

export type ArgumentType = "any" | "number" | "text" | "boolean" | "date";

export type RuntimeIdentity = { 
/**
 * `python`.
 */
kind: string, 
/**
 * Content hash of its manifest (interpreter version, packages and their hashes).
 */
id: string, 
/**
 * The interpreter's version.
 */
version: string, 
/**
 * Packages and versions, `name==version`.
 */
packages: Array<string>, };

export type Limits = { timeout_ms: number, cpu_ms: number, memory_bytes: number, output_bytes: number, 
/**
 * Workers running at once on the server.
 */
workers: number, };

export type FunctionDefinition = { name: string, kind: FunctionKind, arguments: Array<string>, 
/**
 * What each argument takes, in the order of `arguments`; empty when none is declared.
 * Python and SQL functions get each value converted to its type. Formula functions get
 * what the caller passes: there the types only document the function.
 */
argument_types?: Array<ArgumentType>, source: string, documentation: string, tests: Array<FunctionTest>, dependencies: { [key in string]: number }, 
/**
 * Python: what the function returns (required).
 */
returns?: ResultType, 
/**
 * Python: the result may change with the same arguments (clock, randomness); computed
 * again only on `refresh_functions`.
 */
volatile?: boolean, };

export type FunctionKind = "formula" | "sql" | "python";

export type FunctionTest = { arguments: Array<TestValue>, expected: TestValue, };

export type FunctionTestResult = { actual: string, expected: string, passed: boolean, 
/**
 * What kind of value `actual` is.
 */
kind: TestValueKind, 
/**
 * Why an error result is an error, when known (Python: the exception and its line).
 */
message?: string, };

export type FunctionVersion = { version: number, definition: FunctionDefinition, adapter: string, duckdb_version: string, dependencies: { [key in string]: number }, 
/**
 * Python: the runtime it was published with; calls need exactly this runtime.
 */
runtime?: RuntimeIdentity, };

export type WorkbookFunction = { name: string, pinned: number, versions: Array<FunctionVersion>, };

export type TestValue = string | TypedTestValue;

export type TypedTestValue = { "type": "blank" } | { "type": "text", value: string, } | { "type": "error", value: string, };

export type TestValueKind = "blank" | "number" | "text" | "boolean" | "error" | "other";

export type FunctionUsage = { name: string, 
/**
 * Sheet cells whose formula calls it, the first [`USAGE_CELLS`].
 */
cells: Array<FunctionUseCell>, 
/**
 * All such cells.
 */
cell_count: number, 
/**
 * Calculated table columns whose formula calls it.
 */
columns: Array<FunctionUseColumn>, 
/**
 * Active versions of other workbook functions that call it, and the version they call.
 */
dependents: Array<FunctionDependent>, 
/**
 * Everything else that calls it: saved queries, checks, key figures and Tables made
 * from a query, as a message names them.
 */
others: Array<string>, 
/**
 * The Python runtime this server has: a Python version published with another one
 * cannot compute here.
 */
runtime?: RuntimeIdentity, 
/**
 * Why Python functions cannot run in this workbook now (turned off for its space).
 */
python_unavailable?: string, };

export type FunctionUseCell = { sheet: string, 
/**
 * The cell's address, `B2`.
 */
cell: string, formula: string, };

export type FunctionUseColumn = { table: string, column: string, };

export type FunctionDependent = { name: string, 
/**
 * Its active version.
 */
version: number, 
/**
 * The version of the function in question that it was published against.
 */
uses: number, };

export type Kind = "int" | "number" | "bool" | "date" | "datetime" | "time" | "text";

export type FormulaLanguage = "sql" | "sheet";

export type Column = { name: string, sql_type: string, kind: Kind, 
/**
 * Present for computed (formula) columns.
 */
formula?: string, 
/**
 * `sheet` for a formula written in spreadsheet syntax; absent for DuckDB SQL formulas.
 */
formula_language?: FormulaLanguage, };

export type CellErrorMark = { row: number, column: number, code: string, };

export type TableInfo = { name: string, row_count: number, column_count: number, };

export type SortKey = { column: string, desc: boolean, };

export type FilterOp = "eq" | "neq" | "gt" | "gte" | "lt" | "lte" | "contains" | "not_contains" | "starts_with" | "is_empty" | "not_empty" | "in";

export type Filter = { column: string, op: FilterOp, value: CellValue, };

export type ViewSpec = { table: string, sort: Array<SortKey>, filters: Array<Filter>, 
/**
 * Columns left out of the view (and of its exports); the data is untouched.
 */
hidden: Array<string>, };

export type SavedView = { id: string, name: string, spec: ViewSpec, 
/**
 * Column widths in pixels, by column name.
 */
widths: Record<string, number>, updated_at: number, };

export type ViewInfo = { view_id: number, spec: ViewSpec, row_count: number, columns: Array<Column>, 
/**
 * True when rows can be appended by typing below the last row.
 */
can_append: boolean, 
/**
 * Why the view's formula values are not current, when it is ordered or filtered by
 * formula columns whose stored results are being recalculated or failed to be (F.09).
 */
stale?: string, 
/**
 * The table's structure generation the view's positions belong to. Positions are
 * stable while it stays the same; send it with changes that address rows by position
 * (`insert_rows`, `delete_rows`, appending edits) so they are refused, not misapplied,
 * after someone else inserted, deleted or reordered rows.
 */
generation: number, };

export type RowBlock = { row_start: number, 
/**
 * Values of the view's columns `column_start..column_start + rows[i].len()`.
 */
rows: CellValue[][], 
/**
 * Stable record id of each row (see [`CellEdit::record`]).
 */
ids: Array<number>, column_start: number, 
/**
 * Fewer rows than asked for, because the reply reached its size limit; fetch the
 * rest from `row_start + rows.len()`.
 */
truncated: boolean, 
/**
 * Cells of spreadsheet-formula columns that hold an error (their value is `null`).
 */
errors?: Array<CellErrorMark>, 
/**
 * As [`ViewInfo::stale`]: the formula values are the last committed results.
 */
stale?: string, 
/**
 * As [`ViewInfo::generation`]: the generation these positions were read at.
 */
generation: number, };

export type CellEdit = { 
/**
 * View position. Ignored when `record` is given, except that rows at or after the
 * end append new rows.
 */
row: number, column: string, 
/**
 * `None` or an empty string clears the cell.
 */
value: string | null, 
/**
 * Record id from a fetch. The edit then lands on that record even if rows were
 * inserted, deleted or re-sorted since the fetch; it fails if the record is gone.
 */
record?: number, 
/**
 * The value the cell had when the user started editing it, as fetched (`null` for
 * empty). When given and the cell holds something else now, someone else changed it:
 * the whole edit is refused with [`Conflict`] and nothing is written. Leave it out to
 * overwrite whatever is there.
 */
base?: CellValue, };

export type EditOutcome = { table: string, cells_changed: number, rows_appended: number, 
/**
 * Record id of the first appended row; the others follow it in order, at the view
 * positions after the old last row. Later edits of those rows can then go by record.
 */
first_appended?: number, };

export type Stats = { rows: number, count: number, 
/**
 * Exact: a number, or a string for integers beyond 2^53 and for decimals.
 */
sum?: number | string, avg?: number, min?: CellValue, max?: CellValue, };

export type ColumnValues = { values: Array<ValueCount>, 
/**
 * Distinct values matching the search, listed or not.
 */
distinct: number, 
/**
 * Rows the other filters keep.
 */
rows: number, truncated: boolean, };

export type ValueCount = { 
/**
 * The value as text; `None` for empty cells.
 */
value: string | null, count: number, };

export type FindHit = { row: number, columns: Array<number>, };

export type FindResult = { matches?: number, 
/**
 * With a count in a table's view: the columns that hold the text, also those that were not
 * looked in.
 */
by_column?: Array<ColumnMatches>, hits: Array<FindHit>, };

export type ColumnMatches = { column: string, matches: number, };

export type ViewRows = { start: number, count: number, };

export type SheetReplacePreview = { 
/**
 * Cells that match.
 */
matches: number, 
/**
 * Those that would change.
 */
cells: number, 
/**
 * Those that stay because their value comes from a formula.
 */
formulas: number, 
/**
 * The first 50 that would change.
 */
sample: Array<SheetReplaced>, };

export type ExportNotes = { 
/**
 * The tables that would get a sheet when tables are included, with the rows that fit.
 */
tables: Array<ExportedTable>, notes: Array<ExportNote>, };

export type ExportNote = { text: string, 
/**
 * It is not in the file at all; otherwise it is there in another form.
 */
lost: boolean, 
/**
 * It is so only when the file includes the tables.
 */
tables?: boolean, };

export type SheetReplaced = { sheet: string, row: number, column: number, before: string, after: string, };

export type CellStyle = { b?: boolean, i?: boolean, u?: boolean, 
/**
 * Strikethrough.
 */
s?: boolean, color?: string, fill?: string, 
/**
 * Font size in points, when not the default 12.
 */
size?: number, 
/**
 * `left`, `center`, `right` (and other spreadsheet alignments).
 */
h?: string, 
/**
 * `top`, `center`, `bottom`.
 */
v?: string, wrap?: boolean, 
/**
 * The number format code, when not `general`.
 */
num_fmt?: string, 
/**
 * Borders drawn on the cell: any of `t`, `r`, `b`, `l`.
 */
borders?: string, 
/**
 * The lines of those borders, when any is not a plain thin one.
 */
lines?: CellLines, 
/**
 * Two lines under the text (`u` is set too).
 */
uu?: boolean, 
/**
 * `super` or `sub`.
 */
script?: string, 
/**
 * The font's name, when not the workbook's own.
 */
font?: string, 
/**
 * Steps of indent, 1 to 15.
 */
indent?: number, 
/**
 * Degrees the text is turned to the left (down to -90, to the right); 255 writes it top
 * to bottom.
 */
rotation?: number, 
/**
 * Drawn smaller when it does not fit.
 */
shrink?: boolean, };

export type StyledCell = { row: number, column: number, style: CellStyle, };

export type StylePatch = { b?: boolean, i?: boolean, u?: boolean, s?: boolean, color?: string, fill?: string, size?: number, h?: string, v?: string, wrap?: boolean, num_fmt?: string, 
/**
 * `none`, `single` or `double`.
 */
underline?: string, 
/**
 * `super`, `sub` or empty.
 */
script?: string, 
/**
 * The font's name; empty for the workbook's own.
 */
font?: string, indent?: number, 
/**
 * Degrees to the left, -90 to 90; 255 writes top to bottom.
 */
rotation?: number, shrink?: boolean, };

export type CellLine = { 
/**
 * `thin`, `medium`, `thick`, `dashed`, `dotted`, `double` (and others files have).
 */
style: string, 
/**
 * None for the colour of the text.
 */
color?: string, };

export type CellLines = { t?: CellLine, r?: CellLine, b?: CellLine, l?: CellLine, };

export type LinePatch = { style: string, 
/**
 * `#RRGGBB`, or empty for the colour of the text.
 */
color?: string, };

export type LinesPatch = { top?: LinePatch, right?: LinePatch, bottom?: LinePatch, left?: LinePatch, between_rows?: LinePatch, between_columns?: LinePatch, };

export type CellFormat = { style?: StylePatch, lines?: LinesPatch, merge?: MergeMode, 
/**
 * Rows of the area that grow with it, so that turned, wrapped or larger text shows.
 */
heights?: Array<RowHeights>, };

export type RowHeights = { start: number, count: number, size: number, };

export type NamedCellStyle = { name: string, 
/**
 * What it looks like.
 */
style: CellStyle, 
/**
 * Made in this workbook, so it can be deleted.
 */
own: boolean, };

export type FormatPreview = { text: string, 
/**
 * Whether the code can be read.
 */
valid: boolean, 
/**
 * The cell holds no number, so this is what another one looks like.
 */
sample: boolean, };

export type SheetShows = { gridlines: boolean, 
/**
 * Row numbers and column letters.
 */
headings: boolean, };

export type CalculationOptions = { 
/**
 * Formulas keep their results until someone calculates.
 */
manual: boolean, 
/**
 * Circular references are calculated round by round. Off, they are an error.
 */
iterate: boolean, 
/**
 * The most rounds, 1 to 32767.
 */
max_rounds: number, 
/**
 * The rounds end when no result changes by as much as this.
 */
max_change: number, };

export type CalculationState = { options: CalculationOptions, 
/**
 * In manual mode: something was changed since everything was last calculated.
 */
pending: boolean, };

export type BookLink = { sheet: number, row: number, column: number, 
/**
 * The names of the workbooks its formula read, without folders.
 */
books: Array<string>, 
/**
 * The formula it had, or `as C3` for one that was filled from that cell.
 */
formula: string, 
/**
 * The value it holds.
 */
value: string, };

export type BookLinks = { links: Array<BookLink>, 
/**
 * All of them; `links` lists the first ones.
 */
count: number, };

export type SheetSearch = { text: string, match_case?: boolean, 
/**
 * The whole cell must equal the text.
 */
whole?: boolean, 
/**
 * Look in formulas (the cell's input) instead of shown values.
 */
formulas?: boolean, 
/**
 * `*` stands for any text, `?` for one character; `~` before one of them (or before
 * another `~`) means the character itself.
 */
wildcards?: boolean, 
/**
 * The text is a regular expression, and `$1` in a replacement is its first group.
 */
regex?: boolean, };

export type CellComment = { id: string, row: number, column: number, author: string, created_ms: number, edited_ms?: number, text: string, resolved: boolean, 
/**
 * The thread's first comment, for a reply.
 */
parent?: string, 
/**
 * People the comment names (`user:<id>`). They were checked when it was written.
 */
mentions?: Array<string>, 
/**
 * Who the thread is assigned to, on its first comment.
 */
assignee?: string, };

export type SortBy = { column: number, 
/**
 * Largest first; for a colour, the cells that have it last.
 */
desc?: boolean, on?: SortOn, 
/**
 * With `fill` and `text`: the colour (`#RRGGBB`) whose cells come first. Left out: cells
 * without a colour.
 */
color?: string, 
/**
 * The order of the values, such as Mon, Tue, …; others come after them.
 */
list?: Array<string>, 
/**
 * `a` before `A`, where they are otherwise the same.
 */
match_case?: boolean, };

export type SortOn = "value" | "fill" | "text";

export type SortList = { values: Array<string>, };

export type RangeColors = { fill: Array<string | null>, text: Array<string | null>, };

export type ColorOf = "fill" | "text";

export type ColorFilter = { on: ColorOf, color: string | null, };

export type CellShift = "right" | "down" | "left" | "up";

export type SheetColorRule = { area: CellArea, condition: string, value: string, color: string, scale?: ColorScale, bar?: DataBar, };

export type SheetRules = { colors: Array<SheetColorRule>, validations: Array<SheetValidation>, };

export type SheetValidation = { area: CellArea, 
/**
 * Left out in older files: a list or a number, by what is given.
 */
kind?: RuleKind, 
/**
 * The allowed values of a list.
 */
list?: Array<string>, 
/**
 * Cells that hold the allowed values of a list, as they are now.
 */
from?: ListCells, 
/**
 * The least and the most: of a number, a date (its day number) or the length of a text.
 */
min?: number, max?: number, 
/**
 * Words a text has to contain.
 */
contains?: string, 
/**
 * Mark what breaks the rule instead of refusing it.
 */
warn?: boolean, 
/**
 * What to say when a value breaks the rule.
 */
message?: string, 
/**
 * The heading of that message.
 */
title?: string, 
/**
 * How a person hears about it. `warning` asks whether to keep the value and `information`
 * says so and keeps it: both go with `warn`.
 */
alert?: AlertStyle, 
/**
 * What to say beside the cell while it is selected.
 */
prompt?: string, prompt_title?: string, 
/**
 * For `custom`: a formula that is true for what is allowed, as `=B2>0`.
 */
formula?: string, 
/**
 * The cell the formula is written for; the first of the area when left out.
 */
formula_at?: RuleCell, 
/**
 * Draw the values of a list as chips.
 */
chips?: boolean, 
/**
 * The colours somebody chose for chips; the others get one in turn.
 */
chip_colors?: Array<ChipColor>, 
/**
 * A cell may hold several values of the list, as `red, green`.
 */
several?: boolean, };

export type SheetChart = { 
/**
 * Chosen by the client; unique within the sheet.
 */
chart: string, kind: string, title: string, 
/**
 * The data: first column categories, first row series names.
 */
data: CellArea, 
/**
 * Top-left cell the chart is placed at, and its size in grid pixels.
 */
row: number, column: number, width: number, height: number, 
/**
 * How it is drawn beyond its kind; what is left out is automatic.
 */
options?: ChartOptions, 
/**
 * A grouped Table the chart reads instead of `data`.
 */
source?: ChartSource, 
/**
 * The sheet (its stable id) whose cells `data` names, when it is another one than the
 * chart stands on: a chart that was moved still reads its own cells.
 */
data_sheet?: number, 
/**
 * The chart fills its sheet, in place of standing over the cells.
 */
fill?: boolean, };

export type ChartOptions = { subtitle?: string, 
/**
 * Written after values.
 */
unit?: string, stacking?: Stacking, legend?: LegendPlace, 
/**
 * Whether the value axis starts at zero. Left out, it does for bars, columns and areas,
 * whose size is what is read, and is fitted to the values for lines and scatter.
 */
zero?: boolean, 
/**
 * Ends of the value axis, as typed: they win over `zero`.
 */
min?: number, max?: number, 
/**
 * The column of `data` that holds the categories.
 */
category?: number, 
/**
 * A logarithmic value axis.
 */
log?: boolean, 
/**
 * Numbers over the bars.
 */
labels?: boolean, 
/**
 * Series left out, by position.
 */
hidden?: Array<number>, 
/**
 * Names given to the series, by position; an empty one keeps the name in the data.
 */
names?: Array<string>, 
/**
 * Series of a mixed chart drawn as lines, by position; the others are bars. Left out, all
 * but the first are lines. An empty list says that none is.
 */
lines?: Array<number>, 
/**
 * Series read on the right axis, by position. Left out, the chart chooses.
 */
right?: Array<number>, right_min?: number, right_max?: number, 
/**
 * Written after the values of the right axis.
 */
right_unit?: string, 
/**
 * How many buckets a histogram has, or how wide each is (which wins). Left out, automatic.
 */
bins?: number, bin_size?: number, 
/**
 * Trendlines, each of one series.
 */
trends?: Array<Trend>, 
/**
 * Error bars, by series.
 */
errors?: Array<ErrorBars>, 
/**
 * What data labels say, in this order. Left out, the value (a pie: the percent).
 */
label_show?: Array<LabelPart>, label_place?: LabelPlace, 
/**
 * The number format of the labels, as cells have it: `#,##0.0`.
 */
label_format?: string, 
/**
 * The lines across the plot from the value axis (shown when left out), those from the
 * category axis, and finer ones between the steps of the value axis (hidden when left out).
 */
grid_value?: boolean, grid_category?: boolean, grid_minor?: boolean, 
/**
 * Logarithmic horizontal axis (scatter and bubble), and right axis.
 */
log_x?: boolean, right_log?: boolean, 
/**
 * Colours of the series, or of the slices of a pie, by position: `theme:0` to `theme:19`, `#RRGGBB`, or empty for the
 * usual one.
 */
colors?: Array<string>, 
/**
 * A pie with a hole, in percent of its width: a doughnut.
 */
hole?: number, 
/**
 * Lines curve through their points, and show a mark on each.
 */
smooth?: boolean, markers?: boolean, 
/**
 * Waterfall: categories that are totals and stand on zero, by position.
 */
totals?: Array<number>, 
/**
 * Treemap and sunburst: how many of the first columns are levels. Left out, those that hold
 * words.
 */
levels?: number, 
/**
 * Gauge: the value to reach.
 */
target?: number, 
/**
 * Box: mark the mean, and show single far values. Both are shown when left out.
 */
mean?: boolean, outliers?: boolean, };

export type Buckets = { 
/**
 * Where the first one starts, and how wide each is.
 */
from: number, size: number, 
/**
 * How many numbers are in each.
 */
counts: Array<number>, 
/**
 * The smallest and the largest number.
 */
low: number, high: number, 
/**
 * Every number is a whole one.
 */
whole: boolean, };

export type PointSample = { 
/**
 * The numbers of the asked columns, one list for each record.
 */
points: Array<Array<number>>, 
/**
 * Records with a number in each of the columns.
 */
total: number, };

export type BoxGroup = { 
/**
 * The group; empty for records without one, and when there are no groups.
 */
name: string, count: number, 
/**
 * The quarters (between two values, in proportion).
 */
q1: number, median: number, q3: number, mean: number, 
/**
 * The furthest values within one and a half times the box from its edges.
 */
low: number, high: number, 
/**
 * Values further out: how many, and the furthest of them.
 */
outside: number, far: Array<number>, };

export type ChartCells = { 
/**
 * As the cells show them, and the numbers among them.
 */
text: Array<Array<string>>, numbers: Array<Array<number | null>>, };

export type Trend = { 
/**
 * The series, by position.
 */
series: number, kind: TrendKind, 
/**
 * A polynomial's order, 2 to 6. Left out, 2.
 */
order?: number, 
/**
 * How many points a moving average takes. Left out, 2.
 */
period?: number, 
/**
 * How far the line goes on past the last point and before the first one: categories, or
 * units of the horizontal axis when that holds numbers.
 */
forward?: number, backward?: number, 
/**
 * Write the equation and R² on the chart.
 */
equation?: boolean, r2?: boolean, };

export type TrendKind = "linear" | "exponential" | "logarithmic" | "polynomial" | "power" | "moving_average";

export type ErrorBars = { series: number, kind: ErrorKind, 
/**
 * The fixed amount, the percent, or how many deviations. Left out: 1, 5 and 1.
 */
amount?: number, side?: ErrorSide, 
/**
 * Custom: one row or column of cells for each way, on the sheet the chart reads.
 */
plus?: CellArea, minus?: CellArea, };

export type ErrorKind = "fixed" | "percent" | "deviation" | "error" | "custom";

export type ErrorSide = "both" | "plus" | "minus";

export type LabelPart = "series" | "category" | "value" | "percent";

export type LabelPlace = "auto" | "outside" | "inside" | "center" | "base" | "above" | "below" | "left" | "right";

export type ChartTemplate = { name: string, kind: string, options: ChartOptions, };

export type ColorScale = { low: ScalePoint, mid?: ScalePoint, high: ScalePoint, };

export type ScalePoint = { at: ScaleAt, 
/**
 * For `number`, `percent` and `percentile`.
 */
value?: number, color: string, };

export type ScaleAt = "lowest" | "highest" | "number" | "percent" | "percentile";

export type DataBar = { 
/**
 * The numbers with no bar and with a full one. Left out: zero or the lowest, the highest.
 */
low?: number, high?: number, };

export type RuleScale = { 
/**
 * Which colour rule, by position.
 */
rule: number, low: number, mid?: number, high: number, };

export type RuleKind = "list" | "number" | "whole" | "date" | "time" | "text" | "custom" | "checkbox";

export type AlertStyle = "stop" | "warning" | "information";

export type RuleCell = { row: number, column: number, };

export type ChipColor = { value: string, 
/**
 * One of the names in [`CHIP_COLORS`].
 */
color: string, };

export type RuleAnswer = { alert: AlertStyle, why: string, title?: string, };

export type Checkboxes = { 
/**
 * Empty cells that now hold FALSE.
 */
filled: number, 
/**
 * Cells left as they were, because they hold something else.
 */
others: number, };

export type ShapeKind = "rectangle" | "rounded" | "ellipse" | "line" | "arrow" | "callout" | "text" | "icon";

export type ShapeAlign = "left" | "center" | "right";

export type SheetShape = { 
/**
 * Unique within the sheet; made by whoever adds the shape.
 */
shape: string, kind: ShapeKind, 
/**
 * The anchor cell, and how far right of and below its corner the shape starts.
 */
row: number, column: number, dx: number, dy: number, 
/**
 * The size in grid pixels, before it is turned.
 */
width: number, height: number, 
/**
 * Degrees clockwise about its middle.
 */
turn: number, 
/**
 * A line goes from the right to the left, or from the bottom to the top.
 */
flip_x: boolean, flip_y: boolean, 
/**
 * `#RRGGBB`; none for no fill or no outline.
 */
fill?: string, outline?: string, 
/**
 * The width of the outline in pixels.
 */
thick: number, text: string, 
/**
 * Left out: dark or light, whichever reads on the fill.
 */
text_color?: string, text_size: number, bold: boolean, italic: boolean, align: ShapeAlign, 
/**
 * The name of an icon.
 */
icon?: string, 
/**
 * Shapes with the same group are selected and moved together.
 */
group?: string, 
/**
 * What it shows, for people who cannot see it.
 */
alt: string, };

export type ShapeEdit = { 
/**
 * Shapes to add (on top), or to put in the place of the one with the same id.
 */
put: Array<SheetShape>, remove: Array<string>, 
/**
 * The new drawing order, from the bottom. Shapes not named keep their order on top of them.
 */
order: Array<string>, };

export type Person = { 
/**
 * As comments keep it.
 */
id: string, name: string, 
/**
 * The person who asks.
 */
me: boolean, };

export type MentionNotice = { workbook: string, workbook_name: string, comment: string, 
/**
 * The sheet's place when it was written.
 */
sheet: number, row: number, column: number, author: string, assigned: boolean, at: number, seen: boolean, };

export type ListCells = { sheet_id: number, area: CellArea, };

export type RuleList = { values: Array<string>, 
/**
 * There are more than fit.
 */
more: boolean, };

export type SheetAllowed = { select_locked: boolean, select_open: boolean, format_cells: boolean, format_columns: boolean, format_rows: boolean, insert_columns: boolean, insert_rows: boolean, delete_columns: boolean, delete_rows: boolean, sort: boolean, filter: boolean, 
/**
 * Pictures, shapes, charts, notes and slicers.
 */
objects: boolean, };

export type EditableCells = { area: CellArea, 
/**
 * Ids of people.
 */
people: Array<string>, 
/**
 * `editor`: everyone who may change the workbook.
 */
roles: Array<string>, };

export type ShareLink = { id: string, 
/**
 * `viewer`, `commenter` or `editor`.
 */
role: SpaceRole, 
/**
 * Who made it, as the audit log names them.
 */
created_by: string, created_at: number, expires_at: number, opened_at?: number, opens: number, 
/**
 * Whether it works now.
 */
works: boolean, };

export type Kept = { 
/**
 * The workbook it is a version of; absent for a template.
 */
version_of?: string, 
/**
 * The workbook a template was saved from.
 */
template_of?: string, note: string, 
/**
 * Who saved it, as the history names them.
 */
by: string, 
/**
 * The revision the workbook had.
 */
revision: number, };

export type KeptCopy = { id: string, name: string, note: string, by: string, 
/**
 * The name of who saved it, when the asking person may see it.
 */
by_name?: string, at: number, revision: number, size_bytes: number, 
/**
 * The asking person may delete it.
 */
yours: boolean, };

export type Versions = { versions: Array<KeptCopy>, 
/**
 * What saving one now would take, about.
 */
next_bytes: number, most: number, };

export type Templates = { built_in: Array<BuiltInTemplate>, own: Array<KeptCopy>, most: number, };

export type BuiltInTemplate = { id: string, name: string, about: string, };

export type SheetLocks = { 
/**
 * The whole sheet: its cells, its rows and columns, and the records of its Tables.
 */
sheet: boolean, 
/**
 * Cells of a locked sheet that stay open.
 */
open?: Array<CellArea>, 
/**
 * Locked cells of a sheet that is not.
 */
ranges?: Array<LockedCells>, 
/**
 * What stays allowed on a locked sheet besides typing in its open cells.
 */
allow: SheetAllowed, 
/**
 * Cells of a locked sheet that some people may change.
 */
editable?: Array<EditableCells>, 
/**
 * Cells whose formulas people who only read, and agents, do not see while the sheet is locked.
 */
hidden?: Array<CellArea>, 
/**
 * Whether an editor may take the lock off with a password.
 */
has_password: boolean, };

export type SheetOutline = { rows: Array<LineGroup>, columns: Array<LineGroup>, };

export type Paper = "a4" | "a3" | "letter" | "legal";

export type PageFit = "none" | "width" | "page";

export type PageMargins = { top: number, right: number, bottom: number, left: number, header: number, footer: number, };

export type PageText = { left: string, center: string, right: string, };

export type LineRun = { 
/**
 * First row or column, from 0.
 */
start: number, count: number, };

export type PageSetup = { 
/**
 * The cells to print; all that are used when there is none.
 */
area: CellArea | null, paper: Paper, landscape: boolean, margins: PageMargins, fit: PageFit, 
/**
 * The scale when nothing is fitted.
 */
percent: number, gridlines: boolean, 
/**
 * Column letters and row numbers.
 */
headings: boolean, 
/**
 * Rows and columns at the start of every page.
 */
repeat_rows: LineRun | null, repeat_columns: LineRun | null, center_across: boolean, center_down: boolean, 
/**
 * Pages go across before they go down.
 */
over_then_down: boolean, header: PageText, footer: PageText, 
/**
 * Rows and columns that start a new page, from 0, in order.
 */
row_breaks: Array<number>, column_breaks: Array<number>, };

export type CellLink = { row: number, column: number, 
/**
 * An address, or `#` and a place in this workbook.
 */
target: string, 
/**
 * Made by a formula (`HYPERLINK`): change the formula, not the link.
 */
computed: boolean, };

export type CellNote = { row: number, column: number, text: string, };

export type ImagePlace = { row: number, column: number, width: number, height: number, alt: string, in_cell: boolean, };

export type SheetImage = { 
/**
 * Unique within the sheet.
 */
image: string, 
/**
 * The file it shows (see `image_data`).
 */
file: string, row: number, column: number, 
/**
 * The size in grid pixels. Inside a cell the cell's size counts instead.
 */
width: number, height: number, 
/**
 * What it shows, for people who cannot see it.
 */
alt: string, in_cell: boolean, };

export type ImageFile = { 
/**
 * `png`, `jpeg`, `gif` or `webp`.
 */
kind: string, data: string, };

export type CellPlace = { sheet: number, row: number, column: number, };

export type GoalSought = { 
/**
 * The number to write, or the nearest that was found.
 */
value: number, 
/**
 * What the formula gives with it.
 */
result: number, 
/**
 * Whether the result is the goal.
 */
found: boolean, 
/**
 * What the changing cell holds now, if a number.
 */
before?: number, 
/**
 * Time was up before the search came to its end: there may be an answer that was not reached.
 */
late?: boolean, };

export type CellSpot = { row: number, column: number, };

export type DataTable = { 
/**
 * The whole range: values, formulas and results.
 */
area: CellArea, 
/**
 * The cell that takes the values of the top row.
 */
row_input?: CellSpot, 
/**
 * The cell that takes the values of the left column.
 */
column_input?: CellSpot, 
/**
 * It takes too long to follow every change: the results are from an earlier state until
 * somebody asks for them again.
 */
stale?: boolean, 
/**
 * Why it cannot be worked out again as the formulas are now: *Recalculate* does not help then. Worked
 * out for the list of data tables, and never stored.
 */
reason?: string, };

export type ScenarioCell = { row: number, column: number, 
/**
 * The value as typed.
 */
value: string, };

export type Scenario = { name: string, note?: string, cells: Array<ScenarioCell>, };

export type SolveAim = "max" | "min" | "value";

export type LimitKind = "le" | "eq" | "ge" | "whole" | "binary";

export type SolveLimit = { cells: CellArea, kind: LimitKind, value?: number, area?: CellArea, };

export type SolveMethod = "auto" | "linear" | "search";

export type SolveModel = { 
/**
 * The cell whose formula is made largest, smallest or equal to `value`.
 */
cell: CellSpot, aim: SolveAim, value?: number, 
/**
 * The cells that change.
 */
by: Array<CellArea>, limits?: Array<SolveLimit>, 
/**
 * Changing cells without a lower limit of their own stay at 0 or above.
 */
positive?: boolean, method?: SolveMethod, 
/**
 * How long to look, 1 to 60; 30 when left out.
 */
seconds?: number, };

export type SolveOutcome = "best" | "found" | "impossible" | "unmet" | "endless" | "stopped" | "late";

export type SolvedCell = { row: number, column: number, value: number, before?: number, };

export type Solved = { outcome: SolveOutcome, linear: boolean, 
/**
 * What the formula gives with the values in `cells`; none without an answer.
 */
result?: number, before?: number, cells: Array<SolvedCell>, 
/**
 * How many limits do not hold with these values, a cell at a time.
 */
unmet: number, 
/**
 * How many times the workbook was worked out.
 */
tried: number, };

export type SolveProgress = { running: boolean, tried: number, 
/**
 * The best result so far that meets all limits.
 */
best?: number, };

export type ForecastPlan = { 
/**
 * One column of dates (or numbers at equal steps) in rising order, and one of values.
 */
dates: CellArea, values: CellArea, 
/**
 * The first row names the columns.
 */
header?: boolean, 
/**
 * How many steps to look ahead.
 */
steps: number, 
/**
 * How sure the bounds are, between 0 and 1; 0.95 when left out.
 */
confidence?: number, 
/**
 * How many steps a season has; 1 for none. Found by itself when left out.
 */
season?: number, };

export type Combine = "sum" | "count" | "numbers" | "average" | "max" | "min" | "product" | "deviation" | "variance";

export type SubtotalPlan = { area: CellArea, 
/**
 * The first row names the columns.
 */
header?: boolean, 
/**
 * The column whose changes end a group, and the ones to total: from 0 within the area.
 */
by: number, columns: Array<number>, combine: Combine, 
/**
 * Sort the rows by `by` first.
 */
sort?: boolean, 
/**
 * Take the subtotals off that are there.
 */
replace?: boolean, };

export type SubtotalsMade = { 
/**
 * The range with its new rows, or without the ones taken off.
 */
area: CellArea, 
/**
 * How many subtotal rows were added or taken off, the grand total among them.
 */
rows: number, };

export type SheetRange = { sheet: number, area: CellArea, 
/**
 * Values copied earlier from a sheet that is no longer there: its stable id. The other
 * fields say nothing then.
 */
gone?: number, };

export type ConsolidatePlan = { sources: Array<SheetRange>, combine: Combine, 
/**
 * Match columns by the labels in the top row, rows by those in the left column.
 */
top?: boolean, left?: boolean, 
/**
 * Write formulas that follow the ranges, in place of numbers.
 */
linked?: boolean, 
/**
 * The top left cell of the result.
 */
to: CellPlace, 
/**
 * Write over what is there.
 */
replace?: boolean, };

export type AdvancedFilter = { 
/**
 * The rows, with the names of the columns in the first one.
 */
area: CellArea, 
/**
 * Names of columns, and conditions under them. Left out, every row passes.
 */
criteria?: SheetRange, 
/**
 * Leave out rows that are the same as one before.
 */
unique?: boolean, 
/**
 * Copy the rows here; left out, the others are hidden in place. Names of columns written
 * there choose what is copied and in which order.
 */
to?: CellPlace, 
/**
 * Write over what is there.
 */
replace?: boolean, };

export type AdvancedFiltered = { 
/**
 * How many rows passed, of how many.
 */
passed: number, of: number, 
/**
 * Where the copy is.
 */
copied?: CellArea, };

export type FlashFill = { 
/**
 * What to write where; nothing is written yet.
 */
cells: Array<SheetInput>, 
/**
 * The same as it will read on screen.
 */
shown: Array<string>, 
/**
 * The pattern in words.
 */
pattern: string, 
/**
 * How many typed cells showed it.
 */
examples: number, 
/**
 * Rows the pattern does not fit; they stay empty.
 */
left_out: number, 
/**
 * The cells the values come from. Send them along when writing: their labels go along.
 */
reads: Array<SheetRange>, };

export type SparkKind = "line" | "bars" | "win_loss";

export type Sparkline = { row: number, column: number, data: CellArea, kind: SparkKind, };

export type DrawnSparkline = { 
/**
 * Drawn by the cell's own `=SPARKLINE(…)`: `data` is what the formula names, which can be on
 * another sheet, and the formula is the place to change it.
 */
formula: boolean, values: Array<number | null>, row: number, column: number, data: CellArea, kind: SparkKind, };

export type SheetTrace = { reads: Array<TracePlace>, read_by: Array<TracePlace>, 
/**
 * Tables and columns of Tables it reads, as formulas write them.
 */
reads_tables: Array<string>, 
/**
 * Calculated columns that read it, as `table[column]`.
 */
read_by_tables: Array<string>, 
/**
 * More formulas read it than are listed.
 */
more: boolean, };

export type TracePlace = { sheet: number, area: CellArea, 
/**
 * The formula of the first of them, or its value.
 */
text: string, };

export type Repeats = { "in": "table", table: string, columns: Array<string>, } | { "in": "cells", sheet: number, area: CellArea, columns: Array<number>, header: boolean, };

export type RepeatCount = { rows: number, repeated: number, 
/**
 * The first few of them, from the top.
 */
pairs: Array<RepeatPair>, };

export type RepeatPair = { removed: number | null, kept: number | null, 
/**
 * What is in the columns that make them the same.
 */
values: Array<string>, };

export type SplitPlace = { "in": "table", table: string, column: string, } | { "in": "cells", sheet: number, area: CellArea, header?: boolean, };

export type SplitBy = { "by": "delimiter", text: string, merge: boolean, } | { "by": "widths", at: Array<number>, };

export type SplitPreview = { parts: number, rows: Array<Array<string>>, 
/**
 * What the columns are called when the call names none: empty for cells without a header.
 */
names: Array<string>, 
/**
 * Filled cells right of the column that the split writes over.
 */
replaces: number, };

export type LineGroup = { 
/**
 * First row or column, from 0.
 */
start: number, count: number, collapsed: boolean, };

export type LockedCells = { area: CellArea, 
/**
 * Why, for whoever runs into it.
 */
note?: string, };

export type LockedSheet = { sheet: number, locks: SheetLocks, };

export type RuleProblem = { row: number, column: number, why: string, };

export type Stacking = "none" | "stacked" | "percent";

export type LegendPlace = "auto" | "top" | "right" | "bottom" | "none" | "left";

export type ChartSource = { table: string, groups: Array<string>, measures: Array<Measure>, filters: Array<Filter>, };

export type SummaryPlaced = { sheet: SheetInfo, area: CellArea, };

export type SheetMatches = { sheet: number, name: string, matches: number, };

export type Axis = "rows" | "columns";

export type LineSize = { 
/**
 * 0-based row or column.
 */
index: number, size: number, hidden: boolean, };

export type MergeMode = "merge" | "center" | "across" | "unmerge";

export type SheetLayout = { frozen_rows: number, frozen_columns: number, columns: Array<LineSize>, rows: Array<LineSize>, 
/**
 * True when more rows differ than a layout lists ([`MAX_LISTED_ROWS`]).
 */
truncated: boolean, 
/**
 * Merged ranges; the top-left cell holds the value and the others are covered.
 */
merged: Array<CellArea>, };

export type QueryPreview = { columns: Array<Column>, rows: CellValue[][], truncated: boolean, };

export type ParamType = "text" | "integer" | "decimal" | "double" | "boolean" | "date" | "timestamp";

export type QueryParam = { name: string, type: ParamType, value?: string, };

export type SourceRevision = { table: string, data_rev: number, };

export type QueryResult = { columns: Array<Column>, rows: CellValue[][], 
/**
 * More rows exist than were returned (the row limit or the reply size was reached).
 */
truncated: boolean, 
/**
 * Most rows this preview could hold.
 */
row_limit: number, elapsed_ms: number, 
/**
 * Workbook revision of the snapshot the query read.
 */
revision: number, 
/**
 * User tables the query read, with their data revisions in that snapshot.
 */
sources: Array<SourceRevision>, };

export type TableSchema = { name: string, row_count: number, columns: Array<Column>, };

export type QueryKind = "query" | "live";

export type SavedQuery = { id: string, name: string, kind: QueryKind, 
/**
 * Latest version number (versions start at 1 and never change).
 */
version: number, sql: string, params: Array<QueryParam>, created_at: number, updated_at: number, };

export type QueryVersion = { version: number, sql: string, params: Array<QueryParam>, created_at: number, 
/**
 * Workbook revision that saved it.
 */
revision: number, };

export type MaterializedSource = { table: string, data_rev: number, current_rev?: number, };

export type MaterializedTable = { table: string, 
/**
 * The saved query and version it came from, if any.
 */
query?: string, query_version?: number, sql: string, params: Array<QueryParam>, sources: Array<MaterializedSource>, 
/**
 * Workbook revision at which the rows were computed.
 */
revision: number, refreshed_at: number, 
/**
 * A source changed (or disappeared) since the rows were computed.
 */
stale: boolean, 
/**
 * The table itself was changed by hand since; a refresh replaces those changes.
 */
edited: boolean, };

export type SqlChangeOutcome = { table: string, 
/**
 * `insert`, `update` or `delete`.
 */
kind: string, rows: number, };

export type QueryExport = { 
/**
 * Download it from `/api/workbooks/{id}/downloads/{download}` (once, within an hour).
 */
download: string, file_name: string, rows: number, bytes: number, 
/**
 * Workbook revision of the snapshot that was exported.
 */
revision: number, };

export type SheetsExported = { 
/**
 * Fetch it once, soon, from `/api/workbooks/{id}/downloads/{download}`.
 */
download: string, file_name: string, bytes: number, 
/**
 * The tables that have a sheet in the file, with the rows written of each.
 */
tables: Array<ExportedTable>, 
/**
 * Rows of those tables that are not in the file.
 */
rows_left_out: number, 
/**
 * What was cut, left out or written as values.
 */
notes: Array<string>, };

export type ExportedTable = { table: string, 
/**
 * Its sheet in the file.
 */
sheet: string, 
/**
 * Rows the table has.
 */
rows: number, 
/**
 * Rows the file has: the first ones, in the table's order.
 */
written: number, };

export type ExportFormat = "csv" | "csv_excel" | "parquet" | "json" | "arrow";

export type Align = "left" | "right" | "center";

export type SheetInfo = { index: number, 
/**
 * The sheet's stable id: it stays when sheets are moved, renamed or deleted.
 */
id: number, name: string, 
/**
 * Used range, 0-based exclusive bounds.
 */
rows: number, columns: number, 
/**
 * The revision that last inserted, deleted or moved this sheet's rows, columns or
 * cells, or shifted its index. Send it with changes that address cells by position
 * (`layout`): they are refused, not misapplied, once it moved on.
 */
layout: number, 
/**
 * Columns kept in view while scrolling sideways (S.05).
 */
frozen_columns: number, 
/**
 * Rows kept in view while scrolling down (S.05).
 */
frozen_rows: number, 
/**
 * The tab's colour, `#RRGGBB` (S.07).
 */
color?: string, 
/**
 * The tables in this sheet, left to right. Only the list of all sheets (`sheets`) has
 * them; replies about one sheet leave the field out, meaning nothing about them.
 */
tables?: Array<SheetTableInfo>, };

export type SheetTable = { 
/**
 * The table's name, in formulas and in SQL.
 */
table: string, 
/**
 * The sheet's stable id.
 */
sheet_id: number, 
/**
 * The sheet's index now, as in [`crate::SheetInfo::index`].
 */
sheet: number, 
/**
 * First column (zero-based).
 */
column: number, 
/**
 * Always [`HEADER_ROW`].
 */
header_row: number, 
/**
 * Every column of the table in display order, hidden ones included.
 */
columns: Array<string>, view: ViewSpec, 
/**
 * Goes up each time the view changes.
 */
view_rev: number, source: TableSource, };

export type SheetTableInfo = { name: string, 
/**
 * Sheet column of the first column shown (zero-based); the header is in row 0 and the
 * record at view position `p` in row `p + 1`.
 */
column_start: number, 
/**
 * The columns shown, in display order: `columns[i]` is sheet column `column_start + i`.
 */
columns: Array<Column>, 
/**
 * The names of every column in display order, hidden ones included.
 */
column_order: Array<string>, 
/**
 * The table's shared view. `fetch`, `view_info`, `stats`, `find_in_view` and changes to
 * rows take it like the id of an opened view, on the connection that was sent it. Changes
 * that address rows by position also need `view_rev`.
 */
view_id: number, 
/**
 * The sort, filters and hidden columns everyone sees the table with.
 */
view: ViewSpec, 
/**
 * Goes up each time the view changes; send it as `base_view_rev` with `table_view_set`.
 */
view_rev: number, 
/**
 * Records the filters keep (see `filter_failed`).
 */
row_count: number, 
/**
 * Records in the table.
 */
total_rows: number, source: TableSource, 
/**
 * The filters could not be applied; `row_count` is then every record, and reading the
 * rows says why.
 */
filter_failed: boolean, };

export type SheetTableBlock = { table: string, 
/**
 * The table's shared view, as [`SheetTableInfo::view_id`].
 */
view_id: number, 
/**
 * The view these records were read under.
 */
view_rev: number, 
/**
 * Sheet column of the first value of each row.
 */
column_start: number, 
/**
 * The names of the columns read, when the range includes the header row (row 0).
 */
header?: Array<string>, 
/**
 * Sheet row of the first record: `records.row_start + 1`.
 */
row_start: number, 
/**
 * The records, by view position and by the view's shown columns. Empty past the last one.
 */
records: RowBlock, 
/**
 * Records the filters keep: the last one is in sheet row `row_count`.
 */
row_count: number, };

export type CalculatedColumn = { table: string, column: string, 
/**
 * The formula as the column keeps it, with its `=`.
 */
formula: string, 
/**
 * The column is new; otherwise its formula changed.
 */
added: boolean, 
/**
 * The records it computes.
 */
rows: number, };

export type TableSource = { kind: TableSourceKind, 
/**
 * The file's name, or the linked table's name at its source; may be empty.
 */
label: string, 
/**
 * The rows are the source's: people cannot change them here (`drafts.rs` enforces it).
 */
read_only: boolean, 
/**
 * What people type is kept and sent to the source when they say so (`drafts.rs`).
 */
write_back: boolean, 
/**
 * When the rows were last read from the source, in milliseconds since 1970.
 */
refreshed_at?: number, };

export type TableSourceKind = "workbook" | "file" | "query" | "connected";

export type SheetBlock = { row_start: number, 
/**
 * `rows[i][j]` is the cell in sheet column `column_start + j`, `null` when empty.
 */
rows: (SheetCell | null)[][], 
/**
 * As [`SheetInfo::layout`]: the layout these addresses were read at.
 */
layout: number, column_start: number, 
/**
 * Cells of this block whose style is not the default (S.01), empty cells included, by
 * their row and column in the sheet.
 */
styles?: Array<StyledCell>, 
/**
 * Cells of this block, as `[row, column]` in the sheet, that show an earlier result
 * while a new one is calculated (see `recalc.rs`).
 */
stale?: Array<[number, number]>, 
/**
 * Numbers their text does not tell exactly (a format rounds or dresses them), as
 * `[row, column, number]`: colour rules and bars go by them.
 */
numbers?: Array<[number, number, number]>, };

export type GridRange = { row: number, column: number, rows: number, columns: number, };

export type AreaRead = { 
/**
 * The rectangle read: the one asked for, without the rows and columns past the last used
 * ones. It has no rows when nothing is in the rectangle.
 */
range: GridRange, 
/**
 * The parts of Tables in the rectangle, left to right.
 */
tables: Array<SheetTableBlock>, 
/**
 * The ordinary cells; empty under a Table.
 */
cells: SheetBlock, 
/**
 * The numbers the ordinary cells hold, row by row like `cells.rows`: `null` for text,
 * booleans, errors and empty cells.
 */
numbers: Array<Array<number | null>>, 
/**
 * The workbook's revision all of it was read at.
 */
revision: number, };

export type AreaStats = { 
/**
 * Cells that are not empty; a Table's header cells count as text.
 */
count: number, 
/**
 * Cells that hold a number, dates not among them.
 */
numbers: number, 
/**
 * Exact unless a value or the total is too large for that. A number, or its text when a
 * number would lose digits. Absent when there are no numbers; so are the ones below.
 */
sum?: CellValue, avg?: number, min?: CellValue, max?: CellValue, 
/**
 * Cells that hold a date or a time. They are not added up.
 */
dates: number, 
/**
 * The first and the last of them, as day numbers.
 */
earliest?: number, latest?: number, };

export type EdgeDirection = "up" | "down" | "left" | "right";

export type AreaEdge = { row: number, column: number, 
/**
 * Nothing more is filled that way: the jump goes to the edge of the grid.
 */
end: boolean, };

export type AreaWritten = { edit: EditOutcome, 
/**
 * The sheet after the write.
 */
sheet: SheetInfo, };

export type ViewRecords = { ids: number[], 
/**
 * As [`crate::ViewInfo::generation`].
 */
generation: number, 
/**
 * The shared view's revision; absent for a view someone opened for themselves.
 */
view_rev?: number, };

export type SheetInput = { row: number, column: number, 
/**
 * Text exactly as typed: `42`, `hello`, `=SUM(A1:A9)`. Empty clears the cell.
 */
value: string, 
/**
 * What the cell showed in its editor when the user started editing (its input, or
 * its display when it has no input; empty for an empty cell). When given and the
 * cell holds something else now, someone else changed it: the whole request is
 * refused with [`Conflict`](crate::Conflict) and nothing is written.
 */
base?: string, };

export type SheetCopy = { sheet: SheetInfo, rows_copied: number, 
/**
 * Rows in the source, when known without running the query to the end.
 */
total_rows?: number, 
/**
 * True when rows were left out because of `row_limit`.
 */
truncated: boolean, row_limit: number, };

export type NamedRange = { name: string, scope: number | null, 
/**
 * What the name refers to, e.g. `=Sheet1!$A$1:$B$4`.
 */
refers_to: string, };

export type CellError = { 
/**
 * The error as displayed, e.g. `#DIV/0!`.
 */
code: string, 
/**
 * The cell that produced it, e.g. `Sheet1!B3`; empty for a typed error value.
 */
origin: string, message: string, };

export type CellDetail = { input: string, display: string, error: CellError | null, };

export type FormulaProblem = { message: string, position: number, };

export type CellArea = { row: number, column: number, rows: number, columns: number, };

export type FillDirection = "down" | "right";

export type PasteMode = "all" | "formulas" | "values" | "formats";

export type PastedCell = { value: string, text?: boolean, style?: StylePatch, 
/**
 * The cell's formula in the other spreadsheet, in R1C1 notation relative to the cell
 * (`=R[0]C[-1]*2`), as their HTML clipboard data carries it. Pasted as a formula only
 * when the paste takes formulas (`all`, `formulas`) and it parses here; else `value`.
 */
formula?: string, };

export type PastedBorder = { 
/**
 * The cell, counted from the first pasted one.
 */
row: number, column: number, top?: string, right?: string, bottom?: string, left?: string, };

export type PasteShape = { 
/**
 * Merged areas, counted from the first pasted cell. Merges they meet are taken apart.
 */
merged?: Array<CellArea>, borders?: Array<PastedBorder>, 
/**
 * Widths of the pasted columns in pixels; `null` leaves a column as it is.
 */
widths?: Array<number | null>, };

export type FormulaStep = { 
/**
 * Where it stands in the formula, in characters; `end` is after it.
 */
start: number, end: number, 
/**
 * Its value as a formula writes it: texts in quotes, several values in braces.
 */
value: string, error: boolean, };

export type FormulaSteps = { 
/**
 * The formula as the cell shows it, with its `=`.
 */
formula: string, steps: Array<FormulaStep>, 
/**
 * Why there are fewer steps than parts, when that is so.
 */
note?: string, };

export type CheckKind = "error" | "number_as_text" | "differs" | "leaves_out";

export type SheetCheck = { row: number, column: number, kind: CheckKind, 
/**
 * What the cell holds.
 */
input: string, 
/**
 * What it would hold without the mistake.
 */
fix?: string, };

export type SheetChecks = { checks: Array<SheetCheck>, 
/**
 * There are more than are listed.
 */
more: boolean, };

export type SpecialKind = "blanks" | "formulas" | "constants" | "errors" | "rules" | "notes" | "visible" | "region" | "array";

export type SpecialCells = { areas: Array<CellArea>, 
/**
 * Cells in all of them, those not listed too.
 */
cells: number, 
/**
 * There are more areas than are listed.
 */
more: boolean, };

export type Imported = { "kind": "table", table: TableInfo, } | { "kind": "sheets", sheets: Array<SheetInfo>, warnings: Array<string>, };

export type SpaceRole = "viewer" | "commenter" | "auditor" | "editor" | "owner";

export type OrgRole = "member" | "admin";

export type Cap = "view" | "query" | "export" | "comment" | "edit" | "publish" | "create_workbook" | "delete_workbook" | "purge" | "manage_members" | "manage_space" | "choose_compute" | "decide" | "audit";

export type AuthMode = "local" | "accounts";

export type Org = { id: string, name: string, created_at: number, };

export type Space = { id: string, org_id: string, name: string, created_at: number, 
/**
 * The least role that may publish: function versions and pins in the space's
 * workbooks, and entries of its library (7.11). `editor` or `owner`.
 */
publish_role: SpaceRole, 
/**
 * Whether Python functions may run for its workbooks (phase 8); organization admins
 * turn it off.
 */
python: boolean, 
/**
 * The least role that decides on what agents propose here: `owner` (default) or
 * `editor` (docs/AUTH_ARCHITECTURE.md §7.4).
 */
decide_role: SpaceRole, 
/**
 * Whether the person an agent acts for may approve that agent's proposals (off by
 * default: separation of duties; owners turn it on, audited).
 */
allow_self_approval: boolean, 
/**
 * Whether the public receipt page (`/verify/r/<hash>`) names the workbook, its tables
 * and the approval rule (off by default; owners turn it on, audited).
 */
public_receipt_names: boolean, };

export type PublicUser = { id: string, email: string, name: string, instance_admin: boolean, disabled: boolean, 
/**
 * `password`, `sso` or both.
 */
sign_in: Array<string>, groups: Array<string>, last_login?: number, };

export type OrgMember = { user: PublicUser, role: OrgRole, };

export type MemberKind = "user" | "group";

export type SpaceMember = { kind: MemberKind, 
/**
 * User id or group name.
 */
principal: string, role: SpaceRole, 
/**
 * For a user: their email and name.
 */
user?: PublicUser, };

export type Token = { id: string, name: string, space_id: string, role: SpaceRole, created_by: string, created_at: number, expires_at: number, revoked_at?: number, last_used?: number, 
/**
 * The person who made it is disabled: the token is refused until they are enabled again.
 */
creator_disabled: boolean, };

export type Label = "public" | "internal" | "confidential" | "restricted";

export type Mask = "null" | "hash" | "last4";

export type ColumnLabel = { table: string, column: string, label: Label, mask: Mask, author: string, updated_at: number, };

export type MaskedColumn = { table: string, column: string, 
/**
 * Its label, or the highest label among the columns its formula reads.
 */
label: Label, mask: Mask, 
/**
 * Masked because its formula reads a masked column (its own label is readable); such a
 * column is always masked as NULL.
 */
inherited: boolean, };

export type AgentConnection = { id: string, name: string, space_id: string, 
/**
 * Workbooks it may read; absent: every workbook of the space.
 */
workbooks?: Array<string>, created_by: string, created_at: number, expires_at: number, revoked_at?: number, last_used?: number, 
/**
 * `pat` (a token made in the UI), later `oauth`, `key`; `assistant`: the built-in one,
 * which no token opens.
 */
kind: string, 
/**
 * What it may do: `read`, `propose` (docs/AUTH_ARCHITECTURE.md §7.2). There is no
 * `write` scope: whether a change applies at once is the policy's decision.
 */
scopes: Array<string>, 
/**
 * The person it acts for (a user id); absent for connections made in local mode.
 */
on_behalf_of?: string, 
/**
 * Why it is suspended (the person lost access or was disabled); a suspended connection is
 * refused until it is revoked or its person regains access.
 */
suspended_reason?: string, 
/**
 * The highest column label it may read (docs/MCP.md); columns above
 * it reach the agent masked.
 */
max_label: Label, 
/**
 * Rows its reads may return per day (UTC); absent: the server's default; 0: no limit.
 */
read_rows_per_day?: number, 
/**
 * Bytes its reads may return per day (UTC); absent: the server's default; 0: no limit.
 */
read_bytes_per_day?: number, };

export type AgentReadUsage = { 
/**
 * Start of the day counted, in milliseconds since the epoch (UTC midnight).
 */
day_start_ms: number, rows: number, bytes: number, 
/**
 * Read calls counted.
 */
reads: number, rows_budget: number, bytes_budget: number, 
/**
 * The budget is used up: further reads are refused until the day ends.
 */
exhausted: boolean, 
/**
 * When the alert for today was sent, if it was.
 */
alerted_at?: number, };

export type SessionListing = { id: string, created_at: number, expires_at: number, auth_time: number, last_seen: number, amr: string, ua_label?: string, 
/**
 * The session this listing was asked from.
 */
current: boolean, };

export type Risk = "read" | "propose" | "write" | "destructive";

export type AgentActivity = { at_ms: number, tool: string, workbook?: string, ok: boolean, 
/**
 * What it did: SQL, rows, result handle, or the error.
 */
detail: Record<string, unknown>, };

export type AgentProposal = { id: string, connection_id: string, workbook: string, 
/**
 * What it would do: `saved_query`.
 */
kind: string, name: string, 
/**
 * The SQL and parameters of a saved query.
 */
payload: Record<string, unknown>, 
/**
 * Workbook revision the agent read when it asked.
 */
revision: number, created_at: number, 
/**
 * pending, approved, rejected or failed.
 */
status: string, decided_by?: string, decided_at?: number, result?: Record<string, unknown>, };

export type Invite = { id: string, org_id: string, email: string, org_role: OrgRole, space_id?: string, space_role?: SpaceRole, created_by: string, created_at: number, expires_at: number, accepted_at?: number, revoked_at?: number, };

export type AuditEvent = { seq: number, at: number, 
/**
 * `user:<id>`, `token:<id>`, `local` or `system`.
 */
actor: string, action: string, org_id?: string, space_id?: string, workbook?: string, 
/**
 * `ok` or `denied`.
 */
outcome: string, detail: Record<string, unknown>, };

export type QuotaLimits = { storage_bytes?: number, workbooks?: number, jobs?: number, open_workbooks?: number, compute_memory_bytes?: number, };

export type QuotaKind = "storage" | "workbooks" | "jobs" | "open_workbooks";

export type SpaceUsage = { space: Space, 
/**
 * Bytes of its workbooks, the trash included.
 */
storage_bytes: number, trash_bytes: number, workbooks: number, open_workbooks: number, 
/**
 * Memory the space's open workbooks are guaranteed (their profiles).
 */
compute_memory_bytes: number, jobs: number, 
/**
 * The limits that apply.
 */
limits: QuotaLimits, 
/**
 * The space's own overrides of the server defaults.
 */
overrides: QuotaLimits, 
/**
 * Compute profiles granted to it besides `standard`.
 */
profiles: Array<string>, };

export type LibraryKind = "query" | "view" | "function";

export type LibraryVersion = { version: number, 
/**
 * The saved query (`name`, `kind`, `sql`, `params`), view (`name`, `spec`, `widths`) or
 * function definition as published.
 */
payload: Record<string, unknown>, source_workbook: string, published_by: string, published_at: number, };

export type LibraryEntry = { id: string, space_id: string, kind: LibraryKind, name: string, created_by: string, created_at: number, retired_at?: number, latest: LibraryVersion, };

export type HistoryEntry = { revision: number, mutation_id?: string, op: string, actor?: string, at_ms: number, 
/**
 * Short description of the change, at most [`SUMMARY_BYTES`] bytes.
 */
summary: string, 
/**
 * Present for table changes that can be taken back (see `undo`).
 */
undo?: UndoState, 
/**
 * The step of the undo log this change made, undid or redid, while it is kept.
 */
step?: HistoryStep, };

export type HistoryStep = { step: number, label: string, 
/**
 * The step is in force now.
 */
done: boolean, 
/**
 * This entry is the latest that made, undid or redid it: offer to undo (`done`) or redo
 * the step here.
 */
current: boolean, 
/**
 * Why it cannot be undone.
 */
blocked?: string, };

export type StepInfo = { step: number, 
/**
 * What it did, to follow "Undo": `sort`, `paste`, `add column`.
 */
label: string, actor?: string, 
/**
 * The agent that made it for its actor.
 */
agent?: string, run?: string, at_ms: number, 
/**
 * The latest revision that made, undid or redid it.
 */
last: number, 
/**
 * In force; false once it was undone.
 */
done: boolean, 
/**
 * Why it cannot be undone.
 */
blocked?: string, 
/**
 * The change as the history words it.
 */
summary: string, };

export type StepList = { undo: StepInfo | null, redo: StepInfo | null, steps: Array<StepInfo>, };

export type StepOutcome = { step: number, label: string, 
/**
 * `undo` or `redo`.
 */
kind: UndoKind, 
/**
 * Tables whose rows, columns or view it changed.
 */
tables: Array<string>, 
/**
 * Of those, the ones whose sort, filters or hidden columns changed.
 */
views: Array<string>, 
/**
 * Columns were added, deleted, renamed or put in another order, or a formula changed.
 */
columns: boolean, 
/**
 * It changed ordinary cells, comments, charts or rules of sheets.
 */
sheets: boolean, 
/**
 * Sheets were added, removed, renamed or moved, or a table was renamed.
 */
tabs: boolean, 
/**
 * Table rows deleted, restored or changed.
 */
rows: number, 
/**
 * The table whose rows were part of it.
 */
table?: string, 
/**
 * The agent that made the step, when one did: people are told whose step went.
 */
agent?: string, };

export type SheetEffect = { 
/**
 * Cells that hold something else than before.
 */
cells: number, 
/**
 * Of those, the ones that were filled (cleared cells included).
 */
overwritten: number, 
/**
 * Cells whose format was set.
 */
formatted: number, 
/**
 * Records added to Tables.
 */
rows_added: number, rows_deleted: number, columns_deleted: number, sheets_deleted: number, charts_deleted: number, 
/**
 * In words, to list: what was added, changed and deleted.
 */
added: Array<string>, changed: Array<string>, deleted: Array<string>, 
/**
 * Why it could not be undone as one step; absent when it can.
 */
not_undoable?: string, places: Array<EffectPlace>, 
/**
 * The first changed cells.
 */
samples: Array<CellSample>, };

export type EffectPlace = { sheet: string, range?: string, };

export type CellSample = { sheet: string, 
/**
 * `B7`.
 */
cell: string, before: string, after: string, };

export type AssistantOff = "server" | "workbook";

export type AssistantKey = { provider: string, last4: string, model: string, created_at: number, };

export type AssistantModel = { id: string, name: string, 
/**
 * What it is good for, in a few words.
 */
about: string, };

export type AssistantProvider = { id: string, name: string, 
/**
 * Where a person makes a key.
 */
key_page: string, models: Array<AssistantModel>, };

export type AssistantSettings = { 
/**
 * The server allows the assistant.
 */
on: boolean, key?: AssistantKey, providers: Array<AssistantProvider>, };

export type AssistantStepState = "running" | "done" | "waiting" | "failed";

export type AssistantItem = { "kind": "person", id: number, text: string, } | { "kind": "answer", id: number, text: string, } | { "kind": "step", id: number, tool: string, state: AssistantStepState, label?: string, sheet?: string, range?: string, table?: string, 
/**
 * The query it ran.
 */
sql?: string, 
/**
 * Why it failed.
 */
problem?: string, 
/**
 * The change it made, or the one that waits.
 */
step?: number, changeset?: string, } | { "kind": "notice", id: number, text: string, problem: boolean, };

export type AssistantState = { off?: AssistantOff, key?: AssistantKey, 
/**
 * The person may change this workbook, so the assistant is offered the tools that do.
 */
writes: boolean, 
/**
 * The assistant's agent connection, once there is one: its steps in the feed carry it.
 */
connection?: string, running: boolean, items: Array<AssistantItem>, };

export type AssistantUpdate = { "change": "item", item: AssistantItem, } | { "change": "text", id: number, text: string, } | { "change": "running", running: boolean, } | { "change": "reload" };

export type AssistantSql = { sql?: string, 
/**
 * What it assumed, or why there is no query.
 */
note?: string, 
/**
 * The query does not run as it is: why.
 */
problem?: string, };

export type AssistantLook = { sheet?: string, range?: string, };

export type AgentFeed = { steps: Array<AgentStep>, waiting: Array<AgentWaiting>, stopped: Array<AgentStopped>, writing: AgentWriting, };

export type AgentStep = { step: number, 
/**
 * The agent's words for it.
 */
label: string, 
/**
 * The agent as people read it.
 */
agent: string, connection?: string, run?: string, 
/**
 * Who the agent worked for, or who approved the change.
 */
actor?: string, at_ms: number, 
/**
 * Whether a person approved it first.
 */
approved: boolean, 
/**
 * Whether that person is the one who asks.
 */
approved_by_you: boolean, 
/**
 * The person's name, where people have one.
 */
approved_by?: string, 
/**
 * Taken back since.
 */
undone: boolean, 
/**
 * `step_undo` can take it back now.
 */
can_undo: boolean, 
/**
 * Why it can never be taken back.
 */
blocked?: string, 
/**
 * The change as the history words it.
 */
summary: string, 
/**
 * What changed (without cell values).
 */
effect?: SheetEffect, 
/**
 * Free text its run had read, which can carry instructions (a person looks closer).
 */
taint: Array<string>, };

export type AgentWaiting = { changeset: string, title: string, 
/**
 * Why it waits, or what the agent said about it.
 */
reason: string, agent: string, connection?: string, run?: string, at_ms: number, 
/**
 * Free text its run read (a reviewer looks closer).
 */
taint: Array<string>, tables: Array<AgentTableChange>, 
/**
 * What it does to cells, sheets, columns and charts, with the first cells before and after.
 */
sheet_effect?: SheetEffect, };

export type AgentTableChange = { table: string, inserted: number, updated: number, deleted: number, 
/**
 * The deleted records as runs of ids (first and last), all of them; empty when there are
 * too many runs to name.
 */
deleted_records?: [number, number][], };

export type AgentStopped = { connection: string, agent: string, by: string, at_ms: number, };

export type AgentWriting = { mode: AgentWriteMode, 
/**
 * Filled cells one person's agents may overwrite in ten minutes without a person's
 * approval (at most 1,000).
 */
limit: number, 
/**
 * What changes do after the agent read free text. Always in an answer; left out of a
 * request, it stays as it is.
 */
when_tainted?: TaintedWrites, };

export type AgentWriteMode = "direct" | "wait";

export type TaintedWrites = "apply" | "wait";

export type UndoState = { table: string, kind: UndoKind, 
/**
 * The revision this entry took back (undo and redo entries).
 */
undoes?: number, 
/**
 * The revision that took this entry back, if one did; it cannot be undone again (undo
 * that one instead).
 */
undone_by?: number, };

export type UndoKind = "change" | "undo" | "redo";

export type UndoOutcome = { table: string, 
/**
 * The revision taken back.
 */
undone: number, 
/**
 * `undo` or `redo`.
 */
kind: UndoKind, 
/**
 * Rows deleted, restored or changed.
 */
rows: number, };

export type Summary = { tables: number, sheets: number, rows: number, };

export type WorkbookMeta = { id: string, name: string, created_at: number, 
/**
 * The space that owns the workbook; its roles decide who may use it.
 */
space: string, starred: boolean, opened_at: number, updated_at: number, summary: Summary, 
/**
 * Set while the workbook is in the trash.
 */
deleted_at?: number, 
/**
 * Id of the [`crate::runtime::RuntimeSpec`] the workbook was last opened with.
 */
runtime_spec?: string, 
/**
 * The compute profile it runs with (7.15); `None` is `standard`.
 */
profile?: string, 
/**
 * Set for a kept copy (a named version, a template), which is in no list of workbooks.
 */
kept?: Kept, };

export type WorkbookListing = { size_bytes: number, 
/**
 * The asking principal's role in the workbook's space (workbook lists).
 */
role?: SpaceRole, 
/**
 * Its compute right now (sleeping when closed; normal, not a failure).
 */
compute: ComputeState, id: string, name: string, created_at: number, 
/**
 * The space that owns the workbook; its roles decide who may use it.
 */
space: string, starred: boolean, opened_at: number, updated_at: number, summary: Summary, 
/**
 * Set while the workbook is in the trash.
 */
deleted_at?: number, 
/**
 * Id of the [`crate::runtime::RuntimeSpec`] the workbook was last opened with.
 */
runtime_spec?: string, 
/**
 * The compute profile it runs with (7.15); `None` is `standard`.
 */
profile?: string, 
/**
 * Set for a kept copy (a named version, a template), which is in no list of workbooks.
 */
kept?: Kept, };

export type WorkbookPatch = { name?: string, 
/**
 * Move the workbook into this space.
 */
space?: string, starred?: boolean, };

export type PreviewCell = { 
/**
 * What an ordinary cell shows, or the value of a table's cell.
 */
value: CellValue, 
/**
 * The kind of a table's column; absent in ordinary cells.
 */
kind?: Kind, 
/**
 * A table's header cell.
 */
head?: boolean, align?: Align, style?: CellStyle, };

export type WorkbookPreview = { 
/**
 * The first sheet's name.
 */
sheet: string, 
/**
 * The cells from A1, row by row; `null` where a cell is empty.
 */
rows: Array<Array<PreviewCell | null>>, };

export type Event = { "event": "cells_changed", table: string, origin: number, revision: number, } | { "event": "table_changed", table: string, origin: number, revision: number, } | { "event": "tables_changed", origin: number, revision: number, } | { "event": "sheet_changed", sheet: number | null, origin: number, revision: number, } | { "event": "table_view_changed", table: string, view: ViewSpec, view_rev: number, origin: number, revision: number, } | { "event": "views_changed", table: string, origin: number, revision: number, } | { "event": "queries_changed", origin: number, revision: number, } | { "event": "workbook_deleted", origin: number, } | { "event": "workbook_closed", reason: string, } | { "event": "resync", revision?: number, } | { "event": "committed", origin: number, revision: number, } | { "event": "access_revoked", reason: string, } | { "event": "role_changed", role: SpaceRole, } | { "event": "calculating", waiting: number, changed: boolean, } | { "event": "progress", request: number, percentage: number, } | { "event": "changeset_changed", origin: number, changeset: string, state: string, } | { "event": "agent_activity", connection: string, agent: string, tool: string, ok: boolean, done: boolean, 
/**
 * The agent's words for the change or the task the call belongs to.
 */
task?: string, sheet?: string, range?: string, } | { "event": "agents_changed", origin: number, revision: number, } | { "event": "source_refresh", link: string, phase: string, 
/**
 * It was due, not asked for.
 */
scheduled: boolean, rows?: number, changed?: [number, number, number], error?: string, } | { "event": "assistant", update: AssistantUpdate, } | { "event": "source_changed", link: string, table: string, };

export type Op = { "op": "analyze", spec: AnalysisSpec, } | { "op": "analyses" } | { "op": "save_analysis", saved: string | null, name: string, spec: AnalysisSpec, chart: boolean, chart_kind?: ChartKind, } | { "op": "delete_analysis", analysis: string, } | { "op": "dashboards" } | { "op": "dashboard", dashboard: string, } | { "op": "save_dashboard", saved: string | null, name: string, tiles: Array<Tile>, slicers: Array<Slicer>, } | { "op": "delete_dashboard", dashboard: string, } | { "op": "validations", table: string, } | { "op": "set_validations", table: string, rules: Array<Validation>, } | { "op": "preview_transform", table: string, transform: Transform, } | { "op": "apply_transform", table: string, transform: Transform, name: string, } | { "op": "inspect_formula", table: string, column: string, } | { "op": "export_notes", ods?: boolean, } | { "op": "drill", spec: AnalysisSpec, row: CellValue[], } | { "op": "materialize_analysis", name: string, spec: AnalysisSpec, } | { "op": "replace_preview", spec: ReplaceSpec, } | { "op": "replace_apply", spec: ReplaceSpec, revision: number, } | { "op": "replace_undo", revision: number, } | { "op": "presentation", table: string, } | { "op": "save_presentation", table: string, presentation: Presentation, } | { "op": "table_rule_values", table: string, } | { "op": "table_rule_marks", table: string, records: number[], } | { "op": "table_totals", table: string, } | { "op": "sheet_pivots", sheet: number, } | { "op": "table_uses", table: string, } | { "op": "pivot_columns", source: PivotSource, } | { "op": "pivot_items", source: PivotSource, column: string, } | { "op": "pivot_rows", sheet: number, pivot: string, row: number, column: number, } | { "op": "pivot_create", sheet?: number, row: number, column: number, spec: PivotSpec, layout?: number, } | { "op": "pivot_set", sheet: number, pivot: string, spec: PivotSpec, } | { "op": "pivot_move", sheet: number, pivot: string, to: number, row: number, column: number, layout?: number, } | { "op": "pivot_refresh", sheet: number, pivot?: string, } | { "op": "pivot_delete", sheet: number, pivot: string, } | { "op": "sheet_slicers", sheet: number, } | { "op": "sheet_slicer_add", sheet: number, table: string, column: string, place: SlicerPlace, } | { "op": "sheet_slicer_set", sheet: number, slicer: string, place?: SlicerPlace, } | { "op": "range_to_table", sheet: number, area: CellArea, name: string, header: boolean, layout?: number, } | { "op": "table_to_range", table: string, } | { "op": "functions" } | { "op": "function_usage", name: string, } | { "op": "test_function", definition: FunctionDefinition, } | { "op": "publish_function", definition: FunctionDefinition, } | { "op": "pin_functions", pins: { [key in string]: number }, } | { "op": "delete_function", name: string, } | { "op": "rename_function", name: string, new_name: string, } | { "op": "refresh_functions" } | { "op": "tables" } | { "op": "open_view", spec: ViewSpec, } | { "op": "update_view", view_id: number, spec: ViewSpec, } | { "op": "view_info", view_id: number, } | { "op": "close_view", view_id: number, } | { "op": "fetch", view_id: number, row_start: number, row_count: number, column_start?: number, column_count?: number, } | { "op": "edit", view_id: number, edits: Array<CellEdit>, copied?: { [key in string]: SheetRange }, generation?: number, view_rev?: number, } | { "op": "insert_rows", view_id: number, at: number, count: number, generation?: number, view_rev?: number, } | { "op": "delete_rows", view_id: number, start: number, count: number, records?: number[], generation?: number, view_rev?: number, } | { "op": "table_fill", view_id: number, column: string, source: number[], target: number[], up?: boolean, series?: boolean, } | { "op": "view_records", view_id: number, start: number, count: number, } | { "op": "record_places", table: string, records: Array<number>, } | { "op": "source_drafts", table: string, } | { "op": "source_drafts_resolve", table: string, items?: Array<DraftAt>, keep_mine: boolean, } | { "op": "steps", limit?: number, } | { "op": "step_undo", step?: number, } | { "op": "step_redo", step?: number, } | { "op": "agent_feed", limit?: number, } | { "op": "agent_writing_set", writing: AgentWriting, } | { "op": "agent_stop", connection: string, } | { "op": "agent_resume", connection: string, } | { "op": "assistant_state" } | { "op": "assistant_send", text: string, look?: AssistantLook, } | { "op": "assistant_stop" } | { "op": "assistant_clear" } | { "op": "assistant_set", on: boolean, } | { "op": "assistant_sql", question: string, } | { "op": "undo", revision?: number, redo?: boolean, } | { "op": "stats", view_id: number, column: string, start: number, end: number, } | { "op": "find_in_view", view_id: number, text: string, match_case?: boolean, from?: number, backwards?: boolean, count?: boolean, 
/**
 * Look only in these columns, and only in these rows of the view.
 */
columns?: Array<string>, rows?: ViewRows, } | { "op": "column_values", spec: ViewSpec, column: string, search?: string, limit?: number, } | { "op": "view_sql", spec: ViewSpec, } | { "op": "add_column", table: string, name: string, sql_type: string, } | { "op": "add_formula_column", table: string, name: string, formula: string, language?: FormulaLanguage, } | { "op": "update_formula", table: string, name: string, formula: string, } | { "op": "calculated_column", sheet: number, input: SheetInput, layout?: number, } | { "op": "convert_to_values", table: string, name: string, } | { "op": "drop_column", table: string, name: string, } | { "op": "rename_column", table: string, name: string, new_name: string, } | { "op": "query", sql: string, params?: Array<QueryParam>, limit?: number, } | { "op": "create_table_from_query", name: string, sql: string, params?: Array<QueryParam>, saved?: string, version?: number, } | { "op": "create_demo_table", rows?: number, } | { "op": "drop_table", table: string, } | { "op": "rename_table", table: string, new_name: string, sheet?: boolean, } | { "op": "sheets" } | { "op": "sheet_create", name?: string, } | { "op": "sheet_rename", sheet: number, name: string, layout?: number, } | { "op": "sheet_delete", sheet: number, layout?: number, } | { "op": "sheet_fetch", sheet: number, row_start: number, row_count: number, column_start?: number, column_count: number, } | { "op": "sheet_table_fetch", sheet: number, row_start: number, row_count: number, column_start?: number, column_count?: number, } | { "op": "area_read", sheet: number, range: GridRange, } | { "op": "area_stats", sheet: number, range: GridRange, } | { "op": "area_edge", sheet: number, row: number, column: number, direction: EdgeDirection, } | { "op": "area_write", sheet: number, view_id: number, edits: Array<CellEdit>, cells: Array<SheetInput>, 
/**
 * As in `edit`, and `reads` as in `sheet_set`.
 */
copied?: { [key in string]: SheetRange }, reads?: Array<SheetRange>, layout?: number, generation?: number, view_rev?: number, } | { "op": "table_view_set", table: string, sort: Array<SortKey>, filters: Array<Filter>, base_view_rev: number, } | { "op": "sheet_set", sheet: number, inputs: Array<SheetInput>, reads?: Array<SheetRange>, heights?: Array<RowHeights>, layout?: number, } | { "op": "sheet_undo" } | { "op": "sheet_redo" } | { "op": "sheet_insert_rows", sheet: number, at: number, count: number, layout?: number, } | { "op": "sheet_delete_rows", sheet: number, at: number, count: number, layout?: number, } | { "op": "sheet_insert_columns", sheet: number, at: number, count: number, layout?: number, } | { "op": "sheet_delete_columns", sheet: number, at: number, count: number, layout?: number, } | { "op": "sheet_shift_cells", sheet: number, area: CellArea, how: CellShift, layout?: number, } | { "op": "sheet_names" } | { "op": "sheet_define_name", name: string, scope?: number, refers_to: string, } | { "op": "sheet_update_name", name: string, scope?: number, new_name: string, new_scope?: number, refers_to: string, } | { "op": "sheet_delete_name", name: string, scope?: number, } | { "op": "sheet_cell_detail", sheet: number, row: number, column: number, } | { "op": "sheet_region", sheet: number, row: number, column: number, } | { "op": "sheet_check_formula", sheet: number, row: number, column: number, formula: string, } | { "op": "sheet_fill", sheet: number, area: CellArea, direction: FillDirection, layout?: number, } | { "op": "sheet_drag_fill", sheet: number, source: CellArea, target: CellArea, layout?: number, } | { "op": "sheet_style", sheet: number, area: CellArea, style: StylePatch, layout?: number, } | { "op": "sheet_format_cells", sheet: number, area: CellArea, format: CellFormat, layout?: number, } | { "op": "sheet_format_preview", sheet: number, row: number, column: number, code: string, } | { "op": "sheet_cell_styles" } | { "op": "sheet_cell_style", sheet: number, area: CellArea, name: string, layout?: number, } | { "op": "sheet_cell_style_save", name: string, sheet: number, row: number, column: number, } | { "op": "sheet_cell_style_delete", name: string, } | { "op": "sheet_shows", sheet: number, } | { "op": "sheet_shows_set", sheet: number, gridlines?: boolean, headings?: boolean, } | { "op": "sheet_find", sheet: number, search: SheetSearch, from?: number, backwards?: boolean, count?: boolean, area?: CellArea, } | { "op": "sheet_replace", sheet: number, search: SheetSearch, replacement: string, area?: CellArea, } | { "op": "sheet_find_all", search: SheetSearch, } | { "op": "sheet_replace_all", search: SheetSearch, replacement: string, } | { "op": "sheet_replace_preview", sheet?: number, search: SheetSearch, replacement: string, area?: CellArea, } | { "op": "comments", sheet: number, } | { "op": "add_comment", sheet: number, row: number, column: number, text: string, parent?: string, 
/**
 * People the text names, from `comment_people`.
 */
mentions?: Array<string>, } | { "op": "comment_people" } | { "op": "assign_comment", sheet: number, comment: string, to?: string, } | { "op": "edit_comment", sheet: number, comment: string, text: string, mentions?: Array<string>, } | { "op": "resolve_comment", sheet: number, comment: string, resolved: boolean, } | { "op": "delete_comment", sheet: number, comment: string, } | { "op": "sheet_border", sheet: number, area: CellArea, kind: string, weight: string, color?: string, layout?: number, } | { "op": "sheet_sort", sheet: number, area: CellArea, by: Array<SortBy>, header?: boolean, layout?: number, } | { "op": "sort_lists" } | { "op": "set_sort_lists", lists: Array<SortList>, } | { "op": "sheet_charts", sheet: number, } | { "op": "table_buckets", table: string, column: string, filters?: Array<Filter>, bins?: number, bin_size?: number, } | { "op": "table_points", table: string, columns: Array<string>, filters?: Array<Filter>, } | { "op": "table_boxes", table: string, column: string, by?: string, filters?: Array<Filter>, } | { "op": "chart_cells", sheet_id: number, area: CellArea, } | { "op": "move_chart", sheet: number, chart: string, to?: number, new_sheet?: string, } | { "op": "chart_templates" } | { "op": "save_chart_template", template: ChartTemplate, } | { "op": "delete_chart_template", name: string, } | { "op": "set_sheet_charts", sheet: number, charts: Array<SheetChart>, } | { "op": "sheet_place_summary", sheet?: number, new_sheet?: string, row: number, column: number, cells: Array<Array<PastedCell>>, formulas?: Array<SheetInput>, widths?: Array<number>, 
/**
 * The last row adds up the ones above it: a line goes over it.
 */
total?: boolean, layout?: number, } | { "op": "sheet_rules", sheet: number, } | { "op": "set_sheet_rules", sheet: number, rules: SheetRules, } | { "op": "sheet_locks" } | { "op": "set_sheet_locks", sheet: number, locks: SheetLocks, 
/**
 * A password an editor can take the lock off with, and other spreadsheets ask for. Empty
 * takes the one there is away; absent, `locks.has_password` says whether it stays.
 */
password?: string, } | { "op": "unprotect_sheet", sheet: number, password?: string, } | { "op": "workbook_structure" } | { "op": "set_workbook_structure", on: boolean, } | { "op": "sheet_rule_list", sheet: number, row: number, column: number, } | { "op": "sheet_rule_check", sheet: number, row: number, column: number, value: string, } | { "op": "sheet_checkboxes", sheet: number, area: CellArea, on: boolean, } | { "op": "sheet_rule_problems", sheet: number, area: CellArea, } | { "op": "sheet_rule_scales", sheet: number, } | { "op": "sheet_reorder", sheet: number, to: number, } | { "op": "calculation" } | { "op": "set_calculation", options: CalculationOptions, } | { "op": "calculate", sheet?: number, } | { "op": "book_links" } | { "op": "book_links_break", book?: string, } | { "op": "sheet_hide", sheet: number, } | { "op": "hidden_sheets" } | { "op": "sheet_unhide", name: string, } | { "op": "sheet_duplicate", sheet: number, } | { "op": "sheet_color", sheet: number, color: string, } | { "op": "sheet_freeze", sheet: number, columns: number, rows?: number, } | { "op": "sheet_layout", sheet: number, } | { "op": "sheet_resize", sheet: number, axis: Axis, start: number, count: number, size: number, } | { "op": "sheet_links", sheet: number, } | { "op": "sheet_link_set", sheet: number, row: number, column: number, target: string, text?: string, } | { "op": "goal_seek", cell: CellPlace, goal: number, by: CellPlace, } | { "op": "sheet_data_tables", sheet: number, } | { "op": "sheet_data_table_set", sheet: number, table: DataTable, layout?: number, } | { "op": "sheet_data_table_delete", sheet: number, area: CellArea, clear?: boolean, } | { "op": "sheet_data_tables_recalculate", sheet: number, } | { "op": "sheet_scenarios", sheet: number, } | { "op": "sheet_scenario_set", sheet: number, was?: string, scenario: Scenario, } | { "op": "sheet_scenario_delete", sheet: number, name: string, } | { "op": "sheet_scenario_show", sheet: number, name: string, } | { "op": "sheet_scenario_report", sheet: number, results: Array<CellSpot>, } | { "op": "solve", sheet: number, model: SolveModel, run: string, } | { "op": "solve_progress", run: string, } | { "op": "solve_stop", run: string, } | { "op": "sheet_forecast", sheet: number, plan: ForecastPlan, } | { "op": "sheet_subtotals", sheet: number, plan: SubtotalPlan, layout?: number, } | { "op": "sheet_subtotals_remove", sheet: number, area: CellArea, layout?: number, } | { "op": "sheet_consolidate", plan: ConsolidatePlan, } | { "op": "sheet_advanced_filter", sheet: number, filter: AdvancedFilter, layout?: number, } | { "op": "sheet_flash_fill", sheet: number, row: number, column: number, } | { "op": "sheet_images", sheet: number, } | { "op": "sheet_shapes", sheet: number, } | { "op": "sheet_shapes_edit", sheet: number, edit: ShapeEdit, } | { "op": "image_data", file: string, } | { "op": "sheet_image_add", sheet: number, data: string, place: ImagePlace, } | { "op": "sheet_image_set", sheet: number, image: string, place?: ImagePlace, } | { "op": "sheet_sparklines", sheet: number, } | { "op": "sheet_sparklines_set", sheet: number, into: CellArea, data?: CellArea, kind?: SparkKind, } | { "op": "sheet_notes", sheet: number, } | { "op": "sheet_note_set", sheet: number, row: number, column: number, text: string, } | { "op": "sheet_trace", sheet: number, row: number, column: number, } | { "op": "sheet_formula_steps", sheet: number, row: number, column: number, } | { "op": "sheet_checks", sheet: number, area: CellArea, } | { "op": "sheet_special", sheet: number, kind: SpecialKind, row: number, column: number, area?: CellArea, } | { "op": "count_repeats", place: Repeats, } | { "op": "remove_repeats", place: Repeats, } | { "op": "preview_split", place: SplitPlace, by: SplitBy, } | { "op": "split_column", place: SplitPlace, by: SplitBy, replace?: boolean, names?: Array<string>, } | { "op": "sheet_outline", sheet: number, } | { "op": "sheet_page_setup", sheet: number, } | { "op": "set_sheet_page_setup", sheet: number, setup: PageSetup, } | { "op": "sheet_group", sheet: number, axis: Axis, start: number, count: number, on: boolean, } | { "op": "sheet_fold", sheet: number, axis: Axis, start: number, count: number, collapsed: boolean, } | { "op": "sheet_fold_level", sheet: number, axis: Axis, level: number, } | { "op": "sheet_set_hidden", sheet: number, axis: Axis, start: number, count: number, hidden: boolean, } | { "op": "sheet_merge", sheet: number, area: CellArea, mode: MergeMode, } | { "op": "sheet_column_texts", sheet: number, column: number, } | { "op": "sheet_range_values", sheet: number, area: CellArea, header: boolean, column: number, } | { "op": "sheet_numbers", sheet: number, area: CellArea, } | { "op": "sheet_filter", sheet: number, area: CellArea, header: boolean, column: number, keep?: Array<string>, color?: ColorFilter, } | { "op": "sheet_range_colors", sheet: number, area: CellArea, header: boolean, column: number, } | { "op": "sheet_clear_format", sheet: number, area: CellArea, layout?: number, } | { "op": "sheet_paste", from_sheet: number, source: CellArea, sheet: number, row: number, column: number, mode?: PasteMode, transpose?: boolean, 
/**
 * Layouts (see `SheetInfo::layout`) of the target sheet and of `from_sheet`.
 */
layout?: number, source_layout?: number, 
/**
 * Repeat the copied cells over an area of this size (both, or neither).
 */
rows?: number, columns?: number, 
/**
 * The pasted columns take the widths of the copied ones (not with `transpose`).
 */
widths?: boolean, } | { "op": "sheet_paste_cells", sheet: number, row: number, column: number, cells: Array<Array<PastedCell>>, mode?: PasteMode, layout?: number, 
/**
 * The highest label of the table columns the cells were copied from (the pasted area
 * is labelled with it, so agents read it masked; `sheetlabels.rs`).
 */
label?: Label, mask?: Mask, 
/**
 * Where they came from (`orders.ssn`), for the label's note.
 */
source?: string, 
/**
 * The cells of this workbook that the values were copied from; their labels go along.
 */
reads?: Array<SheetRange>, 
/**
 * Merged cells, borders and column widths that come with them.
 */
shape?: PasteShape, } | { "op": "sheet_move", sheet: number, source: CellArea, row: number, column: number, layout?: number, from_sheet?: number, 
/**
 * The layout of `from_sheet` when it is another sheet.
 */
source_layout?: number, } | { "op": "create_sheet_from_query", name: string, sql: string, params?: Array<QueryParam>, allow_truncation?: boolean, } | { "op": "table_to_sheet", view_id: number, name: string, } | { "op": "saved_views", table?: string, } | { "op": "save_view", saved?: string, name: string, spec: ViewSpec, widths?: { [key in string]: number }, } | { "op": "rename_saved_view", saved: string, name: string, } | { "op": "delete_saved_view", saved: string, } | { "op": "table_from_view", view_id: number, name: string, } | { "op": "sheet_to_table", sheet: number, name: string, layout?: number, } | { "op": "history", after?: number, limit?: number, } | { "op": "schema" } | { "op": "export_query", sql: string, params?: Array<QueryParam>, format?: ExportFormat, } | { "op": "sql_change", sql: string, params?: Array<QueryParam>, } | { "op": "saved_queries" } | { "op": "query_versions", saved: string, } | { "op": "save_query", saved?: string, name: string, kind?: QueryKind, sql: string, params?: Array<QueryParam>, } | { "op": "rename_query", saved: string, name: string, } | { "op": "delete_query", saved: string, } | { "op": "materialized" } | { "op": "refresh_materialized", table: string, } | { "op": "cancel", request: number, } | { "op": "recalculate", table: string, } | { "op": "cancel_recalculation", table: string, };

export type ColumnType = { name: string, sql_type: string, };

export type PreviewColumn = { name: string, 
/**
 * The type the column will be imported as (detected, or the override).
 */
sql_type: string, kind: Kind, 
/**
 * What the reader detected, before overrides.
 */
detected: string, 
/**
 * Values that the chosen type would change without an error: fractions rounded away, a time
 * cut off a date, zeros before a number.
 */
changes?: TypeChanges, };

export type TypeChanges = { count: number, 
/**
 * The rows looked at, when the file has more: the count is of these.
 */
of_first?: number, 
/**
 * The first changed value, as the file has it and as it would be kept.
 */
from: string, to: string, };

export type FilePreview = { 
/**
 * "CSV", "Parquet", "JSON" or "Arrow".
 */
format: string, suggested_name: string, columns: Array<PreviewColumn>, 
/**
 * The first rows, converted as they will be imported.
 */
rows: CellValue[][], 
/**
 * Types a user can choose from.
 */
type_choices: Array<string>, 
/**
 * The decimal mark worked out from a CSV file's numbers, when it is a comma and nobody
 * said so: the preview shows the guess and the person can change it.
 */
guessed_decimal?: string, };

export type UploadPreview = { "kind": "table", preview: FilePreview, } | { "kind": "sheets", sheets: Array<SheetInfo>, warnings: Array<string>, };

export type ImportProblem = { message: string, line?: number, column?: string, value?: string, 
/**
 * A type that would accept the failing value (always Text for conversion errors).
 */
suggested_type?: string, 
/**
 * Every value of `column` that its type refuses, not only the first one.
 */
misfits?: Misfits, };

export type Misfits = { count: number, 
/**
 * The rows looked at, when the file has more: the count is of these.
 */
of_first?: number, 
/**
 * Which of the rows of the preview hold one, from 0.
 */
rows: Array<number>, };

export type UploadCreated = { upload_id: string, filename: string, size_bytes: number, preview: UploadPreview, 
/**
 * The encoding the preview was read in, when it is not UTF-8. The import has to name it.
 */
encoding?: string, };

export type ImportRequest = { 
/**
 * Table name (tables only); defaults to the file name.
 */
table?: string, types: Array<ColumnType>, 
/**
 * Client-chosen id for `GET/DELETE /api/workbooks/{id}/jobs/{job}` while it runs.
 */
job?: string, 
/**
 * CSV: the one character between fields; worked out when absent.
 */
delimiter?: string, 
/**
 * CSV: whether the first row holds the column names; worked out when absent.
 */
header?: boolean, 
/**
 * CSV: `utf-8`, `utf-16` or `latin-1`.
 */
encoding?: string, 
/**
 * CSV: the mark before the decimals, `.` or `,`; worked out when absent.
 */
decimal?: string, 
/**
 * Excel: the names of the sheets to bring in; all when absent.
 */
sheets?: Array<string>, };

export type JobStatus = { running: boolean, percentage?: number, rows_processed: number, total_rows: number, };

export type Capability = "tables" | "sheets" | "sql" | "python";

export type RuntimeSpec = { engine: string, engine_version: string, 
/**
 * Workbook storage format the runtime reads and writes (`alephgrid_core::storage`).
 */
storage_format: number, 
/**
 * Versions of the components that compute results.
 */
components: { [key in string]: string }, capabilities: Array<Capability>, };

export type IsolationClass = "shared_process" | "process" | "container" | "virtual_machine";

export type ProviderKind = "local";

export type ComputeProfile = { id: string, 
/**
 * Fixed memory reservation; `None` (standard) is an equal share of what fixed profiles
 * leave, at least the policy's minimum.
 */
memory_bytes?: number, 
/**
 * Fixed worker threads (with `memory_bytes`).
 */
threads?: number, 
/**
 * Never closed to make room for another workbook; choosing it needs an organization admin.
 */
dedicated: boolean, };

export type ComputePolicy = { id: string, 
/**
 * Smallest memory share an allocation may run with; below it, opening another
 * workbook evicts an idle one or fails with `capacity`.
 */
min_memory_bytes: number, 
/**
 * Largest share for one allocation; `None` is a fair share of the host budget.
 */
max_memory_bytes?: number, isolation: IsolationClass, 
/**
 * Close an allocation after this long without sessions or jobs.
 */
idle_timeout_ms: number, providers: Array<ProviderKind>, 
/**
 * Profiles allocations may use: `standard` first, then the configured ones.
 */
profiles: Array<ComputeProfile>, 
/**
 * How long a start waits for host capacity before failing with `capacity`.
 */
queue_timeout_ms: number, 
/**
 * Limits of Python workers, when this server runs Python functions (phase 8).
 */
python?: Limits, };

export type ProfileChoice = { profile: ComputeProfile, 
/**
 * Granted to the workbook's space (`standard` always is).
 */
granted: boolean, 
/**
 * The caller may switch the workbook to it.
 */
allowed: boolean, 
/**
 * Why not, if not.
 */
reason?: string, };

export type SpaceProfiles = { 
/**
 * Profile ids granted to the space besides `standard`, which always is.
 */
profiles: Array<string>, };

export type AllocationState = "requested" | "starting" | "running" | "ready" | "draining" | "stopped" | "failed";

export type ComputeState = "sleeping" | "queued" | "starting" | "ready" | "stopping";

export type FailureKind = "incompatible" | "capacity" | "quota" | "owned_elsewhere" | "startup_failed" | "cancelled" | "lost";

export type RuntimeFailure = { kind: FailureKind, message: string, };

export type Reservation = { memory_bytes: number, threads: number, temp_disk_bytes: number, };

export type Transition = { at_ms: number, from: AllocationState, to: AllocationState, operation: string, };

export type RuntimeAllocation = { id: string, workbook: string, spec: string, policy: string, 
/**
 * The profile it runs with.
 */
profile: string, provider: ProviderKind, state: AllocationState, 
/**
 * Ownership epoch; increases with every allocation of the workbook.
 */
epoch: number, reservation: Reservation, 
/**
 * Host and process that own it (`host:pid` for the Local provider).
 */
holder: string, requested_at_ms: number, ready_at_ms?: number, stopped_at_ms?: number, failure?: RuntimeFailure, 
/**
 * Operation ids applied to this allocation, with what they did (bounded).
 */
transitions: Array<Transition>, };

export type OwnershipAssignment = { workbook: string, allocation: string, epoch: number, holder: string, acquired_at_ms: number, 
/**
 * How exclusivity is enforced ("flock" for the Local provider).
 */
mechanism: string, };

export type RuntimeStatus = { workbook: string, spec: RuntimeSpec, spec_id: string, policy: ComputePolicy, allocation?: RuntimeAllocation, ownership?: OwnershipAssignment, sessions: number, 
/**
 * The profile the workbook asks for (`workbook.json`).
 */
profile: string, 
/**
 * Why the live allocation runs with another profile, if it does.
 */
note?: string, 
/**
 * Place in the capacity queue (1 is next) while waiting for the host to have room.
 */
queue_position?: number, 
/**
 * Last meaningful activity of the live allocation (ms since the epoch).
 */
last_activity_ms?: number, 
/**
 * Bytes of the workbook on disk: kept while its compute is stopped.
 */
storage_bytes: number, };

export type RuntimeAction = "start" | "stop" | "cancel" | "restart";

export type RuntimeRequest = { action: RuntimeAction, 
/**
 * Repeating an operation id that already moved this workbook's allocation returns the
 * current status and does nothing.
 */
operation_id?: string, 
/**
 * `start`, `restart`: `false` replies once the start is under way (or over) instead of
 * when it is ready; follow it with `GET`.
 */
wait?: boolean, 
/**
 * `restart`: run with this profile from now on (7.15).
 */
profile?: string, };

export type HostBudget = { memory_bytes: number, threads: number, temp_disk_bytes: number, };

export type AllocationUsage = { workbook: string, reservation: Reservation, 
/**
 * Settings read back from the workbook's DuckDB instance.
 */
duckdb_memory_limit: string, duckdb_threads: string, 
/**
 * Jobs waiting or running.
 */
jobs: number, 
/**
 * Bytes of the workbook's database file and log.
 */
database_bytes: number, };

export type ResourceUsage = { budget: HostBudget, allocations: Array<AllocationUsage>, reserved: Reservation, upload_bytes: number, upload_budget: number, 
/**
 * Largest a workbook's database may grow, if limited (SEC.11).
 */
workbook_size_limit: number | null, 
/**
 * Free bytes on the data directory's disk, when the platform says.
 */
disk_free_bytes: number | null, 
/**
 * The disk reserve (3.T03): its size (0 when off) and whether it is held. Not held while
 * it is on means the disk filled up and the reserve was given back.
 */
disk_reserve_bytes: number, disk_reserve_held: boolean, };

export type BackupEntry = { id: string, name: string, 
/**
 * Revision the copy holds.
 */
revision: number, storage_format: number, bytes: number, sha256: string, };

export type BackupManifest = { format: number, created_at_ms: number, server_version: string, 
/**
 * SHA-256 of `control.duckdb` (format 2).
 */
control_sha256?: string, workbooks: Array<BackupEntry>, 
/**
 * Every file with its SHA-256, its Merkle root (over 64 KiB chunks) and its proof up to
 * `content_id`, so any one file can be checked alone (content addressing). Empty in
 * backups made before.
 */
files: Array<BackupFile>, 
/**
 * The Merkle root over the files' entries (`path\nbytes\nroot\n`, in path order): the
 * backup's content id. An online backup's directory is named after it.
 */
content_id?: string, };

export type Check = { id: string, name: string, 
/**
 * A read-only query returning a boolean column `ok` and, optionally, `message`.
 */
sql: string, description: string, 
/**
 * Who last saved it.
 */
author: string, updated_at: number, };

export type CheckResult = { name: string, ok: boolean, 
/**
 * The check's own message (of the first failing row, else of the first row).
 */
message?: string, 
/**
 * Why the check could not run (an error, the time limit); it then fails.
 */
error?: string, };

export type PeriodLock = { id: string, table: string, date_column: string, 
/**
 * The last locked day (`YYYY-MM-DD`): rows dated on or before it are locked.
 */
through: string, 
/**
 * Locked rows when the lock was set.
 */
rows: number, 
/**
 * SHA-256 over the locked rows when the lock was set (the proof).
 */
digest: string, note: string, author: string, created_at: number, };

export type LockVerification = { lock: PeriodLock, 
/**
 * The locked rows are exactly as they were when the lock was set.
 */
intact: boolean, rows_now: number, digest_now: string, };

export type PremiseTable = { table: string, data_rev: number, };

export type TableChange = { table: string, revision: number, 
/**
 * Who made the change (`user:…`, `local`, `policy:…`), when known.
 */
actor?: string, 
/**
 * The history operation (`apply_changeset`, `sql_change`, `edit_cells`, …).
 */
op: string, at_ms: number, 
/**
 * The changeset that made it, when one did.
 */
changeset?: string, title?: string, 
/**
 * Who proposed that changeset (`agent:<connection>`).
 */
proposer?: string, };

export type PremiseCheck = { 
/**
 * `holds`, `moved`, or `unchecked` (it could not run again in time; counts as moved).
 */
status: string, 
/**
 * The workbook revision it was checked at.
 */
revision: number, at_ms: number, 
/**
 * Rows the read returns now (when it ran again).
 */
rows?: number, 
/**
 * For a premise with a tolerance: the largest relative move of its numbers (0.18 = 18%).
 */
change?: number, 
/**
 * Why, in a sentence.
 */
reason: string, 
/**
 * What changed the tables it read since the read (newest first, a few).
 */
changes: Array<TableChange>, };

export type Premise = { id: string, 
/**
 * The read: `run_query`, `run_saved_query`, `preview_table`, `read_sheet`, `run_analysis`.
 */
tool: string, 
/**
 * What was read, for people: normalized SQL, `table` with its view, or `sheet!range`.
 */
what: string, 
/**
 * Tables it read (with formula lookups) and their data revisions at the read.
 */
tables: Array<PremiseTable>, 
/**
 * Columns it returned (names only).
 */
columns: Array<string>, 
/**
 * The workbook revision it read.
 */
revision: number, 
/**
 * Rows it returned.
 */
rows: number, 
/**
 * It matched more rows than it kept: it is pinned by its tables' revisions only (any
 * change to them counts as a move).
 */
coarse: boolean, 
/**
 * Keyed digest of the masked result (the server's key; never values).
 */
digest: string, 
/**
 * The connection's highest column label at the read: it runs again under the same masks.
 */
label: Label, 
/**
 * Hash of the masks in force at the read ("" when nothing was masked).
 */
masking: string, 
/**
 * A relative tolerance the agent gave (0.02 = 2%): the premise holds while each number of
 * its one-row result moves by at most this much.
 */
tolerance?: number, 
/**
 * The request as the server runs it again (its own form).
 */
request: unknown, at_ms: number, 
/**
 * The latest check of this premise against the data.
 */
check?: PremiseCheck, };

export type FigureSource = "query" | "cell";

export type KeyFigure = { id: string, name: string, source: FigureSource, 
/**
 * The saved query's id (`query` figures).
 */
query: string, 
/**
 * The cell, `Sheet!A1` (`cell` figures).
 */
cell: string, 
/**
 * How to show it: a symbol such as `$` goes before the number, a word such as `units`
 * after it.
 */
unit: string, note: string, author: string, updated_at: number, };

export type FigureImpact = { figure: string, name: string, unit: string, before?: number, after?: number, 
/**
 * Why it has no value (an error, or too expensive to compute).
 */
error?: string, };

export type FigureValue = { figure: string, name: string, unit: string, value?: number, error?: string, };

export type KeyAmount = { key: string, amount: number, };

export type ValuationResult = { id: string, 
/**
 * The aggregate; for a per-key valuation, the largest key's amount by size.
 */
amount?: number, 
/**
 * Per key, largest first (at most [`MAX_KEYS`]).
 */
keys?: Array<KeyAmount>, 
/**
 * Keys the change touched in all.
 */
keys_total: number, error?: string, };

export type RevertRefusal = { revision: number, reason: string, };

export type RevertPlan = { table: string, revision: number, 
/**
 * Rows the change inserted, changed or deleted.
 */
rows: number, 
/**
 * Rows a revert takes back.
 */
untouched: number, 
/**
 * Rows left as they are: at least one conflict.
 */
conflicted: number, 
/**
 * Up to [`CONFLICTS_SHOWN`] conflicts, by row.
 */
conflicts: Array<CellConflict>, conflicts_total: number, 
/**
 * SHA-256 over the revision and the conflicted rows: a partial revert takes back exactly
 * the plan a person saw, or nothing.
 */
digest: string, };

export type CellConflict = { 
/**
 * The row (`_rf_id`).
 */
row: number, 
/**
 * The row's key as people read it (`id=17`), when the caller named key columns.
 */
key?: string, 
/**
 * The column; `None`: the whole row.
 */
column?: string, 
/**
 * `changed` (a cell holds another value now), `deleted` (the row went since), `back` (a
 * row the change deleted is back), `place_taken` (another row took its place),
 * `at_source` (it changed at the source the change was written to).
 */
kind: string, before: CellValue, wrote: CellValue, now: CellValue, };

export type SourceColumn = { 
/**
 * Its name in the workbook (follows renames).
 */
name: string, 
/**
 * Its name in the source.
 */
source: string, 
/**
 * Its type in the source, as the source names it (`numeric(12,2)`, `timestamp with time zone`).
 */
source_type: string, 
/**
 * Part of the source's primary key.
 */
key: boolean, };

export type SourceDrafts = { table: string, 
/**
 * The link, as `/sources` names it.
 */
link: string, 
/**
 * Changed cells and the cells of new rows; conflicts first.
 */
cells: Array<DraftCell>, 
/**
 * New rows in the order they show after the last row.
 */
inserts: Array<DraftInsert>, deletes: Array<DraftDelete>, 
/**
 * Rows changed, added and deleted: what the chip counts.
 */
rows: number, conflicts: number, 
/**
 * Names exactly these changes and who typed them. A send gives it back, so that it sends
 * what the person looked at and nothing typed since.
 */
digest: string, };

export type DraftCell = { 
/**
 * The record, as fetches name it; below zero for a new row.
 */
record: number, column: string, 
/**
 * The new value as the grid shows it.
 */
value: CellValue, 
/**
 * The row's key, as people read it (`id=17`); empty for a new row.
 */
key: string, 
/**
 * The value in the copy when it was typed, and the new one, as text (none: empty).
 */
before?: string, after?: string, 
/**
 * Why it cannot be sent as it is: the source changed since.
 */
conflict?: string, 
/**
 * What the source holds now, for a cell in conflict.
 */
theirs?: string, 
/**
 * Who typed it, when that is not the person who asks.
 */
by?: string, };

export type DraftInsert = { record: number, conflict?: string, 
/**
 * Who typed it, when that is not the person who asks.
 */
by?: string, };

export type DraftDelete = { record: number, key: string, 
/**
 * All of the row as the source has it, column by column: what would be gone. Left out
 * after the first [`DELETES_SHOWN`] rows.
 */
values: Array<SourceValue>, conflict?: string, 
/**
 * Who typed it, when that is not the person who asks.
 */
by?: string, };

export type DraftAt = { record: number, column?: string, };

export type SourceCellEdit = { record: number, column: string, value: string | null, };

export type SourceValue = { column: string, value: string | null, };

export type SourceLink = { id: string, 
/**
 * The table in the workbook.
 */
table: string, 
/**
 * The connection it is read with (`lake_connections` in the server's control database).
 */
connection: string, 
/**
 * `postgres`.
 */
kind: string, schema: string, source_table: string, 
/**
 * A view: read whole each time, never written back.
 */
view: boolean, columns: Array<SourceColumn>, 
/**
 * A column the source sets when a row changes (`updated_at`): refreshes read only rows
 * changed since the last read.
 */
updated_column?: string, 
/**
 * Where the source was when it was last read (a Postgres snapshot, `xmin:xmax:xip`).
 */
snapshot?: string, 
/**
 * The largest `updated_column` value read so far (as text).
 */
high_water?: string, 
/**
 * Rows the source had at the last read.
 */
source_rows: number, refreshed_at: number, refreshed_by: string, 
/**
 * How the last read was done: `link`, `full` or `incremental`.
 */
refresh_mode: string, created_at: number, created_by: string, 
/**
 * The query this table is the result of, over tables of `schema` (none: `source_table`
 * itself). A refresh runs it again and replaces the rows.
 */
query?: string, };

export type RefreshOutcome = { table: string, mode: string, inserted: number, updated: number, deleted: number, 
/**
 * Rows in the table after it.
 */
rows: number, 
/**
 * Rows that changed at the source since the last read without a write-back of the ledger
 * (drift); `None` when there was nothing to compare with (the first read with a baseline,
 * or a source without a key).
 */
drift?: Drift, };

export type Drift = { 
/**
 * Rows whose values changed at the source.
 */
updated: number, 
/**
 * Rows that appeared at the source.
 */
inserted: number, 
/**
 * Rows that went at the source (seen by whole reads only).
 */
deleted: number, 
/**
 * Up to [`DRIFT_KEYS_SHOWN`] of them, as people read a key (`id=17`, `(region=EU, id=17)`),
 * each with how it changed (`updated`, `inserted`, `deleted`).
 */
keys: Array<DriftKey>, };

export type DriftKey = { key: string, kind: string, };

export type LinkControl = { 
/**
 * Approved changesets to this table are written to its source.
 */
writeback: boolean, writeback_by?: string, writeback_at?: number, 
/**
 * Refresh every this many minutes (none: on request only).
 */
refresh_minutes?: number, next_refresh_at?: number, last_refresh_at?: number, last_full_at?: number, 
/**
 * Refresh every day at this time (`HH:MM`) in `time_zone`, instead of every so many minutes.
 */
daily_at?: string, time_zone?: string, 
/**
 * Who set the schedule: it runs as them.
 */
schedule_by?: string, 
/**
 * Failed runs in a row: each doubles the wait until the next.
 */
failures: number, 
/**
 * Why the schedule no longer runs, until someone sets it again.
 */
paused?: string, 
/**
 * When the last refresh ended, whatever came of it.
 */
last_run_at?: number, 
/**
 * Why the last refresh failed, if it did.
 */
last_error?: string, 
/**
 * The source took a change the workbook could not record: the next refresh catches up.
 */
reconcile: boolean, 
/**
 * How write-backs to this table guard the rows a change only read: `read_committed`
 * (the default: locked `FOR SHARE` and compared with the copy) or `serializable` (the
 * source's serializable isolation, which also catches rows that appeared).
 */
isolation?: string, 
/**
 * The last refresh found rows that changed at the source without a write-back of the
 * ledger (until a person dismisses it).
 */
drift?: DriftReport, };

export type DriftReport = { 
/**
 * When the refresh found it.
 */
at: number, 
/**
 * `full` or `incremental` (an incremental read cannot see deletes).
 */
mode: string, updated: number, inserted: number, deleted: number, keys: Array<DriftKey>, 
/**
 * Who ran the refresh (`schedule` for the scheduler).
 */
by: string, };

export type LinkedTable = { link: SourceLink, control: LinkControl, 
/**
 * The connection's name (`None`: revoked or in another space).
 */
connection_name?: string, 
/**
 * The connection has a write credential, so write-back can be turned on.
 */
can_write: boolean, 
/**
 * Rows a refresh that runs now has read so far (none: no refresh runs).
 */
refreshing?: number, 
/**
 * What write-back to this kind of source promises, in a sentence (all or nothing, per
 * record, …), as the review page states it.
 */
guarantee: string, };

export type SourceEntry = { schema: string, table: string, 
/**
 * `table`, `partitioned`, `view`, `materialized_view` or `foreign`.
 */
kind: string, 
/**
 * Primary key columns, in key order (empty: none).
 */
key: Array<string>, 
/**
 * The planner's estimate.
 */
estimated_rows: number, };

export type SourcePreview = { columns: Array<SourcePreviewColumn>, 
/**
 * Each value as text; `null` is no value.
 */
rows: Array<Array<string | null>>, 
/**
 * Why there are no rows to show, when the source has no cheap way to read a few.
 */
note?: string, };

export type SourcePreviewColumn = { name: string, 
/**
 * The type it gets in the workbook.
 */
sql_type: string, 
/**
 * Its type at the source.
 */
source_type: string, 
/**
 * Part of the source's key.
 */
key: boolean, };

export type ExposureKind = "total" | "per_key" | "figure";

export type Direction = "increase" | "decrease" | "both";

export type ExposureAction = "refuse" | "block_approval";

export type ExposureBudget = { 
/**
 * Given by the server when first saved.
 */
id: string, name: string, workbook: string, kind: ExposureKind, 
/**
 * `total` and `per_key`: the table whose changes are valued.
 */
table: string, 
/**
 * `total`: an aggregate over `old` and `new` rows; `per_key`: a row expression.
 */
expr: string, 
/**
 * `per_key`: the stored column the expression is summed by.
 */
key?: string, 
/**
 * `figure`: the key figure's id.
 */
figure: string, direction: Direction, limit: number, window_days: number, action: ExposureAction, 
/**
 * How to show amounts (`$`, `units`, `%`…).
 */
unit: string, };

export type ExposureLine = { budget: string, name: string, unit: string, kind: ExposureKind, direction: Direction, action: ExposureAction, limit: number, window_days: number, 
/**
 * What this change uses (per key: of the key closest to its limit).
 */
amount?: number, 
/**
 * Used by the connection's other pending and applied changes in the window.
 */
used_before: number, used_after: number, 
/**
 * Past the limit with this change (or its value could not be computed).
 */
over: boolean, key?: string, error?: string, 
/**
 * A budget of the person the agent acts for (every connection acting for them counts).
 */
person?: string, };

export type BudgetUsage = { budget: ExposureBudget, 
/**
 * Used in the window (per key: the key that used most).
 */
used: number, 
/**
 * Changes counted in the window.
 */
changesets: number, 
/**
 * Per key: the keys that used most, largest first (a few).
 */
keys: Array<KeyAmount>, };

export type RuleAction = "auto_approve" | "require" | "block";

export type RuleMatch = { 
/**
 * The change touches one of these tables (letter case ignored).
 */
tables: Array<string>, 
/**
 * The change does one of these: `insert`, `update`, `delete`, `create` (a new table),
 * `descriptions`.
 */
kinds: Array<string>, 
/**
 * It touches at least this many rows (inserted + updated + deleted).
 */
min_rows?: number, 
/**
 * It touches at most this many rows.
 */
max_rows?: number, 
/**
 * It changes the values of one of these columns (letter case ignored).
 */
columns: Array<string>, 
/**
 * Only changes from a tainted run (`true`), or only from an untainted one (`false`).
 */
tainted?: boolean, 
/**
 * Proposed by one of these agent connections (ids).
 */
agents: Array<string>, 
/**
 * Only changes whose evidence moved since the agent read it (`true`: a premise no longer
 * holds, or the tables under it changed even where its rows or numbers still hold), or
 * only changes whose evidence did not move (`false`). Checked against the data at the time
 * of the decision (docs/MCP.md).
 */
premise_moved?: boolean, 
/**
 * Only changes that touch rows the agent never read in its run (`true`), or only changes
 * to rows it read (`false`), by its read proof (`readproof.rs`). Rows it adds do not count.
 */
unread_rows?: boolean, 
/**
 * The size of what it touches: the largest amount in a column among the rows it adds,
 * changes or deletes ([`AmountMatch`]).
 */
amount?: AmountMatch, };

export type AmountMatch = { table: string, column: string, 
/**
 * It holds when the largest amount is at least this.
 */
at_least?: number, 
/**
 * It holds when the largest amount is at most this.
 */
at_most?: number, };

export type PolicyRule = { 
/**
 * Given by the server when the rule is first saved.
 */
id: string, name: string, match: RuleMatch, action: RuleAction, 
/**
 * `require`: how many different people approve (1 to 5).
 */
approvals?: number, 
/**
 * `require`: the least role of each approver (`editor` or `owner`); default the space's
 * deciding role.
 */
role?: SpaceRole, 
/**
 * `auto_approve`: most rows the change may touch (default 1,000, at most 100,000).
 */
max_rows?: number, 
/**
 * `require`: sampled sign-off. Above a row count, a person checks a random sample of the
 * changed rows before approving ([`super::sampling`]).
 */
sample?: SampleRule, 
/**
 * `auto_approve`: the record an agent must have earned on each column the change writes
 * (required: without it the rule approves nothing).
 */
trust?: TrustBar, 
/**
 * `require`: refuse approval of a change that touches rows the agent never read in its
 * run (read proof, `readproof.rs`). Rows it adds do not count.
 */
require_read?: boolean, };

export type SpacePolicy = { rules: Array<PolicyRule>, 
/**
 * SHA-256 over the rules' digests in order: the policy in force.
 */
digest: string, updated_by?: string, updated_at?: number, };

export type Approval = { 
/**
 * `user:<id>` or `local`.
 */
approver: string, role: SpaceRole, 
/**
 * The effect digest the person approved.
 */
digest: string, rule?: string, at_ms: number, };

export type SampleRule = { 
/**
 * The error rate a reviewer can live with, as a fraction (0.02 is 2%; 0.001 to 0.2).
 */
tolerable_rate: number, 
/**
 * How sure the result must be, as a fraction (0.95 is 95%; 0.8 to 0.999).
 */
confidence: number, 
/**
 * Sample changes of at least this many rows (default 1,000); smaller ones are reviewed
 * as usual.
 */
min_rows?: number, 
/**
 * A column the sample is stratified on: bands of a numeric column (amounts), or the
 * common values of a text column.
 */
strata_column?: string, 
/**
 * Bands of a numeric strata column (2 to 10, default 4).
 */
bands?: number, 
/**
 * `rows` (default): every changed row is as likely to be drawn. `amount`: monetary-unit
 * sampling, a row is drawn in proportion to the size of an amount column
 * (`amount_column`), and the tolerable rate is a share of the total amount.
 */
method?: SampleMethod, 
/**
 * The amount column of monetary-unit sampling (its absolute value after the change;
 * before it for deletes).
 */
amount_column?: string, 
/**
 * Sequential sampling: when the rows marked wrong leave the result open, a person may
 * draw more rows, in at most this many stages in all (1 to 4; default 1, no expansion).
 */
stages?: number, };

export type Guard = "off" | "flag" | "refuse";

export type TrustPolicy = { guard: Guard, 
/**
 * A person's overwrite within this many days counts against the earlier writer (1 to 365).
 */
window_days: number, 
/**
 * Outcomes before a record counts (1 to 1,000).
 */
min_outcomes: number, 
/**
 * Older outcomes count less: an outcome this many days old counts half (0: no decay; at
 * most 3,650).
 */
half_life_days: number, updated_by?: string, updated_at?: number, };

export type Trust = { writer: string, workbook: string, table: string, 
/**
 * The column, or `*` for rows added or deleted.
 */
column: string, writes: number, approved: number, rejected: number, reverted: number, overwritten: number, superseded: number, 
/**
 * writes − reverted − overwritten.
 */
kept: number, 
/**
 * writes + rejected.
 */
decided: number, 
/**
 * kept / decided, when anything was decided.
 */
rate?: number, 
/**
 * At least the space's minimum of outcomes.
 */
established: boolean, 
/**
 * The rate with older outcomes weighted down by the space's half-life (when it has one).
 */
weighted_rate?: number, 
/**
 * The half-life the weighted rate used, in days.
 */
half_life_days?: number, };

export type Overwritten = { table: string, column: string, 
/**
 * `agent:<connection>`, `user:<id>`, `local` or another actor.
 */
writer: string, cells: number, };

export type TrustBar = { 
/**
 * The least kept rate, as a fraction (0.95 is 95%; 0.5 to 1).
 */
min_rate: number, 
/**
 * The least number of decided outcomes on the column (1 to 1,000).
 */
min_outcomes: number, };

export type SampleMethod = "rows" | "amount";

export type Scorecard = { approver: string, name?: string, decided: number, approved: number, rejected: number, 
/**
 * Approved, then reverted.
 */
reverted_after: number, 
/**
 * Approved, then overwritten by a person within the window.
 */
overwritten_after: number, 
/**
 * Approved with a sampled check done first.
 */
sampled: number, 
/**
 * Approved within a minute of being proposed.
 */
quick: number, 
/**
 * Rows the approved changes touched.
 */
rows_approved: number, 
/**
 * Median seconds from proposal to decision.
 */
median_seconds?: number, 
/**
 * (approved − reverted − overwritten) / approved, when anything was approved.
 */
held_rate?: number, last_at: number, };

export type Coverage = "rows" | "filter" | "table";

export type LeafTable = { table: string, data_rev: number, coverage: Coverage, 
/**
 * Row ids in the bitmap (0 for `table` coverage).
 */
rows: number, 
/**
 * SHA-256 of the bitmap's portable bytes ("" for `table` coverage).
 */
bitmap_sha256: string, };

export type ReadLeaf = { 
/**
 * Order of the read in the run.
 */
seq: number, tool: string, 
/**
 * SHA-256 of the request as the server recorded it.
 */
request_sha256: string, revision: number, tables: Array<LeafTable>, at_ms: number, };

export type UnreadRows = { table: string, rows: number, 
/**
 * Up to [`MAX_NAMED`] of their ids.
 */
ids: number[], };

export type CitedRows = { table: string, ids: number[], 
/**
 * The cited ids no read of the run returned.
 */
unread: number[], };

export type CoveredTable = { table: string, 
/**
 * Some read counted the table whole.
 */
whole: boolean, 
/**
 * Distinct rows read (when not whole).
 */
rows: number, };

export type ReadProof = { 
/**
 * Merkle root (hex) over the leaves.
 */
root: string, 
/**
 * The run the reads belong to.
 */
run: string, 
/**
 * The leaves, in order: anyone can recompute the root from them.
 */
leaves: Array<ReadLeaf>, 
/**
 * Older reads of the run left out (only the newest are committed).
 */
dropped: number, 
/**
 * What the reads covered, per table.
 */
tables: Array<CoveredTable>, 
/**
 * Rows the change updates or deletes that the agent never read, per table.
 */
unread: Array<UnreadRows>, 
/**
 * Rows the agent cited.
 */
because: Array<CitedRows>, };

export type Stratum = { 
/**
 * `update`, `insert` or `delete`.
 */
kind: string, 
/**
 * The band (`01`…`10`, `empty`), the text value, `other` or `all`.
 */
band: string, rows: number, take: number, 
/**
 * Smallest and largest value of a numeric strata column in the band.
 */
low?: number, high?: number, };

export type SampledRow = { kind: string, band: string, id: number, 
/**
 * The row before the change (updates and deletes).
 */
before?: Record<string, unknown>, 
/**
 * The row after the change (updates and new rows).
 */
after?: Record<string, unknown>, 
/**
 * Monetary-unit sampling: the row's amount (absolute value).
 */
amount?: number, 
/**
 * Monetary-unit sampling: drawn for certain (its amount is at least the interval).
 */
certain?: boolean, };

export type SampleDraw = { table: string, 
/**
 * Changed rows (N).
 */
population: number, strata: Array<Stratum>, rows: Array<SampledRow>, 
/**
 * SHA-256 over `kind:id:band` of every population row, sorted by kind then id and joined
 * by commas: an auditor who rebuilds the population checks it against this.
 */
population_digest: string, 
/**
 * The strata column used (none when the table has no such column).
 */
strata_column?: string, 
/**
 * The effect digest of the change the sample was drawn from.
 */
effect_digest: string, 
/**
 * `rows` (attribute sampling) or `amount` (monetary-unit sampling).
 */
method: string, 
/**
 * Monetary-unit sampling: the total amount of the changed rows.
 */
amount_total?: number, 
/**
 * Monetary-unit sampling: the amount of the rows drawn for certain.
 */
certain_total?: number, 
/**
 * Monetary-unit sampling: the threshold for certain rows.
 */
certain_above?: number, 
/**
 * Monetary-unit sampling: changed rows without an amount (never drawn).
 */
zero_amount_rows: number, 
/**
 * Which look this is (1 for the first draw; more after expansions).
 */
stage: number, };

export type SampleDecision = "incomplete" | "accept" | "full_review" | "reject";

export type SampleEvaluation = { decision: SampleDecision, 
/**
 * Changed rows (N).
 */
population: number, 
/**
 * Rows the plan asks for (n); the bound uses it.
 */
planned: number, 
/**
 * Rows drawn (at least `planned`, or N when every row is checked).
 */
sampled: number, marked: number, 
/**
 * Rows marked wrong (k).
 */
wrong: number, tolerable: number, confidence: number, 
/**
 * One-sided upper and lower bounds on the error rate (exact binomial, Clopper-Pearson);
 * with every row checked, both are the exact rate k/N.
 */
upper: number, lower: number, 
/**
 * Every changed row was in the sample.
 */
census: boolean, 
/**
 * The math in words.
 */
method: string, 
/**
 * What it means, in one or two sentences.
 */
statement: string, };

export type BackupListing = { name: string, created_at_ms: number, workbooks: number, bytes: number, };

export type BackupStatus = { 
/**
 * Seconds between scheduled backups (`--backup-every`); absent: only on request.
 */
every_seconds?: number, 
/**
 * Newest backups kept (`--backup-keep`).
 */
keep: number, 
/**
 * Whether backups go to a directory set with `--backup-dir`.
 */
custom_dir: boolean, 
/**
 * `schedule` or `manual`.
 */
last_trigger?: string, last_attempt_ms?: number, last_success_ms?: number, 
/**
 * The newest backup this server made (`backup-<ms>`).
 */
last_name?: string, last_duration_ms?: number, 
/**
 * Why the last attempt failed (cleared by the next success).
 */
last_error?: string, 
/**
 * Attempts that failed in a row.
 */
consecutive_failures: number, 
/**
 * When the next scheduled backup is due.
 */
next_due_ms?: number, 
/**
 * Copies off the host (`--backup-s3-*`; `offsite.rs`), when configured.
 */
offsite?: OffsiteStatus, };

export type OffsiteStatus = { 
/**
 * `s3://bucket/prefix` (no keys).
 */
target: string, last_name?: string, last_success_ms?: number, last_bytes?: number, last_error?: string, };

export type Verified = { name: string, format: number, created_at_ms: number, workbooks: number, bytes: number, 
/**
 * Whether the backup holds the keys, sealed under a passphrase.
 */
keys: boolean, 
/**
 * Whether each workbook was also opened (`--deep`).
 */
deep: boolean, 
/**
 * The content id its files add up to (backups made from version 0.2).
 */
content_id?: string, 
/**
 * The evidence key's signature over the manifest: `valid`, `invalid`, `not checked` (no
 * key given) or `none`.
 */
signature: string, 
/**
 * Empty when the backup is complete and unchanged.
 */
problems: Array<string>, };

export type BackupFile = { path: string, bytes: number, sha256: string, root: string, index: number, proof: Array<string>, };

export type CheckpointRow = { size: number, 
/**
 * The root hash (hex).
 */
root: string, at_ms: number, 
/**
 * Whether it carries the long-term signatures (ML-DSA-65 and SLH-DSA).
 */
sealed: boolean, 
/**
 * The signed note: checkpoint text, a blank line, the log's signature lines.
 */
note: string, 
/**
 * Witness cosignatures collected for it.
 */
cosignatures: Array<Cosignature>, };

export type Cosignature = { witness: string, 
/**
 * The note signature line.
 */
line: string, at_ms: number, };

export type Outcome = { ok: boolean, 
/**
 * From the first receipt (else from where the last run stopped).
 */
full: boolean, at_ms: number, duration_ms: number, 
/**
 * Receipts checked in this run, and the newest one checked.
 */
receipts: number, head: number, checkpoints: number, signatures: number, cosignatures: number, anchors: number, 
/**
 * What is wrong (the record does not check out).
 */
problems: Array<string>, 
/**
 * What needs attention but is not tampering (an anchor that could not be had).
 */
warnings: Array<string>, 
/**
 * When the last run that found nothing wrong ended.
 */
last_ok_ms?: number, };

export type ControlSpace = { id: string, name: string, org_id: string, org_name: string, decide_role: SpaceRole, publish_role: SpaceRole, allow_self_approval: boolean, workbooks: number, 
/**
 * Approval rules in force (track B3) and the digest over them; no rules: one person decides.
 */
policy_rules: number, policy_digest: string, };

export type ControlMember = { org_id: string, space_id: string, space_name: string, 
/**
 * `user` or `group`.
 */
kind: string, 
/**
 * A user id or a group name.
 */
principal: string, email?: string, name?: string, role: SpaceRole, 
/**
 * `space grant`, `group grant`, `organization admin` or `instance admin`.
 */
via: string, disabled: boolean, last_login?: number, };

export type ControlAgent = { id: string, name: string, space_id: string, space_name: string, 
/**
 * `pat`, `oauth` or `key`.
 */
kind: string, scopes: Array<string>, 
/**
 * Workbooks it may read; absent: every workbook of the space.
 */
workbooks?: Array<string>, created_by: string, 
/**
 * The email of the person it acts for.
 */
on_behalf_of?: string, created_at: number, expires_at: number, last_used?: number, revoked_at?: number, 
/**
 * `active`, `expired`, `revoked` or `suspended`.
 */
status: string, };

export type ControlToken = { id: string, name: string, space_id: string, space_name: string, role: SpaceRole, created_by: string, created_at: number, expires_at: number, last_used?: number, revoked_at?: number, 
/**
 * `active`, `expired` or `revoked`.
 */
status: string, };

export type ControlBackups = { 
/**
 * The schedule and the last attempt (instance admins).
 */
status?: BackupStatus, 
/**
 * Complete backups in the backup directory, newest first.
 */
on_disk: Array<BackupListing>, 
/**
 * `backup_created`, `backup_failed` and `backup_deleted` events of the period, newest first.
 */
history: Array<AuditEvent>, };

export type ControlsReport = { generated_at_ms: number, server_version: string, 
/**
 * The organization it covers; absent: the whole server.
 */
org?: string, 
/**
 * The period of `configuration_changes` and backup history.
 */
from_ms: number, to_ms: number, spaces: Array<ControlSpace>, members: Array<ControlMember>, agent_connections: Array<ControlAgent>, service_tokens: Array<ControlToken>, 
/**
 * Newest first.
 */
configuration_changes: Array<AuditEvent>, backups: ControlBackups, };

export type HookRuleKind = "read" | "deny" | "sql" | "append" | "update" | "delete";

export type HookRule = { 
/**
 * The tool's name as the gateway sends it; a trailing `*` matches every name with that
 * beginning.
 */
tool: string, kind: HookRuleKind, 
/**
 * The workbook its changes go to (every kind that writes).
 */
workbook?: string, 
/**
 * The table, when the tool always writes the same one.
 */
table?: string, 
/**
 * Where the table name is in the arguments (a dotted path), when the tool names it.
 */
table_arg?: string, 
/**
 * Where the SQL is (`sql`); default `sql`, then `query`, then `statement`.
 */
sql_arg?: string, 
/**
 * Where the rows are (`append`): a list of objects, one object, or `{columns, rows}`.
 */
rows_arg?: string, 
/**
 * Where the key is (`update`, `delete`): an object of column and value.
 */
key_arg?: string, 
/**
 * Where the new values are (`update`): an object of column and value.
 */
values_arg?: string, 
/**
 * `sql`: whether a read statement runs (default) or is refused.
 */
allow_reads?: boolean, 
/**
 * `deny`: what the agent is told.
 */
reason?: string, };

export type HookRules = { rules: Array<HookRule>, 
/**
 * What happens to a tool no rule names: refused (default) or let through.
 */
allow_unmatched: boolean, };

export type HookAuth = "hmac" | "bearer" | "mtls";

export type GatewayHook = { id: string, space_id: string, name: string, 
/**
 * Which gateway's request shape it speaks (docs/INTEGRATIONS.md).
 */
adapter: string, auth: HookAuth, 
/**
 * `mtls`: the pinned certificate's SHA-256 (hex).
 */
cert_sha256?: string, 
/**
 * The agent connection its changesets are proposed by.
 */
connection_id: string, rules: HookRules, 
/**
 * Where the gateway sends requests (needs `--public-url` to be absolute).
 */
url: string, created_by: string, created_at: number, revoked_at?: number, last_used?: number, };

export type ReceiptFeed = { id: string, name: string, 
/**
 * Only this space's receipts; absent: every receipt (instance admins).
 */
space_id?: string, 
/**
 * Where receipts are pushed, if anywhere.
 */
url?: string, 
/**
 * The last sequence number delivered (push) or the start (pull-only feeds).
 */
cursor: number, created_by: string, created_at: number, last_attempt?: number, last_error?: string, failures: number, last_pulled?: number, };

export type IssuerMapping = { id: string, 
/**
 * Claim name and the value it must have (for a list claim: a value it must hold).
 */
claims: Record<string, string>, connection_id: string, connection_name: string, };

export type TrustedIssuer = { id: string, space_id: string, name: string, issuer: string, 
/**
 * The audience its tokens must carry for this server.
 */
audience: string, jwks_uri: string, mappings: Array<IssuerMapping>, created_by: string, created_at: number, };

export type ChannelState = { host: string, };

export type ApprovalChannels = { slack?: ChannelState, teams?: ChannelState, 
/**
 * Email the people who decide in the space (needs the server's mail relay).
 */
email: boolean, 
/**
 * Agents may ask a named person to approve now (push approval).
 */
push: boolean, 
/**
 * Notices also when a change is decided, not only when it is proposed.
 */
on_decided: boolean, 
/**
 * Whether the server has a mail relay (`--smtp-host`).
 */
mail_relay: boolean, };

export type ApprovalRequest = { id: string, workbook: string, workbook_name: string, changeset: string, 
/**
 * The agent connection that asks.
 */
agent: string, 
/**
 * The short text the agent shows on its side too, so the person knows it is the same request.
 */
binding_message?: string, 
/**
 * `pending`, `declined`, or what became of the changeset.
 */
status: string, created_at: number, expires_at: number, 
/**
 * The review page.
 */
review_path: string, };

/** Result type of each operation. */
export interface Results {
  analyze: AnalysisResult;
  analyses: SavedAnalysis[];
  save_analysis: SavedAnalysis;
  delete_analysis: null;
  dashboards: Dashboard[];
  dashboard: DashboardResult;
  save_dashboard: Dashboard;
  delete_dashboard: null;
  validations: Validation[];
  set_validations: ValidationReport;
  preview_transform: TransformPreview;
  apply_transform: TableInfo;
  inspect_formula: FormulaInspection;
  export_notes: ExportNotes;
  drill: ViewSpec;
  materialize_analysis: TableInfo;
  replace_preview: ReplacePreview;
  replace_apply: ReplaceOutcome;
  replace_undo: ReplaceOutcome;
  presentation: Presentation;
  save_presentation: Presentation;
  table_rule_values: ColumnRuleValue[];
  table_rule_marks: ColumnRuleMarks[];
  table_totals: ColumnTotal[];
  sheet_pivots: PlacedPivot[];
  table_uses: TableUse;
  pivot_columns: PivotColumn[];
  pivot_items: PivotItems;
  pivot_rows: PivotRows;
  pivot_create: PlacedPivot;
  pivot_set: PlacedPivot;
  pivot_move: PlacedPivot;
  pivot_refresh: PlacedPivot[];
  pivot_delete: null;
  sheet_slicers: SheetSlicer[];
  sheet_slicer_add: SheetSlicer;
  sheet_slicer_set: null;
  range_to_table: RangeTable;
  table_to_range: TableRange;
  functions: WorkbookFunction[];
  function_usage: FunctionUsage;
  test_function: FunctionTestResult[];
  publish_function: WorkbookFunction;
  pin_functions: WorkbookFunction[];
  delete_function: null;
  rename_function: WorkbookFunction;
  refresh_functions: number;
  tables: TableInfo[];
  open_view: ViewInfo;
  update_view: ViewInfo;
  view_info: ViewInfo;
  close_view: null;
  fetch: RowBlock;
  edit: EditOutcome;
  insert_rows: null;
  delete_rows: null;
  table_fill: EditOutcome;
  view_records: ViewRecords;
  record_places: (number | null)[];
  source_drafts: SourceDrafts;
  source_drafts_resolve: SourceDrafts;
  steps: StepList;
  step_undo: StepOutcome | null;
  step_redo: StepOutcome | null;
  agent_feed: AgentFeed;
  agent_writing_set: AgentWriting;
  agent_stop: null;
  agent_resume: null;
  assistant_state: AssistantState;
  assistant_send: null;
  assistant_stop: boolean;
  assistant_clear: null;
  assistant_set: null;
  assistant_sql: AssistantSql;
  undo: UndoOutcome | null;
  stats: Stats;
  find_in_view: FindResult;
  column_values: ColumnValues;
  view_sql: string;
  add_column: null;
  add_formula_column: null;
  update_formula: null;
  calculated_column: CalculatedColumn | null;
  convert_to_values: null;
  drop_column: null;
  rename_column: null;
  query: QueryResult;
  create_table_from_query: TableInfo;
  create_demo_table: TableInfo;
  drop_table: null;
  rename_table: string;
  sheets: SheetInfo[];
  sheet_create: SheetInfo;
  sheet_rename: null;
  sheet_delete: null;
  sheet_fetch: SheetBlock;
  sheet_table_fetch: SheetTableBlock[];
  area_read: AreaRead;
  area_stats: AreaStats;
  area_edge: AreaEdge;
  area_write: AreaWritten;
  table_view_set: SheetTable;
  sheet_set: SheetInfo;
  sheet_undo: boolean;
  sheet_redo: boolean;
  sheet_insert_rows: null;
  sheet_delete_rows: null;
  sheet_insert_columns: null;
  sheet_delete_columns: null;
  sheet_shift_cells: null;
  sheet_names: NamedRange[];
  sheet_define_name: NamedRange[];
  sheet_update_name: NamedRange[];
  sheet_delete_name: NamedRange[];
  sheet_cell_detail: CellDetail;
  sheet_region: CellArea;
  sheet_check_formula: FormulaProblem | null;
  sheet_fill: SheetInfo;
  sheet_drag_fill: SheetInfo;
  sheet_style: SheetInfo;
  sheet_format_cells: SheetInfo;
  sheet_format_preview: FormatPreview;
  sheet_cell_styles: NamedCellStyle[];
  sheet_cell_style: SheetInfo;
  sheet_cell_style_save: NamedCellStyle[];
  sheet_cell_style_delete: NamedCellStyle[];
  sheet_shows: SheetShows;
  sheet_shows_set: SheetShows;
  sheet_find: FindResult;
  sheet_replace: number;
  sheet_find_all: SheetMatches[];
  sheet_replace_all: number;
  sheet_replace_preview: SheetReplacePreview;
  comments: CellComment[];
  add_comment: CellComment;
  comment_people: Person[];
  assign_comment: CellComment;
  edit_comment: null;
  resolve_comment: null;
  delete_comment: null;
  sheet_border: SheetInfo;
  sheet_sort: SheetInfo;
  sort_lists: SortList[];
  set_sort_lists: null;
  sheet_charts: SheetChart[];
  table_buckets: Buckets | null;
  table_points: PointSample;
  table_boxes: BoxGroup[];
  chart_cells: ChartCells;
  move_chart: SheetInfo;
  chart_templates: ChartTemplate[];
  save_chart_template: null;
  delete_chart_template: null;
  set_sheet_charts: null;
  sheet_place_summary: SummaryPlaced;
  sheet_rules: SheetRules;
  set_sheet_rules: null;
  sheet_locks: LockedSheet[];
  set_sheet_locks: null;
  unprotect_sheet: null;
  workbook_structure: boolean;
  set_workbook_structure: null;
  sheet_rule_list: RuleList;
  sheet_rule_check: RuleAnswer | null;
  sheet_checkboxes: Checkboxes;
  sheet_rule_problems: RuleProblem[];
  sheet_rule_scales: RuleScale[];
  sheet_reorder: null;
  calculation: CalculationState;
  set_calculation: CalculationState;
  calculate: CalculationState;
  book_links: BookLinks;
  book_links_break: number;
  sheet_hide: null;
  hidden_sheets: string[];
  sheet_unhide: null;
  sheet_duplicate: SheetInfo;
  sheet_color: SheetInfo;
  sheet_freeze: SheetInfo;
  sheet_layout: SheetLayout;
  sheet_resize: null;
  sheet_links: CellLink[];
  sheet_link_set: null;
  goal_seek: GoalSought;
  sheet_data_tables: DataTable[];
  sheet_data_table_set: DataTable[];
  sheet_data_table_delete: DataTable[];
  sheet_data_tables_recalculate: DataTable[];
  sheet_scenarios: Scenario[];
  sheet_scenario_set: Scenario[];
  sheet_scenario_delete: Scenario[];
  sheet_scenario_show: null;
  sheet_scenario_report: SheetInfo;
  solve: Solved;
  solve_progress: SolveProgress;
  solve_stop: SolveProgress;
  sheet_forecast: SheetInfo;
  sheet_subtotals: SubtotalsMade;
  sheet_subtotals_remove: SubtotalsMade;
  sheet_consolidate: CellArea;
  sheet_advanced_filter: AdvancedFiltered;
  sheet_flash_fill: FlashFill;
  sheet_images: SheetImage[];
  sheet_shapes: SheetShape[];
  sheet_shapes_edit: SheetShape[];
  image_data: ImageFile;
  sheet_image_add: SheetImage;
  sheet_image_set: null;
  sheet_sparklines: DrawnSparkline[];
  sheet_sparklines_set: null;
  sheet_notes: CellNote[];
  sheet_note_set: null;
  sheet_trace: SheetTrace;
  sheet_formula_steps: FormulaSteps;
  sheet_checks: SheetChecks;
  sheet_special: SpecialCells;
  count_repeats: RepeatCount;
  remove_repeats: RepeatCount;
  preview_split: SplitPreview;
  split_column: SplitPreview;
  sheet_outline: SheetOutline;
  sheet_page_setup: PageSetup;
  set_sheet_page_setup: null;
  sheet_group: SheetOutline;
  sheet_fold: SheetOutline;
  sheet_fold_level: SheetOutline;
  sheet_set_hidden: null;
  sheet_merge: null;
  sheet_column_texts: string[];
  sheet_range_values: ValueCount[];
  sheet_numbers: (number | null)[][];
  sheet_filter: number;
  sheet_range_colors: RangeColors;
  sheet_clear_format: SheetInfo;
  sheet_paste: CellArea;
  sheet_paste_cells: CellArea;
  sheet_move: CellArea;
  create_sheet_from_query: SheetCopy;
  table_to_sheet: SheetCopy;
  saved_views: SavedView[];
  save_view: SavedView;
  rename_saved_view: SavedView;
  delete_saved_view: null;
  table_from_view: TableInfo;
  sheet_to_table: TableInfo;
  history: HistoryEntry[];
  schema: TableSchema[];
  export_query: QueryExport;
  sql_change: SqlChangeOutcome;
  saved_queries: SavedQuery[];
  query_versions: QueryVersion[];
  save_query: SavedQuery;
  rename_query: SavedQuery;
  delete_query: null;
  materialized: MaterializedTable[];
  refresh_materialized: MaterializedTable;
  cancel: boolean;
  recalculate: boolean;
  cancel_recalculation: boolean;
}

export type OpName = Op["op"];

/** Parameters of an operation (its request without `op`). */
export type Params<O extends OpName> = Omit<Extract<Op, { op: O }>, "op">;
