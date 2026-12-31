# Workbooks release 0.6.0 stored after a sheet was hidden (#393)

Each file lays the state of a workbook that the released 0.6.0 program wrote over a new workbook with
the same Table: its settings, formulas over Tables, anchors, history and the sheets themselves, byte for
byte. The first line of a file says what was typed. 0.6.0 stored no result for a formula over a Table on
a hidden sheet, dropped the anchors of the cells it read, and wrote `#REF!` for a cell of its own sheet.

Undo steps are in `C.sql` and `D.sql` only: elsewhere one step is the edit of a Table, whose kept rows
are not here. The SQL is run on the workbook's file by `hiddensheets.rs`, `hiddenguard.rs` and `waitingreads.rs`, and
`B2.sql` by `sheettables.rs` of the server.
