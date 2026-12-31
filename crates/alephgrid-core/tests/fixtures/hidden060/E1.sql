-- What release 0.6.0 stored (case E1): The sheet of sales hidden, then Report!A1 =SUM(sales!C2:C1001), then the first amount 10 -> 510.
-- Written from a file of that release; laid over a new workbook that holds the same Table.
UPDATE main.sales SET amount = 510 WHERE _rf_id = 0;
DELETE FROM _rf_meta WHERE key NOT IN ('format', 'workbook_id');
INSERT INTO _rf_meta VALUES ('revision', '5');
INSERT INTO _rf_meta VALUES ('label_places', '{"tables":{},"moved":{},"came":{},"all":1,"lost":[],"columns":[],"restores":[]}');
INSERT INTO _rf_meta VALUES ('sheet_layouts', '[1,2]');
INSERT INTO _rf_meta VALUES ('ids_of_sheets', '2');
DELETE FROM _rf_columns;
DELETE FROM _rf_sheet_tables;
INSERT INTO _rf_sheet_tables (table_name, sheet_id, col, column_order, view, view_rev, source) VALUES ('sales', '1', '0', '[]', '{"table":"sales","sort":[],"filters":[],"hidden":[]}', '0', '{"kind":"query","label":"","read_only":false,"write_back":false,"refreshed_at":1798689433657}');
DELETE FROM _rf_table_cells;
DELETE FROM _rf_links;
UPDATE _rf_tables SET gen = 0, data_rev = 5 WHERE table_name = 'sales';
DELETE FROM _rf_history WHERE revision > 1;
INSERT INTO _rf_history (revision, mutation_id, op, actor, at_ms, summary, result) VALUES ('2', NULL, 'sheet_create', 'local', '1798689433850', 'Added sheet "Report"', '');
INSERT INTO _rf_history (revision, mutation_id, op, actor, at_ms, summary, result) VALUES ('3', NULL, 'sheet_hide', 'local', '1798689433995', 'Hid a sheet', '');
INSERT INTO _rf_history (revision, mutation_id, op, actor, at_ms, summary, result) VALUES ('4', NULL, 'sheet_set', 'local', '1798689434090', 'Changed cell A1', '');
INSERT INTO _rf_history (revision, mutation_id, op, actor, at_ms, summary, result) VALUES ('5', NULL, 'edit', 'local', '1798689439455', 'Changed 1 table cell', '');
DELETE FROM _rf_sheets;
INSERT INTO _rf_sheets VALUES (from_hex('00000202024131413100000000050673616C65735265706F7274000101FF04000402000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000104010504000400020600060106000100011F53554D2873616C657321525B315D435B325D3A525B313030305D435B325D290401020108000000000400000400000300000000000100000000040C0205496E746572040200020801000000000000000104000400040004000101010101010104000400040004000400000000000000000001066E6F726D616C040004000008776F726B626F6F6B0C417369612F4B6F6C6B61746102656E0F49726F6E43616C63205368656574730731302E303030300D49726F6E43616C6320557365720D49726F6E43616C63205573657214323032362D31322D33315430333A35373A31335A14323032362D31322D33315430333A35373A31335A00064F6666696365072330303030303007234646464646460723343435343641072345374536453607233434373243340723454437443331072341354135413507234646433030300723354239424435072337304144343707233035363343310723393534463732'));
