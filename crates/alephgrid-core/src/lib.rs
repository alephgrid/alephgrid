//! Alephgrid engine: a spreadsheet-shaped API over DuckDB.
//!
//! * Tables are stored columnar in a single DuckDB file per workbook, so opening a
//!   workbook is instant (nothing is loaded into memory) and data never leaves your disk.
//! * Clients read through [`Workbook::open_view`] + [`Workbook::fetch`], asking only for
//!   the rows on screen.
//! * Formula columns are lazily evaluated DuckDB expressions.
//! * Free-form Excel-style sheets run on IronCalc and live in the same file.

pub mod area;
pub mod arrowio;
mod areawrite;
pub mod buckets;
mod calccolumn;
pub mod comments;
mod cleanup;
mod goalseek;
mod images;
mod notes;
mod ods;
mod sparklines;
mod outline;
mod sheetfollow;
mod sheetlocks;
pub mod sheetrules;
pub mod sheetcharts;
pub mod sheettables;
pub mod analysis;
pub use analysis::*;
pub mod catalog;
pub mod changeset;
pub mod sampling;
pub mod provenance;
pub mod checks;
pub mod figures;
pub mod locks;
pub mod premises;
pub mod readproof;
pub mod sheetlabels;
pub mod xlsx;
mod xlsxparts;
pub mod descriptions;
pub mod labels;
pub mod sources;
pub mod drafts;
mod places;
pub mod evidence;
pub mod regions;
pub mod faults;
mod formula;
mod formula_route;
pub mod external;
pub mod functions;
pub use functions::{FunctionDefinition, FunctionDependent, FunctionKind, FunctionTest, FunctionTestResult, FunctionUsage, FunctionUseCell, FunctionUseColumn, FunctionVersion, StoredResults, TestValue, TestValueKind, TestedPython, TypedTestValue, WorkbookFunction};
pub mod import;
pub mod limits;
mod links;
pub mod model;
mod queries;
mod reads;
pub mod recalc;
pub mod results;
pub mod reports;
pub mod tools;
pub mod undo;
pub mod sheets;
pub mod sql;
mod sqlchange;
pub mod steps;
mod sqllex;
pub mod sqlpolicy;
pub mod storage;
pub mod table_formula;
pub mod wire;
mod workbook;

pub use model::*;
pub use changeset::{AgentChange, CellSample, CellWrite, ChangeOp, Changeset, ChartPatch, Effect, EffectPlace, NewChangeset, SheetEffect, SheetOp, TableEffect};
pub use provenance::{Outcome, Overwritten};
pub use checks::{Check, CheckResult};
pub use figures::{FigureImpact, FigureSource, FigureValue, GroupValues, KeyAmount, KeyFigure, PeriodChange, RevertGroup, RevertRefusal, Valuation, ValuationResult};
pub use premises::{Premise, PremiseCheck, PremiseTable, TableChange};
pub use locks::{LockVerification, PeriodLock};
pub use descriptions::Description;
pub use labels::{ColumnLabel, Label, Mask, MaskedColumn, Masking};
pub use sources::{RefreshOutcome, SourceColumn, SourceLink};
pub use drafts::{DraftAt, DraftCell, DraftDelete, DraftInsert, SourceCellEdit, SourceDrafts, SourceValue};
pub use regions::{Region, RegionPage, RegionRelation};
pub use calccolumn::CalculatedColumn;
pub use area::{AreaEdge, AreaRead, AreaStats, EdgeDirection, GridRange, ViewRecords};
pub use areawrite::{AreaWritten, SheetStep};
pub use buckets::Buckets;
pub use comments::CellComment;
pub use sheets::trace::{SheetTrace, TracePlace};
pub use goalseek::{CellPlace, GoalSought};
pub use images::{image_kind, ImagePlace, SheetImage, MAX_IMAGE_BYTES};
pub use notes::CellNote;
pub use sparklines::{DrawnSparkline, SparkKind, Sparkline};
pub use sheets::weblinks::CellLink;
pub use cleanup::{RepeatCount, RepeatPair, Repeats, SplitBy, SplitPlace, SplitPreview};
pub use outline::{LineGroup, SheetOutline};
pub use sheetlocks::{LockedCells, LockedSheet, SheetLocks};
pub use sheetrules::{ColorScale, DataBar, ListCells, RuleKind, RuleList, RuleProblem, RuleScale, ScaleAt, ScalePoint, SheetColorRule, SheetRules, SheetValidation};
pub use sheetcharts::{ChartOptions, ChartSource, LegendPlace, SheetChart, Stacking};
pub use sheettables::{SheetTable, SheetTableBlock, SheetTableInfo, TableSource, TableSourceKind};
pub use sheets::{SheetMatches, Axis, LineSize, MergeMode, SheetLayout, SortBy, SheetSearch, CellStyle, StyledCell, StylePatch, Align, CellArea, CellDetail, CellError, FillDirection, FormulaProblem, NamedRange, PastedCell, PasteMode, SheetBlock, SheetInfo, SheetInput};
pub use import::{guess_encoding, ColumnType, FilePreview, ImportOptions, ImportProblem, PreviewColumn};
pub use queries::SchemaChanged;
pub use results::{ResultsActivity, RESULTS_MIN_ROWS};
pub use sqlpolicy::{BadParameter, IsChange, NotAllowed, ParamType, QueryParam};
pub use steps::{StepInfo, StepList, StepOutcome};
pub use storage::{HistoryEntry, HistoryStep, OpenReport, TooNew, WrongWorkbook};
pub use undo::{CellConflict, ExcludeKeys, RevertPlan, UndoKind, UndoOutcome, UndoState};
pub use workbook::{Committed, Imported, Mutation, Reader, SheetCopy, UploadPreview, Workbook};

/// DuckDB handles the server uses for progress and cancellation.
pub mod duckdb_handles {
    pub use duckdb::progress::{ProgressHandle, QueryProgress};
    pub use duckdb::InterruptHandle;
}

#[cfg(test)]
mod tests;

/// The DuckDB library version this build links (for receipts and diagnostics).
pub fn duckdb_version() -> String {
    static V: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    V.get_or_init(|| {
        duckdb::Connection::open_in_memory()
            .and_then(|c| c.query_row("SELECT version()", [], |r| r.get::<_, String>(0)))
            .unwrap_or_else(|_| "unknown".into())
    })
    .clone()
}
