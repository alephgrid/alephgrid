//! TypeScript bindings for everything the server sends or accepts. `web/src/protocol.ts`
//! is generated from these Rust types; `tests/protocol.rs` fails when it is out of date
//! (regenerate with `UPDATE_BINDINGS=1 cargo test -p alephgrid-server --test protocol`).

use alephgrid_core::{
    FunctionDefinition, FunctionKind, FunctionTest, FunctionTestResult, FunctionVersion, WorkbookFunction, TestValue, TypedTestValue, TestValueKind, FunctionUsage, FunctionUseCell, FunctionUseColumn, FunctionDependent,
    Align, CellEdit, CellErrorMark, Column, ColumnType, FormulaLanguage, EditOutcome, ExportFormat, FilePreview, Filter, FilterOp, ImportProblem, Imported,
    HistoryEntry, Kind, MaterializedSource, MaterializedTable, ParamType, PreviewColumn, QueryKind, QueryParam, QueryPreview, QueryResult,
    QueryVersion, RowBlock, SavedQuery, SavedView, SheetBlock, CellArea, CellDetail, CellError, FillDirection, FormulaProblem, NamedRange, PastedCell, PasteMode, SheetCopy, SheetInfo, SheetInput, SortKey, SourceRevision, SqlChangeOutcome,
    Stats, TableInfo, TableSchema, UploadPreview, ViewInfo, ViewSpec, ColumnValues, ValueCount, FindHit, FindResult, CellStyle, StyledCell, StylePatch, SheetSearch, CellComment, SortBy, SheetColorRule, SheetRules, SheetValidation, SheetChart, SheetMatches, Axis, LineSize, MergeMode, SheetLayout,
};
use alephgrid_core::analysis::*;
use alephgrid_core::tools::{FormulaInspection, Rule, Transform, TransformPreview, Validation, ValidationReport};
use alephgrid_core::reports::{Calculated, ChartKind, Dashboard, DashboardResult, Measure, Slicer, Tile, TileResult};
use ts_rs::{Config, TS};

use crate::backup::{BackupEntry, BackupListing, BackupManifest, BackupStatus, Verified};
use crate::controls_report::{ControlAgent, ControlBackups, ControlMember, ControlSpace, ControlToken, ControlsReport};
use crate::http::{ImportRequest, JobStatus, ProfileChoice, RuntimeAction, RuntimeRequest, UploadCreated};
use crate::runtime::budget::{AllocationUsage, HostBudget, ResourceUsage};
use crate::runtime::controller::RuntimeStatus;
use crate::runtime::{
    AllocationState, Capability, ComputePolicy, ComputeState, ComputeProfile, FailureKind, IsolationClass, OwnershipAssignment, ProviderKind, Reservation,
    RuntimeAllocation, RuntimeFailure, RuntimeSpec, Transition,
};
use crate::auth::store::{AgentActivity, AgentConnection, AgentProposal, AgentReadUsage, AuditEvent, Invite, MemberKind, Org, OrgMember, PublicUser, Space, SpaceMember, Token};
use crate::auth::{AuthMode, Cap, OrgRole, SpaceRole};
use crate::auth::routes::SpaceProfiles;
use crate::library::{LibraryEntry, LibraryKind, LibraryVersion};
use crate::quota::{QuotaKind, QuotaLimits, SpaceUsage};
use crate::state::{Summary, WorkbookListing, WorkbookMeta, WorkbookPatch};
use crate::ws::{Event, Op, QueryExport};

const HEADER: &str = "\
// Generated from the Rust types in crates/alephgrid-core and crates/alephgrid-server.
// Do not edit: run `UPDATE_BINDINGS=1 cargo test -p alephgrid-server --test protocol`.

/** A cell as sent by the server: integers beyond ±(2^53 - 1) and decimals arrive as exact strings. */
export type CellValue = string | number | boolean | null;

/** One rendered sheet cell: [display, align, input?]; input is present when it differs from display. */
export type SheetCell = [string, Align, string?];

/** A WebSocket request frame. `mutation_id` makes a retried change apply once; `timeout_ms` caps the wait. */
export type Request = Op & { id: number; mutation_id?: string; timeout_ms?: number };

