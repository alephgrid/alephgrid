# Workbooks with steps to undo that releases 0.7.0 and 0.6.0 stored

Each file lays the whole stored state of a workbook that a released program wrote over a new workbook with the
same Table, byte for byte. Only `format` and `workbook_id` stay those of the new workbook. The names that start
with `v060_` are from 0.6.0, the others from 0.7.0 (build 53cf581). `src/tests/undo070.rs` runs them.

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

In these, `Front` and `Third` read the same sheet `Plan` cell by cell. `Front` is deleted first:

| File | `Front!D1` | `Third!A1` | Then |
|---|---|---|---|
| shared_row_in | `=SUM(goods[x])*Plan!A2` | `=SUM(goods[x])+Plan!A2` | a row put in above row 1 of `Plan` |
| next_row_in | `=SUM(goods[x])*Plan!A3` | the same | the same |
| shared_rename | `=SUM(goods[x])*Plan!A2` | the same | `Plan` renamed to "Old" |

After the row was put in, the first two files say the same. 0.7.0 brings the first one back right and the second
one wrong.

| File | What |
|---|---|
| own_below | `Front!B1 =SUM(goods[x])*B9` (540); row 1 of `Front` deleted |
| own_above | `Front!B5 =SUM(goods[x])*B1` (120); row 5 of `Front` deleted |
| name | the name `factor` of `Front` is `=Plan!$A$2` (2), `Front!A1 =factor*10`; `Front` deleted, `Plan` renamed to "Old" |
| replaced | `Report!A1` 7, `Other!A1` 500, `Front!A1 =Report!A1*2` (14), `Front!A2 =Other!A1*3`; `Report` deleted, `Other` renamed to "Report" |
