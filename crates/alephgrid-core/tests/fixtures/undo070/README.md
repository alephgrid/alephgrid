# Workbooks with steps to undo that releases 0.7.0 and 0.6.0 stored

Each file lays the whole stored state of a workbook that a released program wrote over a new workbook with the
same Table, byte for byte. Only `format` and `workbook_id` stay those of the new workbook. The table of comments is
made first where the file had one, as a new workbook has none. The names that start with `v060_` are from 0.6.0, the
others from 0.7.0 (build 53cf581). `src/tests/undo070.rs` runs them.

The Table `goods` has `id` 1, 2, 3 and `x` 10, 20, 30.

In most of them `Plan!A1:A4` holds 1 to 4, and `Front` holds `C8` 8 and `C9` 9 and these formulas:

| Cell | Formula | Shows |
|---|---|---|
| A1 | `=SUM(goods[x],Plan!A2:A3)` | 65 |
| B1 | `=Plan!A2*1` | 2 |
| C1 | `=SUM(goods[x],C8:C9)` | 77 |
| D1 | `=SUM(goods[x])*Plan!A2` | 120 |

Then two steps follow, and the program is closed:

| File | First | Then |
|---|---|---|
| typed_row_in | text typed over A1:D1 | a row put in above row 1 of `Plan` |
| typed_row_out | the same | row 1 of `Plan` deleted |
| typed_rename | the same | `Plan` renamed to "Old" |
| row_row_in | row 1 of `Front` deleted | a row put in above row 1 of `Plan` |
| sheet_row_in | `Front` deleted | the same |
| sheet_rename | `Front` deleted | `Plan` renamed to "Old" |
| sheet_edge | `Front` deleted | row 2 of `Plan` deleted, which is the first of a range |
| sheet_taken | `Front` deleted | `Plan` renamed to "Front" |
| turned | as typed_row_in, but each of the two steps undone and redone once | |
| rename_undone | as typed_rename, and the rename undone | |

In these, `Front` and `Third` read the same sheet `Plan` cell by cell. `Front` is deleted first:

| File | `Front!D1` | `Third!A1` | Then |
|---|---|---|---|
| shared_row_in | `=SUM(goods[x])*Plan!A2` | `=SUM(goods[x])+Plan!A2` | a row put in above row 1 of `Plan` |
| next_row_in | `=SUM(goods[x])*Plan!A3` | the same | the same |
| shared_rename | `=SUM(goods[x])*Plan!A2` | the same | `Plan` renamed to "Old" |

After the row was put in, the first two files say the same. 0.7.0 brings the first one back right and the second
one wrong.

In these, `Front!A1` reads a sheet with 7 in `A1` and shows 14, and `Other!A1` is 500. The sheet with the 7 is deleted
first:

| File | `Front!A1` | Then |
|---|---|---|
| typed_gone | `=Report!A1*2` | text typed over the formula, and `Other` renamed to "Report" |
| sheet_again | `=Report!A1*2` | a new sheet "Report" added |
| first_name | `=Sheet1!A1*2` | a new sheet "Report" added |

These releases add a sheet as `Sheet1` or the next number that is free, and rename it in the same step. When 0.7.0 undoes
these three itself, `Front!A1` is `=Other!A1*2` (1000), `=Sheet1!A1*2` (`#REF!`) and right.

| File | What |
|---|---|
| own_below | `Front!B1 =SUM(goods[x])*B9` (540); row 1 of `Front` deleted |
| own_above | `Front!B5 =SUM(goods[x])*B1` (120); row 5 of `Front` deleted |
| name | the name `factor` of `Front` is `=Plan!$A$2` (2), `Front!A1 =factor*10`; `Front` deleted, `Plan` renamed to "Old" |
| pasted | `Front!A1 =SUM(goods[x])*Plan!A1` (60), `Front!B1 =Plan!A3*1` (3), `Front!C1 =SUM(goods[x],Plan!A3:A4)` (67); `Plan!A1` cut and pasted over `Plan!A3` |
| pasted_over | `Front!A1 =SUM(goods[x])*Plan!A1` (60), `Front!A2 =SUM(goods[x])*Plan!A3` (180); the same paste, then text typed over `Front!A1`. 0.7.0 brings `Front!A2` back as `=SUM(goods[x])*Plan!A1` (60) |
| edge_column | `Plan!A1:C5` holds 1 to 5, 10 to 50 and 100 to 500, `Front!A1 =SUM(goods[x],Plan!B2:B3)` (110); column B of `Plan` deleted |
| edge_rows | the same; rows 2 and 3 deleted |
| edge_first | the same; row 2 deleted |
| edge_last | the same; row 3 deleted |
| edge_gone | as edge_column, and then `Front` deleted |
| edge_back_sheet | as edge_gone, and then the deletion of column B undone |
| edge_back_row | as edge_first, then row 1 of `Front` deleted, and then the deletion of row 2 undone |
| edge_back_whole | the same numbers, `A1 =SUM(goods[x],Plan!B3:B4)` (130), `A2 =SUM(goods[x],Plan!B1:B3)` (120) and `A3 =SUM(goods[x],Plan!C2:C3)` (560); row 2 deleted, text typed over `A3`, `Front` deleted, and the deletion of row 2 undone |
| edge_beside | the same numbers, `A1 =SUM(goods[x],Plan!B2:B3)` (110), `A2 =SUM(goods[x],Plan!B3:B5)` (180), `A3 =SUM(goods[x],Plan!C1:C2)` (360) and `A4 =SUM(goods[x],Plan!A1:A3)` (66); row 2 deleted |
| edge_columns | the same numbers, `A1 =SUM(goods[x],Plan!B:C)` (1710) and `A2 =SUM(goods[x],Plan!A:C)` (1725); column B deleted |
| edge_lines | the same numbers, `A1 =SUM(goods[x],Plan!2:3)` (615) and `A2 =SUM(goods[x],Plan!1:3)` (726); row 2 deleted |
| edge_fixed | the same numbers, `A1 =SUM(goods[x],Plan!$B$2:$B$3)` (110) and `A2 =SUM(goods[x],Plan!$B$1:$B$3)` (120); row 2 deleted |
| edge_plus | as edge_fixed without the `$`, and the sheet is called `a+b` |
| edge_quote | the same, and the sheet is called `it's` |
| edge_turned | the same on `Plan`, and the deletion undone and redone |
| replaced | `Report!A1` 7, `Other!A1` 500, `Front!A1 =Report!A1*2` (14), `Front!A2 =Other!A1*3`; `Report` deleted, `Other` renamed to "Report" |

In the first four `edge_` files the formula kept its address and shows an error. Undo in these releases puts it on other cells:
`C2:C3` (560), `B4:B5` (150), `B3:B4` (130) and `B2:B4` (150).
