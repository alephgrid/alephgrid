-- What release 0.6.0 stored (case E3): Calc hidden with a data table over A1 in F1:G4, G1 =Report!$B$1*$A$1; Report!A2 =Calc!G3; then Report!B1 7 -> 9.
-- Written from a file of that release; laid over a new workbook that holds the same Table.
DELETE FROM _rf_meta WHERE key NOT IN ('format', 'workbook_id');
INSERT INTO _rf_meta VALUES ('revision', '13');
INSERT INTO _rf_meta VALUES ('label_places', '{"tables":{},"moved":{},"came":{},"all":1,"lost":[],"columns":[],"restores":[]}');
INSERT INTO _rf_meta VALUES ('sheet_layouts', '[1,2,3]');
INSERT INTO _rf_meta VALUES ('ids_of_sheets', '3');
INSERT INTO _rf_meta VALUES ('sheet_data_tables:2', '{"tables":[{"area":{"row":0,"column":5,"rows":4,"columns":2},"column_input":{"row":0,"column":0},"stale":false,"mark":"55439a5ae2500757"}]}');
DELETE FROM _rf_columns;
DELETE FROM _rf_sheet_tables;
INSERT INTO _rf_sheet_tables (table_name, sheet_id, col, column_order, view, view_rev, source) VALUES ('sales', '1', '0', '[]', '{"table":"sales","sort":[],"filters":[],"hidden":[]}', '0', '{"kind":"query","label":"","read_only":false,"write_back":false,"refreshed_at":1798690881174}');
DELETE FROM _rf_table_cells;
DELETE FROM _rf_links;
UPDATE _rf_tables SET gen = 0, data_rev = 1 WHERE table_name = 'sales';
DELETE FROM _rf_history WHERE revision > 1;
INSERT INTO _rf_history (revision, mutation_id, op, actor, at_ms, summary, result) VALUES ('2', NULL, 'sheet_create', 'local', '1798690881274', 'Added sheet "Calc"', '');
INSERT INTO _rf_history (revision, mutation_id, op, actor, at_ms, summary, result) VALUES ('3', NULL, 'sheet_create', 'local', '1798690881312', 'Added sheet "Report"', '');
INSERT INTO _rf_history (revision, mutation_id, op, actor, at_ms, summary, result) VALUES ('4', NULL, 'sheet_set', 'local', '1798690881352', 'Changed cell B1', '');
INSERT INTO _rf_history (revision, mutation_id, op, actor, at_ms, summary, result) VALUES ('5', NULL, 'sheet_set', 'local', '1798690881376', 'Changed cell A1', '');
INSERT INTO _rf_history (revision, mutation_id, op, actor, at_ms, summary, result) VALUES ('6', NULL, 'sheet_set', 'local', '1798690881401', 'Changed cell F2', '');
INSERT INTO _rf_history (revision, mutation_id, op, actor, at_ms, summary, result) VALUES ('7', NULL, 'sheet_set', 'local', '1798690881427', 'Changed cell F3', '');
INSERT INTO _rf_history (revision, mutation_id, op, actor, at_ms, summary, result) VALUES ('8', NULL, 'sheet_set', 'local', '1798690881452', 'Changed cell F4', '');
INSERT INTO _rf_history (revision, mutation_id, op, actor, at_ms, summary, result) VALUES ('9', NULL, 'sheet_set', 'local', '1798690881481', 'Changed cell G1', '');
INSERT INTO _rf_history (revision, mutation_id, op, actor, at_ms, summary, result) VALUES ('10', NULL, 'sheet_data_table_set', 'local', '1798690881516', 'Made a data table of F1:G4', '');
INSERT INTO _rf_history (revision, mutation_id, op, actor, at_ms, summary, result) VALUES ('11', NULL, 'sheet_set', 'local', '1798690881548', 'Changed cell A2', '');
INSERT INTO _rf_history (revision, mutation_id, op, actor, at_ms, summary, result) VALUES ('12', NULL, 'sheet_hide', 'local', '1798690883636', 'Hid a sheet', '');
INSERT INTO _rf_history (revision, mutation_id, op, actor, at_ms, summary, result) VALUES ('13', NULL, 'sheet_set', 'local', '1798690883692', 'Changed cell B1', '');
DELETE FROM _rf_sheets;
INSERT INTO _rf_sheets VALUES (from_hex('000003081A4131413141310A000A0002450673616C657343616C635265706F72740A0603FFFF04000400041E00000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000060000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000009010F04027176767612522222225200000000000000F03F000000000000F03F0000000000001C4000000000000000400000000000002C40000000000000084000000000000035400000000000002240040A000400000400000E0000000000000022400000000000002C400604020604600A06100D5265706F727421523143322A5231433143616C6321525B315D435B365D040639031A0A000A00040A00040A00070A000A00000100000000040C0205496E746572040200020801000000000000000104000400040004000101010101010104000400040004000400000000000000000001066E6F726D616C040004000008776F726B626F6F6B0C417369612F4B6F6C6B61746102656E0F49726F6E43616C63205368656574730731302E303030300D49726F6E43616C6320557365720D49726F6E43616C63205573657214323032362D31322D33315430343A32313A32315A14323032362D31322D33315430343A32313A32315A00064F6666696365072330303030303007234646464646460723343435343641072345374536453607233434373243340723454437443331072341354135413507234646433030300723354239424435072337304144343707233035363343310723393534463732'));