/** Machine-readable reason of a failed request. */
export type ErrorCode = \"overloaded\" | \"deadline_exceeded\" | \"cancelled\" | \"too_large\" | \"capacity\" | \"unavailable\"
  | \"not_allowed\" | \"sql_change\" | \"bad_parameter\" | \"schema_changed\"
  | \"unauthenticated\" | \"forbidden\" | \"not_found\" | \"bad_request\" | \"quota\" | \"conflict\";

/** A WebSocket reply frame. Changes carry the revision they committed as (`replayed` for a retry already applied).
 *  A `conflict` with `moved` addressed rows, columns or cells that moved or are gone: refresh, nothing to overwrite. */
export type Reply =
  | { id: number; ok: true; result: unknown; revision?: number; replayed?: boolean }
  | { id: number | null; ok: false; error: string; code?: ErrorCode; moved?: boolean };

/** Pushed after connecting. */
export type Hello = { event: \"hello\"; session: number; workbook: WorkbookMeta; revision: number; role: SpaceRole };
";

macro_rules! decls {
    ($cfg:expr, $out:expr, $($t:ty),* $(,)?) => {
        $(
            $out.push_str("\nexport ");
            $out.push_str(<$t as TS>::decl($cfg).trim());
            $out.push('\n');
        )*
    };
}

/// The result type of every operation, by op name (TypeScript type expressions).
/// `tests/api.rs` checks each against a real server reply.
pub const RESULTS: &[(&str, &str)] = &[
    ("analyze", "AnalysisResult"), ("analyses", "SavedAnalysis[]"), ("save_analysis", "SavedAnalysis"),
    ("delete_analysis", "null"), ("dashboards", "Dashboard[]"), ("dashboard", "DashboardResult"), ("save_dashboard", "Dashboard"),
    ("delete_dashboard", "null"), ("validations", "Validation[]"), ("set_validations", "ValidationReport"),
    ("preview_transform", "TransformPreview"), ("apply_transform", "TableInfo"), ("inspect_formula", "FormulaInspection"), ("export_notes", "ExportNotes"), ("drill", "ViewSpec"), ("materialize_analysis", "TableInfo"), ("replace_preview", "ReplacePreview"),
    ("replace_apply", "ReplaceOutcome"), ("replace_undo", "ReplaceOutcome"), ("presentation", "Presentation"), ("save_presentation", "Presentation"),
    ("table_rule_values", "ColumnRuleValue[]"), ("table_rule_marks", "ColumnRuleMarks[]"), ("table_totals", "ColumnTotal[]"),
    ("sheet_pivots", "PlacedPivot[]"), ("table_uses", "TableUse"), ("pivot_columns", "PivotColumn[]"), ("pivot_items", "PivotItems"), ("pivot_rows", "PivotRows"),
    ("pivot_create", "PlacedPivot"), ("pivot_set", "PlacedPivot"), ("pivot_move", "PlacedPivot"), ("pivot_refresh", "PlacedPivot[]"), ("pivot_delete", "null"),
    ("sheet_slicers", "SheetSlicer[]"), ("sheet_slicer_add", "SheetSlicer"), ("sheet_slicer_set", "null"),
    ("range_to_table", "RangeTable"), ("table_to_range", "TableRange"),
    ("functions", "WorkbookFunction[]"),
    ("function_usage", "FunctionUsage"),
    ("test_function", "FunctionTestResult[]"),
    ("publish_function", "WorkbookFunction"),
    ("pin_functions", "WorkbookFunction[]"),
    ("delete_function", "null"),
    ("rename_function", "WorkbookFunction"),
    ("refresh_functions", "number"),
    ("tables", "TableInfo[]"),
    ("open_view", "ViewInfo"),
    ("update_view", "ViewInfo"),
    ("view_info", "ViewInfo"),
    ("close_view", "null"),
    ("fetch", "RowBlock"),
    ("edit", "EditOutcome"),
    ("insert_rows", "null"),
    ("delete_rows", "null"),
    ("table_fill", "EditOutcome"),
    ("view_records", "ViewRecords"),
    ("record_places", "(number | null)[]"),
    ("source_drafts", "SourceDrafts"),
    ("source_drafts_resolve", "SourceDrafts"),
    ("steps", "StepList"),
    ("step_undo", "StepOutcome | null"),
    ("step_redo", "StepOutcome | null"),
    ("agent_feed", "AgentFeed"),
    ("agent_writing_set", "AgentWriting"),
    ("agent_stop", "null"),
    ("agent_resume", "null"),
    ("assistant_state", "AssistantState"),
    ("assistant_send", "null"),
    ("assistant_stop", "boolean"),
    ("assistant_clear", "null"),
    ("assistant_set", "null"),
    ("assistant_sql", "AssistantSql"),
    ("undo", "UndoOutcome | null"),
    ("stats", "Stats"),
    ("find_in_view", "FindResult"),
    ("column_values", "ColumnValues"),
    ("view_sql", "string"),
    ("add_column", "null"),
    ("add_formula_column", "null"),
    ("update_formula", "null"),
    ("calculated_column", "CalculatedColumn | null"),
    ("convert_to_values", "null"),
    ("drop_column", "null"),
    ("rename_column", "null"),
    ("query", "QueryResult"),
    ("create_table_from_query", "TableInfo"),
    ("create_demo_table", "TableInfo"),
    ("drop_table", "null"),
    ("rename_table", "string"),
    ("sheets", "SheetInfo[]"),
    ("sheet_create", "SheetInfo"),
    ("sheet_rename", "null"),
    ("sheet_delete", "null"),
    ("sheet_fetch", "SheetBlock"),
    ("sheet_table_fetch", "SheetTableBlock[]"),
    ("area_read", "AreaRead"),
    ("area_stats", "AreaStats"),
    ("area_edge", "AreaEdge"),
    ("area_write", "AreaWritten"),
    ("table_view_set", "SheetTable"),
    ("sheet_set", "SheetInfo"),
    ("sheet_undo", "boolean"),
    ("sheet_redo", "boolean"),
    ("sheet_insert_rows", "null"),
    ("sheet_delete_rows", "null"),
    ("sheet_insert_columns", "null"),
    ("sheet_delete_columns", "null"),
    ("sheet_shift_cells", "null"),
    ("sheet_names", "NamedRange[]"),
    ("sheet_define_name", "NamedRange[]"),
    ("sheet_update_name", "NamedRange[]"),
    ("sheet_delete_name", "NamedRange[]"),
    ("sheet_cell_detail", "CellDetail"),
    ("sheet_region", "CellArea"),
    ("sheet_check_formula", "FormulaProblem | null"),
    ("sheet_fill", "SheetInfo"),
    ("sheet_drag_fill", "SheetInfo"),
    ("sheet_style", "SheetInfo"),
    ("sheet_format_cells", "SheetInfo"),
    ("sheet_format_preview", "FormatPreview"),
    ("sheet_cell_styles", "NamedCellStyle[]"),
    ("sheet_cell_style", "SheetInfo"),
    ("sheet_cell_style_save", "NamedCellStyle[]"),
    ("sheet_cell_style_delete", "NamedCellStyle[]"),
    ("sheet_shows", "SheetShows"),
    ("sheet_shows_set", "SheetShows"),
    ("sheet_find", "FindResult"),
    ("sheet_replace", "number"),
    ("sheet_find_all", "SheetMatches[]"),
    ("sheet_replace_all", "number"),
    ("sheet_replace_preview", "SheetReplacePreview"),
    ("comments", "CellComment[]"),
    ("add_comment", "CellComment"),
    ("comment_people", "Person[]"),
    ("assign_comment", "CellComment"),
    ("edit_comment", "null"),
    ("resolve_comment", "null"),
    ("delete_comment", "null"),
    ("sheet_border", "SheetInfo"),
    ("sheet_sort", "SheetInfo"),
    ("sort_lists", "SortList[]"),
    ("set_sort_lists", "null"),
    ("sheet_charts", "SheetChart[]"),
    ("table_buckets", "Buckets | null"),
    ("table_points", "PointSample"),
    ("table_boxes", "BoxGroup[]"),
    ("chart_cells", "ChartCells"),
    ("move_chart", "SheetInfo"),
    ("chart_templates", "ChartTemplate[]"),
    ("save_chart_template", "null"),
    ("delete_chart_template", "null"),
    ("set_sheet_charts", "null"),
    ("sheet_place_summary", "SummaryPlaced"),
    ("sheet_rules", "SheetRules"),
    ("set_sheet_rules", "null"),
    ("sheet_locks", "LockedSheet[]"),
    ("set_sheet_locks", "null"),
    ("unprotect_sheet", "null"),
    ("workbook_structure", "boolean"),
    ("set_workbook_structure", "null"),
    ("sheet_rule_list", "RuleList"),
    ("sheet_rule_check", "RuleAnswer | null"),
    ("sheet_checkboxes", "Checkboxes"),
    ("sheet_rule_problems", "RuleProblem[]"),
    ("sheet_rule_scales", "RuleScale[]"),
    ("sheet_reorder", "null"),
    ("calculation", "CalculationState"),
    ("set_calculation", "CalculationState"),
    ("calculate", "CalculationState"),
    ("book_links", "BookLinks"),
    ("book_links_break", "number"),
    ("sheet_hide", "null"),
    ("hidden_sheets", "string[]"),
    ("sheet_unhide", "null"),
    ("sheet_duplicate", "SheetInfo"),
    ("sheet_color", "SheetInfo"),
    ("sheet_freeze", "SheetInfo"),
    ("sheet_layout", "SheetLayout"),
    ("sheet_resize", "null"),
    ("sheet_links", "CellLink[]"),
    ("sheet_link_set", "null"),
    ("goal_seek", "GoalSought"),
    ("sheet_data_tables", "DataTable[]"),
    ("sheet_data_table_set", "DataTable[]"),
    ("sheet_data_table_delete", "DataTable[]"),
    ("sheet_data_tables_recalculate", "DataTable[]"),
    ("sheet_scenarios", "Scenario[]"),
    ("sheet_scenario_set", "Scenario[]"),
    ("sheet_scenario_delete", "Scenario[]"),
    ("sheet_scenario_show", "null"),
    ("sheet_scenario_report", "SheetInfo"),
    ("solve", "Solved"),
    ("solve_progress", "SolveProgress"),
    ("solve_stop", "SolveProgress"),
    ("sheet_forecast", "SheetInfo"),
    ("sheet_subtotals", "SubtotalsMade"),
    ("sheet_subtotals_remove", "SubtotalsMade"),
    ("sheet_consolidate", "CellArea"),
    ("sheet_advanced_filter", "AdvancedFiltered"),
    ("sheet_flash_fill", "FlashFill"),
    ("sheet_images", "SheetImage[]"),
    ("sheet_shapes", "SheetShape[]"),
    ("sheet_shapes_edit", "SheetShape[]"),
    ("image_data", "ImageFile"),
    ("sheet_image_add", "SheetImage"),
    ("sheet_image_set", "null"),
    ("sheet_sparklines", "DrawnSparkline[]"),
    ("sheet_sparklines_set", "null"),
    ("sheet_notes", "CellNote[]"),
    ("sheet_note_set", "null"),
    ("sheet_trace", "SheetTrace"),
    ("sheet_formula_steps", "FormulaSteps"),
    ("sheet_checks", "SheetChecks"),
    ("sheet_special", "SpecialCells"),
    ("count_repeats", "RepeatCount"),
    ("remove_repeats", "RepeatCount"),
    ("preview_split", "SplitPreview"),
    ("split_column", "SplitPreview"),
    ("sheet_outline", "SheetOutline"),
    ("sheet_page_setup", "PageSetup"),
    ("set_sheet_page_setup", "null"),
    ("sheet_group", "SheetOutline"),
    ("sheet_fold", "SheetOutline"),
    ("sheet_fold_level", "SheetOutline"),
    ("sheet_set_hidden", "null"),
    ("sheet_merge", "null"),
    ("sheet_column_texts", "string[]"),
    ("sheet_range_values", "ValueCount[]"),
    ("sheet_numbers", "(number | null)[][]"),
    ("sheet_filter", "number"),
    ("sheet_range_colors", "RangeColors"),
    ("sheet_clear_format", "SheetInfo"),
    ("sheet_paste", "CellArea"),
    ("sheet_paste_cells", "CellArea"),
    ("sheet_move", "CellArea"),
    ("create_sheet_from_query", "SheetCopy"),
    ("table_to_sheet", "SheetCopy"),
    ("saved_views", "SavedView[]"),
    ("save_view", "SavedView"),
    ("rename_saved_view", "SavedView"),
    ("delete_saved_view", "null"),
    ("table_from_view", "TableInfo"),
    ("sheet_to_table", "TableInfo"),
    ("history", "HistoryEntry[]"),
    ("schema", "TableSchema[]"),
    ("export_query", "QueryExport"),
    ("sql_change", "SqlChangeOutcome"),
    ("saved_queries", "SavedQuery[]"),
    ("query_versions", "QueryVersion[]"),
    ("save_query", "SavedQuery"),
    ("rename_query", "SavedQuery"),
    ("delete_query", "null"),
    ("materialized", "MaterializedTable[]"),
    ("refresh_materialized", "MaterializedTable"),
    ("cancel", "boolean"),
    ("recalculate", "boolean"),
    ("cancel_recalculation", "boolean"),
];

/// Op names in the order `Op` declares them, read from its generated declaration.
pub fn op_names() -> Vec<String> {
    let decl = <Op as TS>::decl(&Config::new());
    decl.split("\"op\": \"").skip(1).filter_map(|rest| rest.split('"').next().map(String::from)).collect()
}

pub fn bindings() -> String {
    let cfg = Config::new().with_large_int("number");
    let mut out = HEADER.to_string();
    decls!(
        &cfg, out,
        crate::governance::verify::PublicVerification, crate::governance::verify::PublicReceipt, crate::governance::verify::PublicParty, crate::governance::verify::PublicCommit, crate::governance::verify::PublicNames, crate::governance::verify::PublicCheckpoint, crate::governance::verify::PublicCosigner, crate::governance::verify::PublicProof, crate::governance::verify::PublicLogKey, crate::governance::verify::PublicWitness, crate::governance::verify::PublicAnchor,
        Rule, Validation, ValidationReport, Transform, TransformPreview, FormulaInspection, Aggregate, Pivot, alephgrid_core::PivotSource, alephgrid_core::PivotSort, alephgrid_core::PivotField, alephgrid_core::PivotShow, alephgrid_core::PivotValue, alephgrid_core::PivotSpec, alephgrid_core::PlacedPivot, alephgrid_core::TableUse, alephgrid_core::PivotColumn, alephgrid_core::PivotItems, alephgrid_core::PivotRows, Measure, Calculated, ChartKind, Slicer, Tile, Dashboard, TileResult, DashboardResult, JoinKind, AnalysisSpec, AnalysisResult, SavedAnalysis, ReplaceSpec, alephgrid_core::ReplaceRows, alephgrid_core::SkippedColumn, ReplacePreview, ReplaceOutcome, DisplayKind, DisplayFormat, Condition, ColorRule, Presentation, alephgrid_core::ColumnColorRule, alephgrid_core::ColumnCondition, alephgrid_core::TableStyle, alephgrid_core::TotalKind, alephgrid_core::ColumnRuleValue, alephgrid_core::ColumnRuleMarks, alephgrid_core::ColumnTotal, alephgrid_core::SheetSlicer, alephgrid_core::SlicerPlace, alephgrid_core::RangeTable, alephgrid_core::TableRange,
        alephgrid_core::external::ResultType, alephgrid_core::external::ArgumentType, alephgrid_core::external::RuntimeIdentity, crate::python::Limits,
        FunctionDefinition, FunctionKind, FunctionTest, FunctionTestResult, FunctionVersion, WorkbookFunction, TestValue, TypedTestValue, TestValueKind, FunctionUsage, FunctionUseCell, FunctionUseColumn, FunctionDependent,
        Kind, FormulaLanguage, Column, CellErrorMark, TableInfo, SortKey, FilterOp, Filter, ViewSpec, SavedView, ViewInfo, RowBlock, CellEdit, EditOutcome,
        Stats, ColumnValues, ValueCount, FindHit, FindResult, alephgrid_core::ColumnMatches, alephgrid_core::ViewRows, alephgrid_core::SheetReplacePreview, alephgrid_core::ExportNotes, alephgrid_core::ExportNote, alephgrid_core::SheetReplaced, CellStyle, StyledCell, StylePatch, alephgrid_core::CellLine, alephgrid_core::CellLines, alephgrid_core::LinePatch, alephgrid_core::LinesPatch, alephgrid_core::CellFormat, alephgrid_core::RowHeights, alephgrid_core::NamedCellStyle, alephgrid_core::FormatPreview, alephgrid_core::SheetShows, alephgrid_core::CalculationOptions, alephgrid_core::CalculationState, alephgrid_core::BookLink, alephgrid_core::BookLinks, SheetSearch, CellComment, SortBy, alephgrid_core::SortOn, alephgrid_core::SortList, alephgrid_core::RangeColors, alephgrid_core::ColorOf, alephgrid_core::ColorFilter, alephgrid_core::CellShift, SheetColorRule, SheetRules, SheetValidation, SheetChart, alephgrid_core::ChartOptions, alephgrid_core::Buckets, alephgrid_core::PointSample, alephgrid_core::BoxGroup, alephgrid_core::ChartCells, alephgrid_core::Trend, alephgrid_core::TrendKind, alephgrid_core::ErrorBars, alephgrid_core::ErrorKind, alephgrid_core::ErrorSide, alephgrid_core::LabelPart, alephgrid_core::LabelPlace, alephgrid_core::ChartTemplate, alephgrid_core::ColorScale, alephgrid_core::ScalePoint, alephgrid_core::ScaleAt, alephgrid_core::DataBar, alephgrid_core::RuleScale, alephgrid_core::RuleKind, alephgrid_core::AlertStyle, alephgrid_core::RuleCell, alephgrid_core::ChipColor, alephgrid_core::RuleAnswer, alephgrid_core::Checkboxes, alephgrid_core::ShapeKind, alephgrid_core::ShapeAlign, alephgrid_core::SheetShape, alephgrid_core::ShapeEdit, crate::integrations::mentions::Person, crate::integrations::mentions::MentionNotice, alephgrid_core::ListCells, alephgrid_core::RuleList, alephgrid_core::SheetAllowed, alephgrid_core::EditableCells, crate::auth::sharelinks::ShareLink, crate::kept::Kept, crate::kept::KeptCopy, crate::kept::Versions, crate::kept::Templates, crate::templates::BuiltInTemplate, alephgrid_core::SheetLocks, alephgrid_core::SheetOutline, alephgrid_core::Paper, alephgrid_core::PageFit, alephgrid_core::PageMargins, alephgrid_core::PageText, alephgrid_core::LineRun, alephgrid_core::PageSetup, alephgrid_core::CellLink, alephgrid_core::CellNote, alephgrid_core::ImagePlace, alephgrid_core::SheetImage, crate::ws::ImageFile, alephgrid_core::CellPlace, alephgrid_core::GoalSought, alephgrid_core::CellSpot, alephgrid_core::DataTable, alephgrid_core::ScenarioCell, alephgrid_core::Scenario, alephgrid_core::SolveAim, alephgrid_core::LimitKind, alephgrid_core::SolveLimit, alephgrid_core::SolveMethod, alephgrid_core::SolveModel, alephgrid_core::SolveOutcome, alephgrid_core::SolvedCell, alephgrid_core::Solved, alephgrid_core::SolveProgress, alephgrid_core::ForecastPlan, alephgrid_core::Combine, alephgrid_core::SubtotalPlan, alephgrid_core::SubtotalsMade, alephgrid_core::SheetRange, alephgrid_core::ConsolidatePlan, alephgrid_core::AdvancedFilter, alephgrid_core::AdvancedFiltered, alephgrid_core::FlashFill, alephgrid_core::SparkKind, alephgrid_core::Sparkline, alephgrid_core::DrawnSparkline, alephgrid_core::SheetTrace, alephgrid_core::TracePlace, alephgrid_core::Repeats, alephgrid_core::RepeatCount, alephgrid_core::RepeatPair, alephgrid_core::SplitPlace, alephgrid_core::SplitBy, alephgrid_core::SplitPreview, alephgrid_core::LineGroup, alephgrid_core::LockedCells, alephgrid_core::LockedSheet, alephgrid_core::RuleProblem, alephgrid_core::Stacking, alephgrid_core::LegendPlace, alephgrid_core::ChartSource, crate::ws::SummaryPlaced, SheetMatches, Axis, LineSize, MergeMode, SheetLayout, QueryPreview, ParamType, QueryParam, SourceRevision, QueryResult, TableSchema, QueryKind, SavedQuery, QueryVersion,
        MaterializedSource, MaterializedTable, SqlChangeOutcome, QueryExport, crate::http::SheetsExported, alephgrid_core::xlsx::ExportedTable, ExportFormat, Align, SheetInfo, alephgrid_core::SheetTable, alephgrid_core::SheetTableInfo, alephgrid_core::SheetTableBlock, alephgrid_core::CalculatedColumn, alephgrid_core::TableSource, alephgrid_core::TableSourceKind, SheetBlock, alephgrid_core::GridRange, alephgrid_core::AreaRead, alephgrid_core::AreaStats, alephgrid_core::EdgeDirection, alephgrid_core::AreaEdge, alephgrid_core::AreaWritten, alephgrid_core::ViewRecords, SheetInput, SheetCopy, NamedRange, CellError, CellDetail, FormulaProblem, CellArea, FillDirection, PasteMode, PastedCell, alephgrid_core::PastedBorder, alephgrid_core::PasteShape, alephgrid_core::FormulaStep, alephgrid_core::FormulaSteps, alephgrid_core::CheckKind, alephgrid_core::SheetCheck, alephgrid_core::SheetChecks, alephgrid_core::SpecialKind, alephgrid_core::SpecialCells, Imported,
        SpaceRole, OrgRole, Cap, AuthMode, Org, Space, PublicUser, OrgMember, MemberKind, SpaceMember, Token, alephgrid_core::Label, alephgrid_core::Mask, alephgrid_core::ColumnLabel, alephgrid_core::MaskedColumn, AgentConnection, AgentReadUsage, crate::auth::store::SessionListing, crate::ops::Risk, AgentActivity, AgentProposal, Invite, AuditEvent, QuotaLimits, QuotaKind, SpaceUsage, LibraryKind, LibraryVersion, LibraryEntry,
        HistoryEntry, alephgrid_core::HistoryStep, alephgrid_core::StepInfo, alephgrid_core::StepList, alephgrid_core::StepOutcome, alephgrid_core::SheetEffect, alephgrid_core::EffectPlace, alephgrid_core::CellSample, crate::governance::assistant::AssistantOff, crate::governance::assistant::AssistantKey, crate::governance::assistant::provider::AssistantModel, crate::governance::assistant::AssistantProvider, crate::governance::assistant::AssistantSettings, crate::governance::assistant::AssistantStepState, crate::governance::assistant::AssistantItem, crate::governance::assistant::AssistantState, crate::governance::assistant::AssistantUpdate, crate::governance::assistant::AssistantSql, crate::governance::assistant::AssistantLook, crate::governance::direct::AgentFeed, crate::governance::direct::AgentStep, crate::governance::direct::AgentWaiting, crate::governance::direct::AgentTableChange, crate::governance::direct::AgentStopped, crate::governance::direct::AgentWriting, crate::governance::direct::AgentWriteMode, crate::governance::direct::TaintedWrites, alephgrid_core::UndoState, alephgrid_core::UndoKind, alephgrid_core::UndoOutcome, Summary, WorkbookMeta, WorkbookListing, WorkbookPatch, crate::preview::PreviewCell, crate::preview::WorkbookPreview, Event, Op,
        ColumnType, PreviewColumn, alephgrid_core::TypeChanges, FilePreview, UploadPreview, ImportProblem, alephgrid_core::Misfits, UploadCreated, ImportRequest, JobStatus,
        Capability, RuntimeSpec, IsolationClass, ProviderKind, ComputeProfile, ComputePolicy, ProfileChoice, SpaceProfiles, AllocationState, ComputeState, FailureKind, RuntimeFailure,
        Reservation, Transition, RuntimeAllocation, OwnershipAssignment, RuntimeStatus, RuntimeAction, RuntimeRequest,
        HostBudget, AllocationUsage, ResourceUsage, BackupEntry, BackupManifest,
        alephgrid_core::Check, alephgrid_core::CheckResult, alephgrid_core::PeriodLock, alephgrid_core::LockVerification,
        alephgrid_core::PremiseTable, alephgrid_core::TableChange, alephgrid_core::PremiseCheck, alephgrid_core::Premise,
        alephgrid_core::FigureSource, alephgrid_core::KeyFigure, alephgrid_core::FigureImpact, alephgrid_core::FigureValue, alephgrid_core::KeyAmount, alephgrid_core::ValuationResult,
        alephgrid_core::RevertRefusal, alephgrid_core::RevertPlan, alephgrid_core::CellConflict,
        alephgrid_core::SourceColumn, alephgrid_core::SourceDrafts, alephgrid_core::DraftCell, alephgrid_core::DraftInsert, alephgrid_core::DraftDelete, alephgrid_core::DraftAt, alephgrid_core::SourceCellEdit, alephgrid_core::SourceValue, alephgrid_core::SourceLink, alephgrid_core::RefreshOutcome, alephgrid_core::sources::Drift, alephgrid_core::sources::DriftKey,
        crate::governance::sources::LinkControl, crate::governance::sources::DriftReport, crate::governance::sources::LinkedTable, crate::governance::postgres::SourceEntry, crate::governance::sourceread::SourcePreview, crate::governance::sourceread::SourcePreviewColumn,
        crate::governance::exposure::ExposureKind, crate::governance::exposure::Direction, crate::governance::exposure::ExposureAction, crate::governance::exposure::ExposureBudget,
        crate::governance::exposure::ExposureLine, crate::governance::exposure::BudgetUsage,
        crate::governance::policy::RuleAction, crate::governance::policy::RuleMatch, crate::governance::policy::AmountMatch, crate::governance::policy::PolicyRule, crate::governance::policy::SpacePolicy, crate::governance::policy::Approval, crate::governance::policy::SampleRule, crate::governance::trust::Guard, crate::governance::trust::TrustPolicy, crate::governance::trust::Trust, alephgrid_core::Overwritten,
        crate::governance::policy::TrustBar, crate::governance::policy::SampleMethod, crate::governance::trust::Scorecard,
        alephgrid_core::readproof::Coverage, alephgrid_core::readproof::LeafTable, alephgrid_core::readproof::ReadLeaf, alephgrid_core::readproof::UnreadRows, alephgrid_core::readproof::CitedRows, alephgrid_core::readproof::CoveredTable, alephgrid_core::readproof::ReadProof,
        alephgrid_core::sampling::Stratum, alephgrid_core::sampling::SampledRow, alephgrid_core::sampling::SampleDraw, alephgrid_core::sampling::SampleDecision, alephgrid_core::sampling::SampleEvaluation,
        BackupListing, BackupStatus, crate::offsite::OffsiteStatus, Verified, crate::backup::BackupFile,
        crate::governance::tlog::CheckpointRow, crate::governance::tlog::Cosignature, crate::governance::selfcheck::Outcome,
        ControlSpace, ControlMember, ControlAgent, ControlToken, ControlBackups, ControlsReport,
        crate::integrations::hooks::HookRuleKind, crate::integrations::hooks::HookRule, crate::integrations::hooks::HookRules, crate::integrations::hooks::HookAuth, crate::integrations::hooks::GatewayHook,
        crate::integrations::feed::ReceiptFeed, crate::integrations::issuers::IssuerMapping, crate::integrations::issuers::TrustedIssuer,
        crate::integrations::approvals::ChannelState, crate::integrations::approvals::ApprovalChannels, crate::integrations::approvals::ApprovalRequest,
    );
    out.push_str("\n/** Result type of each operation. */\nexport interface Results {\n");
    for (op, ty) in RESULTS {
        out.push_str(&format!("  {op}: {ty};\n"));
    }
    out.push_str("}\n\nexport type OpName = Op[\"op\"];\n\n/** Parameters of an operation (its request without `op`). */\nexport type Params<O extends OpName> = Omit<Extract<Op, { op: O }>, \"op\">;\n");
    out
}
