# Workbooks release 0.7.0 stored, with formulas over Tables and hidden sheets (#393)

Each file lays the whole stored state of a workbook that the released 0.7.0 program (build 53cf581) wrote
over a new workbook with the same Table: rows changed since, settings, formulas, anchors, undo steps with
the rows they keep, history and the sheets, byte for byte. Only `format` and `workbook_id` stay those of
the new workbook. `hidden070.rs` runs them.

0.7.0 refuses to hide a sheet that a formula over a Table needs, and to show one that an earlier version
may have damaged. Such a sheet stays hidden, and its numbers stand still.

`sales` has `id`, `region` and `amount` (10, 20, 30 …), 1,000 records in H1, H2 and U_E1 and 50 elsewhere.

| File | How it was made |
|---|---|
| H1 | New in 0.7.0. Calc!A1 `=SUM(sales[amount])`, B1 2, C1 `=SUM(sales[amount])*B1`; Report!A1 `=Calc!A1`, A2 `=Calc!C1`. Two changes of the Table, the second undone, one more change, Calculate now. |
| H2 | As H1, with a plain sheet Notes (A1 7, B1 `=A1*3`) that was hidden. |
| U_B2, U_B, U_C, U_E2 | The workbooks of `../hidden060` with the same letters, opened in 0.7.0 with `Calc` still hidden: one change of the Table, `=1+1` in Report!D10, a row inserted above row 1 of Report, Calculate now; closed and opened once more. |
| U_A, U_E3 | The same for A and E3, but the sheet was shown: a change of the Table, then a formula typed on it that reads one of its cells (U_A: C1 `=SUM(sales[amount])*B1`; U_E3: B8 `=SUM(sales[amount])*A1`), Calculate now. |
| U_E1 | As U_A; the shown sheet is that of the Table, and the formula is F1 `=SUM(sales[amount])*E1`. |
| U_F_small | Made and hidden in 0.6.0: Table `big` (1,000 records), 300 formulas `=SUMIFS(big[amount],big[key],ROW())` in Calc, Report!A1 `=SUM(Calc!A1:A300)`, a change of the Table. In 0.7.0: shown, a change of the Table, Calculate now. |
