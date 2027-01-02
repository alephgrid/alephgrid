# A workbook release 0.7.0 stored, with data tables over formulas that read a Table (#443)

`datatables.sql` lays the whole stored state of a workbook that the released 0.7.0 program wrote over a new
workbook with the same Table, as in `../hidden070`. Only `format` and `workbook_id` stay those of the new
workbook. `whatiftables.rs` runs it.

`big` has the records `k` 1 to 1,000, each with the `amount` 1. On `Calc`, `A1` is 0 and `B1` is 5. The data
tables try 100 and 900 in `A1`, the third 1 and 2 in `B1`.

| Data table | Its formula | In the file | Right |
|---|---|---|---|
| I1:J3 | `=D1`; D1 `=$A$1*2+SUM(big[amount])` | 1200, 2800 | the same |
| N1:O3 | `=M1`; M1 `=L1*2`; L1 `=SUMIFS(big[amount],big[k],">"&$A$1)` | 2000, 2000 | 1800, 200 |
| C7:D9 | `=A1+B1` | 1, 2 | the same |
| I7:J9 | `=D8*2`, a result of the one before | 2, 2 | 202, 1802 |

0.7.0 says of none of them that it may be out of date.
