# Alephgrid compatibility patch set 1

Base: crates.io ironcalc_base 0.9.1, copied from the locally cached published crate.
License: MIT OR Apache-2.0; original license files and third-party notices retained.
Owner: Alephgrid maintainers. Status: local patch, not an upstream-approved release.

Changes:
- Text criteria `"<=x"` and `">=x"` (COUNTIF/SUMIF/AVERAGEIF and the *IFS forms) compare in
  the right direction; upstream counted text after `x` for `<=` and before it for `>=`.
- COUNTIFS checks both range dimensions against the first criteria range.
- Shared IFS aggregation checks criteria dimensions against the result range (SUMIFS,
  AVERAGEIFS, MINIFS and MAXIFS).
- TEXTJOIN with ignore_empty skips scalar and range empty strings. This is Alephgrid's
  explicit contract; it is not a claim of independently measured Excel parity.
- VLOOKUP distinguishes nonpositive indexes (#VALUE!) from out-of-bounds indexes (#REF!).
- XLOOKUP accepts array-valued lookup vectors with same-shape array/range results,
  reusing the existing search algorithms. Existing range lookup behavior is retained.
- LEFT, RIGHT and MID convert numeric text and logical count/position arguments, as
  their other numeric arguments already did (`self.text_number`). The text argument is
  still checked first, so its error wins. Added 30 October 2026 (coercion matrix).
- The parser rejects input left after a complete expression (`=1 2`, `=1+2)`,
  `SIN(x)(3)`) instead of silently dropping it; such cells keep their text and show
  #ERROR!. A missing final `)` is still completed. Unexpected-token errors report where
  the token starts instead of position 0. Two upstream parser tests that pinned the old
  behavior are updated (`test_parser_bad_formula_3`, `sin_is_not_immediately_invocable`).
  Added 30 October 2026 (F.03 error locations).

- A scalar formula whose result becomes a multi-cell array (a name redefined as a range
  after the formula was entered) shows #VALUE! "Array result in scalar context" in debug
  builds too; an upstream `debug_assert!` panicked there. Alephgrid re-enters such cells
  after a name change so they spill as if typed now. Added 30 October 2026.

- `UserModel::ensure_unrecorded_sheet` and `UserModel::set_unrecorded_input` create a very
  hidden sheet and write its cells without entering the undo history. Alephgrid keeps anchors
  for the sheet cells table formulas read there (F.09), so the engine moves them with their
  cells while undoing a user's change never undoes that bookkeeping. Additions only; no
  existing behavior changes. Added 30 October 2026 (F.09).

- External functions (patch set 2, phase 8): `Model::set_external_functions` /
  `UserModel::set_external_functions` register a host hook (`src/external.rs`). A call of a
  name the hook claims (not a built-in, not bound by LET) evaluates its arguments (ranges and
  arrays as rows of values, whole rows and columns trimmed to the used area, at most 100,000
  cells) and returns what the hook answers. Without a hook nothing changes. Alephgrid answers
  from its cache of Python results and says "Calculating" (`#CALC!`) for the rest. Maintenance:
  one new module and about 130 lines in `model.rs` (`call_external`, `external_value` and the
  check in `NamedFunctionKind`) to carry to each IronCalc upgrade; an upstream
  custom-function API would replace it. Added 31 October 2026.

Upstream test suite (`cargo test --lib` in a copy of this directory with the repository's
rust-toolchain.toml): original 0.9.1 passes 2765 (8 ignored); patched passes 2765 after the
two test updates above (rerun 30 October 2026 with the F.09 additions: 2765 pass).

Regression evidence lives in alephgrid-core tests::catalog. Keep the upstream
source diff small; do not format or change unrelated dependency code.
Related XLOOKUP issue: https://github.com/ironcalc/IronCalc/issues/1338
No issue/PR has been submitted and current upstream has not yet been reproduced.

Removal: adopt a pinned upstream release/commit only when all desired-result and
source-edit/undo/reopen regressions pass without this patch, review the upstream
source diff, then remove this directory and the root Cargo patch declaration.
Review this patch before each dependency upgrade and before the F.15 release gate.

Original crates.io archive checksum recorded in the pre-patch lockfile:
`ecf55ea346dcda5e0f0034d8300dc2d40ffbcb64e7c4db23bfa1d8a0cf11c738`.
This identifies the original archive, not the patched directory.

## Security limits (SEC.07, SEC.09, SEC.12; 1 November 2026)

- `evaluation.rs`, `model.rs`: an evaluation reads at most `visit_budget` cells
  (`DEFAULT_VISIT_BUDGET`, set by Alephgrid through `set_evaluation_limits`), a range may
  declare at most `MAX_RANGE_CELLS` and become an array of at most `MAX_ARRAY_CELLS`; a
  `cancel` flag stops a running evaluation; `evaluation_stopped()` says why. `clip_to_used_area`
  clips every range, not only whole rows and columns, and the COUNT/COUNTA/COUNTBLANK/AVERAGE/
  AVERAGEA/MIN/MAX/AND/OR/XOR/CONCAT/MULTINOMIAL walkers clip through `clip_range`
  (COUNTBLANK adds the skipped area as blanks).
- `expressions/parser/mod.rs`: at most `MAX_FORMULA_CHARS` characters, `MAX_NESTING` levels
  and `MAX_OPERATORS` operators per formula; beyond, a parse error node.
- `user_model/common.rs`, `user_model/history.rs`: `set_queue_changes(false)` keeps no queue
  for remote models; `forget_oldest_undo`, `undo_len`, `clear_history` let the host bound
  the history.

Regression evidence: alephgrid-core `tests::security`. These are not upstream behaviour.

## Scientific format sign (S.02; 1 November 2026)

- `formatter/format.rs`: a value from 1 to 10 formatted with `0.00E+00` showed `E-00`; the
  exponent is negative only below 1. Regression: alephgrid-core
  `tests::sheetformat::number_formats_change_the_display_not_the_value`.

## LAMBDA calls are bounded (security run-2; 2 November 2026)

- `functions/logical/lambda.rs`, `evaluation.rs`: `call_lambda` and `call_lambda_with_values`
  go through `enter_lambda`, which refuses a call (`#CALC!`) past `MAX_LAMBDA_DEPTH` (1000)
  calls inside one another or past the evaluation's stack limit measured from the outermost
  call, and charges one visit (`Evaluation::spend`) so the budget, deadline and cancel stop
  long chains. Upstream, a lambda that calls itself (`=LAMBDA(g,g(g))(LAMBDA(g,g(g)))`, or a
  defined name whose LAMBDA calls its own name) recursed until the thread's stack
  overflowed, which ends the process. Regression: alephgrid-core
  `tests::security::lambda_recursion_is_an_error_not_a_stack_overflow`.

## Cut and paste onto another sheet (F.04d; 7 November 2026)

- `user_model/clipboard.rs`: a cut reads the moved formulas on the sheet they come from (the
  source sheet), not the sheet they are pasted on; copies are unchanged.
- `expressions/parser/move_formula.rs`: `MoveContext::moved_to` names the sheet a cut area lands
  on when it is another sheet. References into the area then point there (unqualified in a
  formula on that sheet, qualified elsewhere); references from moved formulas to cells left
  behind already named their sheet. `None` keeps the upstream same-sheet behaviour.
- `cut_paste.rs`, `model.rs`: formulas elsewhere and defined names that refer to the moved
  cells follow them to the other sheet (also when the cell address stays the same, e.g. A1 to
  A1); conditional formats stay on their sheet on a cross-sheet cut (a range cannot span two
  sheets). Upstream, a cut to another sheet left references in moved formulas pointing at the
  target sheet's cells and moved outside references within the source sheet.
  The upstream `test_move_formula.rs` contexts gain `moved_to: None`.

Regression: alephgrid-core `sheets::editing::tests::cut_to_another_sheet_moves_cells_and_references`
(fails without this patch: `=C1+A1` moved from Data to Other read `=C1+D5`, the wrong C1).
The upstream test suite was not rerun for this patch (it needs a copy outside the workspace and
its own build); rerun it with the next review.

## Long column names do not overflow (fuzz finding; 7 November 2026)

- `expressions/utils/mod.rs`: `column_to_number` accumulates with checked arithmetic and
  returns its existing "Column is not valid." error when the letters overflow `i32`.
  Upstream, a reference-like token with seven or more letters (`=gaaAaAA$`, read as column
  `GAAAAAA`) overflowed `column_number * 26`, which panics in debug builds (the bounded fuzz
  target `sheet_formula_check_is_total_on_any_text` found it) and wraps silently in release
  builds. Upstream status: not reported yet. Remove when upstream checks the overflow.
  Regression: alephgrid-core `tests::fuzz::sheet_formula_check_is_total_on_any_text` (fixed
  cases; panicked without this patch). The upstream test suite was not rerun for this patch.

## Text stays text when rows or columns are inserted or deleted (22 December 2026)

- `actions.rs`: `move_cell` moves a value cell as it is. Upstream typed the shown text in again,
  so the text `=1+1` became a formula and the text `007` the number 7 when a column was
  inserted left of it, and undo did not bring the text back. Formula cells are unchanged.
  Regression: alephgrid-core `tests::area::ordinary_columns_left_of_a_table_move_it`. The
  upstream test suite was not rerun for this patch.

## Undo steps kept outside the model (22 December 2026)

- New `user_model/steps.rs`: `UserModel::take_step` takes the undo history out of the model as
  one `StepDiffs` (bytes that can be stored), `replay_step` undoes or redoes such a step later,
  finding each sheet by its stable id, and `cell_marks` hashes cells to tell whether someone
  changed them since. `StepDiffs::footprint` and `cells` say what a step touched. `sizes` says whose columns or rows it resized. A sheet that
  redo adds again gets the id it had. `common.rs` gains `take_history`; the types are exported
  from `lib.rs`. Upstream's own undo and redo are unchanged. Alephgrid keeps one undo log for
  sheets and tables (alephgrid-core `steps.rs`), which needs the diffs outside the model.
  Regression: alephgrid-core `tests::steps`.

## Computed references do not read columns the host keeps (22 December 2026)

- `model.rs`, `functions/lookup_and_reference/mod.rs`, `user_model/common.rs`:
  `set_guarded_columns` names columns whose values are not in the model (Alephgrid's Tables).
  An `INDIRECT` or `OFFSET` whose result lies over them is `#REF!` with a reason; upstream has no
  such columns and would read them as empty. `ROW`, `ROWS`, `COLUMN` and `COLUMNS` ask only where
  a reference is, so they still answer. With no guarded columns nothing changes.
  Regression: alephgrid-core
  `tests::formula_route::a_computed_address_into_a_table_is_an_error_with_a_reason`. The upstream
  test suite was not rerun for this patch.

## An empty cell has no leading quote (23 December 2026)

- `model.rs`: the localized cell content of an empty cell is empty, even when its style still has
  the quote prefix. Upstream, clearing a cell typed as text (`'=1+1`) left a cell that shows a
  lone `'` when it is edited. Seen by hand after an undo; no regression test yet. The upstream
  test suite was not rerun for this patch.

## What typed text is worth (23 December 2026)

- `formatter/format.rs`: `number_typed` says which number a typed text makes in a cell, by the
  same parser that `set_user_input` uses. Alephgrid checks typed values against a cell's rule with
  it. Nothing else changed.

## Added functions and corrected results (23 December 2026)

Additions:

- New `functions/extra/`: 77 functions behind one variant, `Function::Extra(ExtraFunction)`.
  49 are calculated and 28 always refuse. `ExtraFunction` is exported from `lib.rs`, with the name,
  the group and the reason of a refusal. They are not in `language.bin`, so they have one name in
  every language. `functions/mod.rs`, `static_analysis.rs`, `units.rs` and `stringify.rs` know the
  variant. Nothing here reaches the network or reads a file: `xml.rs` (FILTERXML) is our own small
  reader without DTDs and entities, with limits on size, depth and work.
- FORECAST.ETS, .CONFINT, .SEASONALITY and .STAT are calculated; upstream they are stubs.
- `(A1,C3)`, several references in one argument, parses to a union. Functions that take a list of
  arguments read each reference; AREAS and INDEX count them.
- A function of the workbook, a defined LAMBDA or a LET name wins over an added function with the
  same name, so older workbooks do not change.
- A function name can stand for a LAMBDA in GROUPBY and PIVOTBY. XLSX files get the prefix `_xleta.`.

Corrected results:

- **Typed arguments.** STDEV, STDEV.S, STDEV.P, STDEVP, STDEVA, STDEVPA, the VAR family, DEVSQ and
  SUMSQ count numbers and logicals typed as arguments, also numbers typed as text. Other text is
  `#VALUE!`.
- **Ranges of different sizes** are `#N/A` in CHISQ.TEST, CORREL, PEARSON, RSQ, FORECAST,
  FORECAST.LINEAR, INTERCEPT, SLOPE, STEYX, SUMX2MY2, SUMX2PY2, SUMXMY2 and the paired T.TEST.
- **One value where a range is expected.** COVARIANCE.P, COVARIANCE.S, F.TEST and T.TEST take a
  single number or cell, and give `#DIV/0!` where the reference says so.
- **Error values and limits** as documented: MINA and MAXA without values (0), SKEW.P, DECIMAL, COT,
  CSC, SEC, MDETERM and MINVERSE with an empty cell, FVSCHEDULE, NPV at a rate of -1, EOMONTH before
  1900, IMLN, IMLOG10 and IMLOG2 of 0, WRAPCOLS and WRAPROWS, INFO.
- **Bond dates.** ODDFPRICE, ODDFYIELD, ODDLPRICE and ODDLYIELD check the order of their dates.
- **CONVERT** used 273.5 instead of 273.15 for Celsius.
- **Omitted arguments** take their defaults in ADDRESS, TAKE, EXPAND, TEXTBEFORE, TEXTAFTER, TREND,
  GROWTH, LINEST and LOGEST.
- **Arrays.** CHOOSEROWS and CHOOSECOLS take arrays of indexes. SORTBY sorts columns by a row.
  XLOOKUP returns whole rows or columns of the return range. TREND and GROWTH keep the orientation.
  CONCAT and TEXTJOIN take arrays that other functions give.
- **AVERAGEIF** gives the average range the size of the criteria range.
- **Regular expressions.** REGEXEXTRACT has return_mode and case_sensitivity, and gives the whole
  match by default (upstream gave the first group). REGEXREPLACE has occurrence and
  case_sensitivity. REGEXTEST has case_sensitivity.
- **LAMBDA helpers.** BYCOL, BYROW, MAKEARRAY and MAP give one `#VALUE!` for a LAMBDA with the wrong
  number of parameters.
- **Text.** VALUE reads times. VALUETOTEXT has its format argument. NUMBERVALUE drops inner spaces
  and reads empty text as 0. ARABIC reads a minus sign.
- **IMSUM and IMPRODUCT** take any number of arguments.
- **SHEETS and SHEET** take a reference.

Upstream tests that pinned the old results are updated: `test_cell_info_n_sheets.rs`,
`text_functions/fn_regex.rs`, `test_fn_bond_functions.rs` (settlement before the last interest
date) and the forecast stub test in `test_fn_depreciation.rs`.

Regression: alephgrid-core `tests::scoreboard` with `data/function_cases.jsonl`.

## The selection stays on its sheet when an earlier one is deleted (23 December 2026)

- `user_model/common.rs` (`delete_sheet`) and `user_model/undo_redo.rs` (redo of it): the selected
  sheet moves down one index with its sheet. Upstream, deleting a sheet left of a selected last
  sheet left a selection past the end, and the next `move_sheet` failed with "Invalid worksheet
  index". Regression: `deleting_an_earlier_sheet_keeps_the_selection_on_its_sheet` and
  alephgrid-core `tests::sheettables`.

## The value of a part of a formula (24 December 2026)

- `formula_part.rs` (new): `Model::copy_to_read` makes a copy that only reads, and
  `Model::evaluate_part` gives the value of a part of a formula in the place of a cell. For the
  "Evaluate formula" panel. Regression: alephgrid-core `sheets::audit`.
- `evaluation.rs`: `stored_only`. On such a copy a formula cell gives the value it holds; no cell is
  evaluated.

## A formula as a rule for cells (24 December 2026)

- `formula_rule.rs` (new): `Model::evaluate_rule` says for which cells a formula written for one of
  them holds, on a copy that only reads. `Model::rule_after` gives the formula after rows or columns
  were inserted, deleted or moved. `typed_time` reads a text as a time of day. For allowed values by formula. Regression: alephgrid-core
  `tests::insertthings`.

## Intersection, sheet numbers and more functions (24 December 2026)

- `expressions/parser/mod.rs` (`parse_common_cells`), `stringify.rs`, `move_formula.rs`,
  `static_analysis.rs`: a space between two references keeps the cells both have. It is the call
  `ExtraFunction::Intersect` in the tree and is written back as a space. It binds tighter than any
  other operator but the colon. A bracketed intersection stays in its brackets.
- `functions/extra/reference.rs` (new): `cells_in_common` (`#NULL!` when there is none) and
  `SPARKLINE`, which checks its arguments and gives empty text; the host draws. It draws only as
  the whole formula of a cell.
- `functions/extra/calendar.rs` (new): `DAYSINMONTH`, `DAYSINYEAR`, `WEEKSINYEAR`, `ISLEAPYEAR`,
  `EASTERSUNDAY`, `WEEKS`, `MONTHS`, `YEARS`. `units.rs`: `EASTERSUNDAY` shows as a date.
- `functions/engineering/complex.rs`: `IMTANH`, `IMCOTH`, `IMLOG`. `functions/extra/aggregate.rs`:
  `PERCENTIF`. `functions/extra/text.rs`: `ROT13`.
- `functions/information/mod.rs`: `SHEET`, `SHEETS` and `INFO("numfile")` leave out the hidden sheets
  that Alephgrid keeps for itself (`_rf_…`); they were counted before. `INFO("directory")`,
  `INFO("origin")` and `INFO("osversion")` give `#N/A` with the reason instead of `#N/IMPL!`.
- Regression: `data/function_cases.jsonl`, alephgrid-core `scoreboard_added_functions_in_formulas` and
  `a_formula_can_draw_a_sparkline`.

## More cell formats (24 December 2026)

- `user_model/area_format.rs` (new): double underline, raised and lowered text, indent, rotation and
  shrink to fit. They are packed into `Font::family` above the family class (`Font::more`,
  `Font::set_more`): the structs keep their shape, so stored workbooks and undo steps still open and
  the crates.io reader and writer still compile. New style paths: `font.name`, `font.underline`,
  `font.script`, `alignment.indent`, `alignment.shrink`, `alignment.rotation`. Upstream has none.
- The same file: `UserModel::set_area_lines` sets or takes off each side of an area (upstream can only
  take off all four), and `UserModel::apply_named_style` works on a given area, not on the selection.
- `types.rs`: `BorderStyle` has `Dashed`, `Hair`, `DashDot` and `DashDotDot`, at the end, because
  stored workbooks hold the position. `user_model/border_utils.rs` ranks lines by an own table.
- `user_model/common.rs` (`update_style`): `font.u` takes a double underline off; clearing the
  alignment clears the packed part too.
- `styles.rs` (`get_style_index_for_applied_style`): the packed alignment follows the alignment, not
  the font, when a named style includes only one of them.

Regression: `user_model/area_format.rs` and alephgrid-core `tests::cellformat`.

## References across sheets (24 December 2026)

- `spans.rs` (new): `Sheet1:Sheet3!A1` reads the same cells of every sheet from the first tab to the
  last. In the tree it is a `WrongReferenceKind` or `WrongRangeKind` whose sheet is `First:Last`, so no
  stored type changes. `functions/mod.rs` sends a call with such an argument to
  `evaluate_over_sheets`; functions that do not take several sheets give `#VALUE!`, and so does a
  span outside a function (`model.rs`). Sheets that the host keeps for itself (`_rf_…`) are left out.
- `expressions/lexer/mod.rs` (`consume_span_of_sheets`), `expressions/parser/mod.rs`,
  `expressions/utils/mod.rs` (`quote_name`): reading and writing one, `'Q 1:Q 4'!A1` with quotes.
- `waiting.rs`: a renamed sheet is renamed in spans. `user_model/common.rs` (`keep_spans`): when an
  end is deleted or moved past the other end, the span ends at the next sheet inside, in the same undo
  step. Formulas of array ranges (Ctrl+Shift+Enter) and defined names are not rewritten.
- `expressions/parser/stringify.rs` (`rename_sheet_in_node`): a range on a sheet that does not exist is
  no longer renamed along with another sheet. Upstream pointed broken references at the renamed sheet.
- `Model::spans_read` and `Model::sheets_meant` tell a host which cells a span reads.

Regression: alephgrid-core `tests::calculation`.

## Calculating by hand and in rounds (24 December 2026)

- `calculation.rs` (new): `Calculation { manual, iterate, max_rounds, max_change }`, set with
  `set_calculation` and not stored by the engine. By hand, cells keep the results they have, new
  formulas get one, and `calculate_now` or `calculate_sheet` works out the rest. With `iterate`, a
  formula in a loop reads the value its cell had in the round before, until nothing changes by
  `max_change` or the rounds are over. A loop through an array stays `#CIRC!`. Both are off by default.
- `evaluation.rs`: `evaluate` keeps held cells and goes round; `user_model/common.rs` has the same
  calls for `UserModel`.

Regression: alephgrid-core `tests::calculation`.

## Formulas over other workbooks (24 December 2026)

- `outside.rs` (new): `Workbook::formulas_to_values` turns chosen formulas into the values their cells
  hold, before a model is made. An import uses it for formulas such as `[1]Sheet1!A1`, which became
  errors before.

Regression: alephgrid-core `tests::calculation`.

## Pivots of the host (24 December 2026)

- `functions/extra/pivot.rs` (new): `GETPIVOTDATA` is calculated. The engine has no pivots of its own: it
  asks the host's `PivotLookup` (set with `set_pivots`) which cell shows the value, and reads that cell.
  Without a host, or when the value is not shown, the answer is `#REF!`.
- `user_model/common.rs`: `set_pivots`, and `set_unrecorded_style`, which formats a cell outside the undo
  history as `set_unrecorded_input` fills one.

Regression: alephgrid-core `tests::pivots` and `tests::scoreboard`.

## Hidden formulas (24 December 2026)

- `hidden_formulas.rs` (new): `Model::set_hidden_formulas` takes the areas whose formulas are hidden, by
  the id of their sheet. The host sets them from its sheet locks. The engine stores nothing and asks
  nobody. `UserModel` has the same call, and copies made to read (`formula_part.rs`) keep them.
- `functions/lookup_and_reference/mod.rs`: `FORMULATEXT` of such a cell is `#N/A`, as for a cell without
  a formula.

Regression: `test_fn_formulatext.rs` (`a_hidden_formula_is_not_told`) and alephgrid-core
`tests::protection`.

## Shown times and halves (25 December 2026)

- `formatter/format.rs`: a time is taken to the nearest millisecond, or to the nearest second where the
  format shows seconds, before it is cut into hours, minutes and seconds. `=TIME(0,13,0)` showed 0:12,
  and seconds could show as 60.
- `formatter/format.rs`: a half is rounded away from zero, by the number as it is written with 15 digits:
  735416.5 as `#,##0` was 735,416 and is 735,417. A number such as -1 as `0` keeps its minus.

Regression: `formatter/test/test_time.rs` (`times_that_are_not_exact`) and
`formatter/test/test_general.rs` (`halves_are_rounded_away_from_zero`).

## The bounds of a sheet are kept (25 December 2026)

- `sheet_data/chunks.rs`: `SheetData::bounds` keeps the smallest area that holds every cell until a change
  makes it untrue. The field is not saved (`#[bitcode(skip)]`), so files are as before.
- `sheet_data/row.rs`: `first_and_last_column`.
- `worksheet.rs`: `dimension` gives those bounds. Every formula over a range asks for them, and each time
  every cell of the sheet was visited: a sheet with one `SUM` a row took time by the square of its rows.

Regression: `sheet_data/test.rs` (`bounds_follow_every_change`, `bounds_are_not_saved`) and alephgrid-core
`tests::sheets::range_formulas_do_not_walk_the_sheet_each`.

## The build script runs only when it must (25 December 2026)

- `build.rs`: it watched `.git/HEAD` and `.git/refs` in this folder, which has none. Cargo takes a missing
  path as changed, so every command built the engine, and all that uses it, again. The script now asks git
  where `HEAD`, `refs` and `packed-refs` are, and watches those that exist. `INFO("release")` still
  follows the tag and the commit.

Check: run `cargo build -p alephgrid-server` twice; the second run compiles nothing.

2 January 2027: the script now watches `HEAD` only. `refs` and `packed-refs` belong to the whole repository,
not to one worktree, so a commit, a fetch or a tag in any worktree built the engine, the core and the server
again in every other one. `HEAD` changes when another branch or commit is checked out. After a new commit on
the same branch `INFO("release")` can name the commit before it until the next full build; a release is built
from a fresh checkout of its tag and is exact.

Check: build, make a commit on another branch of the same repository, build again; the second run compiles
nothing.

## Sheet ids are not used twice (25 December 2026)

- `sheet_ids.rs`, `model.rs`, `new_empty.rs`: the model remembers the highest id a sheet ever had, and a new
  sheet gets a higher one. A new sheet took the id of a deleted last sheet, and with it all that is kept beside
  the cells under that id. The number is not in the saved model: the host keeps it (`sheet_ids_used`,
  `keep_sheet_ids`), and `number_sheets_after` renumbers the sheets of a file that is taken in.

Regression: the tests in `sheet_ids.rs` and alephgrid-core `tests::pivots::a_new_sheet_never_has_the_id_of_a_deleted_one`.

## General shows at most ten digits (25 December 2026)

- `formatter/format.rs`: a number without a format shows at most 10 digits and 9 decimals. A sum with noise in
  its last bits showed 62666510.429999687 and shows 62666510.43. The value stays exact.
- The expected texts of the suite that had more digits are rounded to ten.

Regression: `formatter/test/test_general.rs` (`general_shows_at_most_ten_digits`).

## The time zone follows the host (26 December 2026)

- `clock.rs`: `UserModel::follow_timezone` takes the zone of `TODAY` and `NOW` without a step in the history.
  `set_timezone` is a change that a person can undo; a server that knows its own zone is not one.

Regression: alephgrid-core `clock::tests`.

## Typed dates follow a day-first format (27 December 2026)

- `formatter/format.rs`: `is_day_first_date_format` tells whether a number format has the day of the month
  before the month. `number_typed_day_first` reads a date in that order, for hosts that check what is typed.
  `parse_date` keeps the order of the locale, so formulas read dates as before.
- `model.rs`: `set_user_input` reads a date day first in a cell with such a format. A text that is a date only
  month first stays text there. `get_localized_cell_content` gives what such a cell shows if that is read back
  as the same number, and `yyyy-mm-dd` (with the time) if not.
  This holds for every date format, not only those with the day first. A format that begins with the year
  (`yyyy-dd-mm`) is not day first.
- `get_cell_content_to_carry` gives what a cell holds, for another cell: a number in full, a formula, or a text
  with a flag that says so. Cut and paste, the redo of a merge and moved rows and columns no longer type the
  shown text again. In the steps for undo a text has the mark `'`, so a redo keeps it text; the step for the
  style that follows takes the mark away. Nothing in Alephgrid calls `move_rows_action` or
  `move_columns_action` yet.
- `user_model/steps.rs`: the marks of cells use the shown text, as before.
- `formatter/lexer.rs`: a language alone in brackets (`[$-809]`) shows nothing. It was an error. Any number of
  them is passed over in a loop.

Not changed: `auto_fill_rows` and `auto_fill_columns` of the engine still detect a series of dates by the
order of the locale. Alephgrid does not use them.

Regression: `formatter/test/test_day_first.rs`; alephgrid-core `sheets::times::tests`, `tests::comments` (rules), `tests::carried`.

## The editor shows all of a time (30 December 2026)

- `formatter/time_text.rs` (new) and `model.rs`: `get_localized_cell_content` checks a format with a time and
  no day too. It gives what the cell shows if that is read back as the same number. If not, it gives the time
  with its seconds, and with its date as `yyyy-mm-dd` if the number has one. Before, `hh:mm` gave `14:30` for a
  moment in 2027, and entering it lost the date.
- A format that counts hours (`[h]:mm`) still gives what the cell shows, also when that hides seconds: the
  host keeps the number when the text comes back unchanged. With words in it (`[h]"h "mm`) it gives `26:24`.
- A date with a time of one digit (`d/m/yy h:m`) is given as `yyyy-mm-dd hh:mm`, because hosts read minutes
  only with two digits.
- A negative number whose shown text would not be read back is given as the number.

Not changed: formats that the lexer does not take for a date, such as `[mm]:ss` and `h AM/PM`, give the number.

Regression: alephgrid-core `tests::elapsedtimes`, `tests::carried`.

## Counted times below zero (#299; 30 December 2026)

- `formatter/format.rs`: a format that counts hours, minutes or seconds (`[h]`, `[m]`, `[s]`) splits the size of
  a number below zero into its units and puts the sign in front. Ten minutes below zero showed `-1:50` in
  `[h]:mm` and shows `-0:10`. A section of the format for numbers below zero still has its own sign.
- What shows as zero has no sign: ten seconds below zero are `0:00` in `[h]:mm`. A day beside counted hours is
  still an error below zero.
- `user_model/steps.rs`: the marks of cells use the text that 0.6.0 showed (`format_number_for_mark`). Marks are
  stored, and undo compares them: with the new text it would refuse the steps that 0.6.0 stored, and 0.6.0 those
  of this version.

Not changed: `h:mm` without brackets still shows a number below zero with the wrong hour: `-3:30` for minus 2:30.

Regression: `formatter/test/test_time.rs`; alephgrid-core `tests::elapsedtimes` (`issue_299_...`), `tests::carried`.

## Undo of a typed input takes its format away (#149; 30 December 2026)

- `user_model/undo_redo.rs`: undoing a `SetCellValue` over a cell that did not exist removes the cell. It only
  cleared the contents, so a format that came with the input (`15%`, a date, `[h]:mm` through a formula) stayed
  on the empty cell. Without the cell, the format of the row or column counts again.
- `user_model/common.rs`, `user_model/links.rs`: a typed input over a cell that a formula fills records an empty
  cell with the format of that cell, as deleting rows does. It recorded no cell, and undo would lose the format.
  The shape of the stored steps is the same.
- `user_model/steps.rs`: the steps that 0.6.0 stored say "no cell" there. `replay_step` notes the style of each cell
  that such an undo removes. When a formula fills the cell again, the style goes back on it, or the step before
  would be refused. The same while a formula waits, in manual calculation. An empty cell stays without a format.

Regression: alephgrid-core `tests::steps`, with steps as 0.6.0 stored them.

## A printed formula means what was typed (#457, #451, #459; 1 January 2027)

- `expressions/parser/stringify.rs`: one rule decides where brackets go (`binding`): the level of the grammar
  at which an operand is read, and the side it stands on. Upstream had a list for each operator and lost
  brackets that the formula needs: `(A1+B1)%`, `A1&(B1=C1)`, `A1+(B1&C1)`, `-(A1*B1)`, `1+(3+5)`, `@(A1:A3+1)`,
  `(Other!A1):B2`. A sheet is stored as this text, so the formula changed when it was read again, and two
  formulas with the same text shared one meaning.
- Beside `^` the brackets that are not needed stay (`2^(-1)`, `(SUM(A1:B1))^2`), because the marks of undo steps
  are a hash of this text. A text that was right before is the same now. One exception: `A1:B3 B2:C9^2` no longer
  gets brackets around the common cells. With them it was read as another tree.
- `expressions/parser/move_formula.rs`: the second printer is gone. A cut changes the references in the tree and
  `stringify` prints it. `move_formula` gives `None` when no reference changes. The second printer lost the
  brackets of `10-(A1-B1)` and `(A1+B1)^2`, wrote `{1,2}` as `{{1;2}}`, and `[y]` of a LAMBDA as `y`.
- `cut_paste.rs`, `model.rs`: a cut reads the parsed formulas and no text, and writes only the formulas in which
  a reference moves. Before, every formula of every sheet was printed, parsed and printed again, and written
  when the two printers did not agree, also on the sheets of the host.
- `cut_paste.rs`: that pass runs after the paste, and now leaves out the target area as well as the source.
  Upstream moved a reference twice when the target covers a part of the source: F1:H1 with `=F1*100` in H1, cut
  to G1, gave `=H1*100`. The formulas in the target are all pasted ones, and already moved.
- Two upstream tests that pinned the old text are updated: `correct_parenthesis` (`1+(3+5)`) and
  `test_move_formula_misc` (`P15*-N15*...`, as the other printer always wrote it).

Not changed: a name in brackets before a union or a colon, `(rate) (A1,B1)` and `(tax):A1`, loses its brackets
and then shows an error. In a locale with a decimal comma an array is printed with `/` between its rows and read
with `\`.

Regression: `test/user_model/test_formula_print.rs`; alephgrid-core `tests::formulaprint`.

## What undo needs to bring a sheet back as it was (#433, #435, #450; 1 January 2027)

- `user_model/undo_redo.rs`: undoing `DeleteSheet` brings back the comments, conditional formats and hyperlinks
  of the sheet too. They were in the stored step already.
- `user_model/steps.rs`: a sheet that comes back goes after the nearest of the sheets on its left that is still
  there. It was refused when the one beside it was gone.
- `user_model/steps.rs`: `StepDiffs::sheet_changes` tells which sheets a step added, removed and renamed, and
  `UserModel::step_formulas` which formulas and names undoing or redoing it would write. Alephgrid looks with
  both, before it replays a step, whether each formula would read the cells that it read before.
- `user_model/steps.rs`: `UserModel::set_hidden_by_id` hides or shows a sheet by its stable id.
- `user_model/common.rs`: `UserModel::new_sheet_called` adds a sheet that has its name from the start. With
  `new_sheet` and a rename, a formula that named a deleted `Sheet1` went over to the new sheet, which was called
  that for a moment. Undo then gave the new sheet that name back, and took formulas along that read a deleted
  sheet with its later name.
- `new_empty.rs`, `cut_paste.rs`: a name that belongs to a deleted sheet stays in the workbook for undo. Renaming
  another sheet, and cut and paste, leave it as it was.
- `waiting.rs` (new): what goes along when a sheet gets another name. A reference to a sheet that is not there keeps
  the name, and reads the next sheet that gets it. Then nothing tells it from the references that read this sheet
  before. So `Model::rename_sheet_with` tells what said the new name before (`NameGiven`: formulas with their cells,
  and defined names). It also takes what goes along (`Along`): every reference to the sheet, all but those of a
  `NameGiven`, or nothing. Cells that share a formula no longer do when only some of them go along.
  `rename_sheet_by_index` does what it did.
- `waiting.rs`, `model.rs`: the host puts a reference to a sheet of its own in the place of a formula that reads a
  Table, outside the undo history. A formula that waits becomes one when the sheet of a Table gets the name. Before the
  name goes back, its cell gets the formula again that it held, by its number (`set_cell_with_shared_formula`).
- `user_model/steps.rs`: `UserModel::take_names_given` gives what the new names of a change told. `replay_step` takes an
  `Along` for each new name of the step, and returns what each told this time. Alephgrid keeps that with the step, so
  undoing a new name leaves a formula alone that waits for a deleted sheet.
- `waiting.rs`, `user_model/steps.rs`: `UserModel::names_say` gives sheets other names in the defined names of a deleted
  sheet that is about to come back.
- `expressions/parser/mod.rs`: `parse_with_both_ends` keeps both ends of a span that are the same sheet, as each of them
  can have said the name before. Only renaming uses it. `spans.rs`: `visit` takes the kind of node to look for, and
  `rename_ends` went into `waiting.rs`. A span inside a defined name (a `LAMBDA`) follows a new sheet name too.
- `new_empty.rs`: what a copy of a sheet is called is a function (`copy_name`), which the host uses as well. The names are
  the same. `StepDiffs::sheet_changes` says which sheet a copy was made from.
- `user_model/steps.rs`: undoing or redoing `MoveSheet` passes over sheets that the host added for itself since. It was
  refused.
- `user_model/steps.rs`: `StepDiffs::puts_back` and `renames` tell which formulas undo puts back into cells, and how many
  new names a step gave. `StepFormula::follows` tells whether a text is kept with the formulas of its sheet, where it
  gets the new names of sheets.

Not changed: the shape of the stored steps.

Regression: `test/user_model/test_waiting_names.rs`; alephgrid-core `tests::sheetcomesback`, `tests::hiddenundo`,
`tests::keptformulas`, `tests::renamedback`, `tests::undo070`.

## References follow rows and columns (#453, #454; 1 January 2027)

- `expressions/parser/stringify.rs`: a range that loses rows or columns at its edge gets shorter: `B2:B4` is
  `B2:B3` without row 2. It became `#REF!:B3`. It is `#REF!` when nothing of it is left. Formulas, rules by
  formula and names use this one rule.
- `actions.rs`, `user_model/common.rs`: defined names follow rows and columns put in or deleted. They stayed, and
  then named other cells. The step records them as a cut does (`UpdateDefinedName`), after the rows or columns.
  A `LAMBDA` follows when all its references have `$`; one without is counted from the cell that calls it.
- `actions.rs` (`clear_spill_of`): a formula that fills several cells and gets another text empties them first. When
  it filled fewer afterwards, the last ones kept their old values.
- `expressions/parser/stringify.rs` (`RowBesideTables`), `actions.rs` (`rows_displaced`): an address that lies
  wholly in `guarded_columns` keeps its rows when ordinary rows beside a Table are put in or deleted.
- `new_empty.rs` (`reset_names`), `model.rs`: when only the cells of a name change, only the formulas that use the
  name are read again, and the caller evaluates. Every formula was read again for each name.
- `model.rs` (`restore_defined_name`), `user_model/undo_redo.rs`: a deleted name that was `#REF!` comes back.

`test_actions.rs` pinned `#REF!:K4`, with a note that it should be `E4:K4`. It is `D4:K4`: `E4:K4` leaves a cell out.

Regression: `test/test_actions.rs`, `test/user_model/test_defined_names.rs`; alephgrid-core `tests::refsfollow`,
`tests::holdersfollow`.

## What goes with deleted lines comes back with them (#455; 2 January 2027)

- `expressions/parser/stringify.rs` (`cuts`), `actions.rs` (`CutFormula`, `delete_rows_telling`,
  `delete_columns_telling`): the pass that rewrites formulas after a deletion tells which ones lost a cell or the
  edge of a range, and what they were.
- `user_model/common.rs`: the list of the deletion gets each of them as a `SetCellValue` in front of the
  `DeleteRows` or `DeleteColumns`, with the whole formula on both sides. Undo puts the lines back and then the formula.
- `user_model/steps.rs`: `cells`, `footprint` and the others do not count these, nor names that followed. `kept`,
  `cells_kept` and `names_kept` give them. `StepFootprint` has `kept` and `followed`.
- `user_model/steps.rs` (`replay_lines`): when lines go, by redo of a deletion or undo of an insertion, the list is
  made anew, as others may have written formulas since. The result has the step as it is to be stored. When they
  come, all names follow, also those that the step does not know. With `follow` false, names and addresses in
  `guarded_columns` go by the old rules, to undo what an earlier version did.

- `user_model/steps.rs` (`not_for_earlier_versions`): diffs that no version can undo or redo, and that say nothing. The
  host stores them behind a step that an earlier version would undo in a wrong way.

Not changed: the shape of the stored steps. An earlier version undoes them one by one. For plain formulas and for names
that gives the same. Formulas over Tables are not in the step, so there the host uses the diffs above.

Regression: `test/user_model/test_taken_references.rs`; alephgrid-core `tests::refsfollow`.

## The engine's own suite (25 December 2026)

Last rerun on 2 January 2027, with every patch above: 2807 pass, none fails, 8 ignored (as upstream).
Three more tests that pinned old results are updated: `test_convert.rs` (68 F is 20 C, not 19.65),
`fn_regex.rs` (the third argument of REGEXTEST) and `test_defined_names.rs` (it cut a cell to another
sheet without meaning to; that case has its own test now).

Cargo takes this directory for a part of the workspace, so run the suite from a copy: a new folder
with `Cargo.toml` and `Cargo.lock` copied and `src`, `build.rs`, `examples` and `README.md` linked,
then `cargo test --manifest-path <folder>/Cargo.toml --lib` in the repository root.
