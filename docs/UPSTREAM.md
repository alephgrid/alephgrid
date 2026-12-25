# IronCalc upstream work

Alephgrid computes sheets with IronCalc and keeps connectors, UI and the DuckDB table engine in
Alephgrid. This file triages what IronCalc lacks or gets wrong, tracks the local patch set, and
holds the focused proposals and tests to take upstream. Nothing here has been submitted yet:
submitting is an outward action that needs the maintainers' go-ahead.

**Compared against:** `ironcalc` 0.9.1, the latest release on crates.io when checked
(31 October 2026, `cargo search ironcalc`), which is also the pinned version. IronCalc's
unreleased main branch was not reviewed; do that before submitting.

## Missing functions

IronCalc 0.9.1 knows 497 names. Four of them, the FORECAST.ETS functions, are stubs that answer
`#N/IMPL!`. An earlier version of this page said that no Excel function was missing. That was wrong:
the catalog did not list them either.

The vendored engine now adds 77 names in `functions/extra/` and calculates the four stubs:

- **Functions of Excel** (AGGREGATE, GROUPBY, PIVOTBY, BAHTTEXT, FILTERXML and others): candidates for
  upstream, not submitted.
- **Functions of other spreadsheet programs** (SPLIT, JOIN, FLATTEN, QUERY, TO_DATE and others).
  IronCalc aims at Excel, so ask first.
- **26 names that always refuse**, because they need the network or another program. This is a
  decision of Alephgrid and is not proposed.

25 of the 612 names in the catalog are still not registered. They are functions of other programs.
The [scoreboard](FORMULA_SCOREBOARD.md) lists what the engine knows.

## Defects (proposals)

Each has a reproducer that the test suite keeps running: catalog known-gap cases fail when
the result changes (so an upgrade that fixes them is noticed). Proposals 2, 3 and 5 are fixed in
the vendored engine, and still worth sending.

| # | Reproducer | IronCalc 0.9.1 | Expected (source) | Proposal |
|---|---|---|---|---|
| 1 | dates before 1900-03-01 (catalog cases `day-c01`, `day-c02`, `month-c01`, `year-c01`) | IronCalc's own day numbering | Excel's 1900 date system, as recorded in [gaps](FORMULA_GAPS.md) | number serials below 61 as Excel does (proposal already noted in F.02) |
| 2 | `=TAKE(A1:C1,,2)` | `#CALC!` | `1,10` (Microsoft TAKE: omitted rows means all) | fixed here (catalog `take-03`); treat an empty `rows` argument as "all rows" in `fn_take` |
| 3 | `=TEXTBEFORE("abc","-",,,,"none")`, `=TEXTAFTER(…)` | `#VALUE!` | `none` (Microsoft: omitted arguments take their defaults) | fixed here (catalog `textbefore-03`, `textafter-03`); read `EmptyArg` as the default for instance_num, match_mode, match_end |
| 4 | `=AND(FALSE,1/0)`, `=OR(TRUE,1/0)` | stops at the deciding value | the error (Excel evaluates every argument; not yet verified against Excel output) | [gaps](FORMULA_GAPS.md#and-and-or-with-an-error-after-the-deciding-value); verify with Excel first |
| 5 | `=TEXTJOIN(",",TRUE,SORT(A1:A3))` | `#N/IMPL!` | `1,2,3` (TEXTJOIN accepts arrays) | fixed here (`tests::compat::text_is_joined_from_arrays`); accept `CalcResult::Array` arguments in `fn_textjoin` (and `CONCAT`) |
| 6 | `VLOOKUP(…,TRUE)` / `MATCH(…,1)` over duplicate keys | whichever duplicate the binary search reaches | Excel documents "the largest value ≤", not which duplicate | [gaps](FORMULA_GAPS.md#sorted-lookups-over-duplicate-keys); propose returning the last of the run, after checking Excel |

Each proposal is one small change with the reproducer as an IronCalc test, in the style of
`base/src/test/test_fn_*.rs`:

```rust
#[test]
fn take_with_omitted_rows_keeps_all_rows() {
    let mut model = new_empty_model();
    model._set("A1", "1");
    model._set("B1", "10");
    model._set("A2", "=TAKE(A1:B1,,1)");
    model.evaluate();
    assert_eq!(model._get_text("A2"), "1");
}
```

## Local patch set

The vendored copy (`vendor/ironcalc_base`, patch set 1, described in its
`ALEPHGRID_PATCHES.md`) changes, each with a desired-result regression in `tests::catalog` or
the F.09 tests:

| Change | Upstream status | Remove when |
|---|---|---|
| `"<=x"` / `">=x"` text criteria direction | not submitted | upstream release passes `tests::catalog` criteria cases |
| COUNTIFS / IFS dimension checks | not submitted | upstream refuses unequal ranges (`*_should_reject_unequal_ranges`) |
| TEXTJOIN `ignore_empty` with empty strings | not submitted | `textjoin_should_skip_empty_strings_when_requested` passes unpatched |
| VLOOKUP index errors (#VALUE! vs #REF!) | not submitted | `vlookup_zero_column_should_return_value_error` passes unpatched |
| XLOOKUP over arrays | issue ironcalc/IronCalc#1338 referenced, no PR | `xlookup_inline_arrays_should_find_a_present_key` passes unpatched |
| LEFT/RIGHT/MID numeric-text counts | not submitted | coercion cases pass unpatched |
| Parser rejects trailing input; token positions | not submitted | F.03 error-location tests pass unpatched |
| Array result in scalar context (debug panic) | not submitted | names tests pass in debug builds unpatched |
| `ensure_unrecorded_sheet`, `set_unrecorded_input` (F.09/F.10 link, slot and spill sheets) | addition, not submitted | upstream offers writes outside the undo history, or Alephgrid moves links out of the model |
| `set_pivots` and `GETPIVOTDATA`, `set_unrecorded_style` | addition, not submitted | upstream has pivots, or a hook for the host's |
| Added functions, unions, FORECAST.ETS | not submitted | upstream has them and `tests::scoreboard` passes unpatched |
| Corrected results (list below) | not submitted | `tests::scoreboard` passes unpatched |

### Corrected results

Found by the [scoreboard](FORMULA_SCOREBOARD.md) on 23 December 2026. IronCalc 0.9.1 passed 2,101 of
2,205 cases before.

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

**Upgrade procedure.** For a new IronCalc release: build against it without the patch; run
`tests::catalog` (desired-result regressions), `tests::scoreboard`, the IronCalc suite, and the whole workspace;
drop each patch whose regression passes unpatched, re-apply the rest with their notes; review
the known gaps above (a gap that starts passing fails its test and must be relabelled); update
`engine` and `engine_patch` in the catalog. Review the patch set before the F.15 release gate.
