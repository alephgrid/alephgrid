//! 2.05: import preview, type overrides, actionable errors and progress.

use super::*;
use serde_json::json;

fn write(dir: &tempfile::TempDir, name: &str, text: &str) -> std::path::PathBuf {
    let p = dir.path().join(name);
    std::fs::write(&p, text).unwrap();
    p
}

fn types(pairs: &[(&str, &str)]) -> Vec<ColumnType> {
    pairs.iter().map(|(n, t)| ColumnType { name: n.to_string(), sql_type: t.to_string() }).collect()
}

#[test]
fn csv_preview_shows_detected_types_and_first_rows() {
    let dir = tempfile::tempdir().unwrap();
    let mut csv = String::from("id,zip,city,joined\n");
    for i in 0..50 {
        csv.push_str(&format!("{i},0{:04},City {i},2024-01-{:02}\n", 1000 + i, 1 + i % 28));
    }
    let path = write(&dir, "people.csv", &csv);
    let wb = Workbook::open_in_memory().unwrap();
    let p = wb.preview_file(&path, &[]).unwrap();
    assert_eq!((p.format.as_str(), p.suggested_name.as_str()), ("CSV", "people"));
    let cols: Vec<(&str, &str)> = p.columns.iter().map(|c| (c.name.as_str(), c.sql_type.as_str())).collect();
    // DuckDB's sniffer keeps values with leading zeros as text.
    assert_eq!(cols, [("id", "BIGINT"), ("zip", "VARCHAR"), ("city", "VARCHAR"), ("joined", "DATE")]);
    assert_eq!(p.rows.len(), 20, "only the first rows");
    assert_eq!(p.rows[0], vec![json!(0), json!("01000"), json!("City 0"), json!("2024-01-01")]);
    assert!(wb.list_tables().unwrap().is_empty(), "a preview creates nothing");

    // Overrides show how the data would convert, next to what was detected.
    let p = wb.preview_file(&path, &types(&[("zip", "BIGINT"), ("id", "VARCHAR")])).unwrap();
    assert_eq!((p.rows[0][0].clone(), p.rows[0][1].clone()), (json!("0"), json!(1000)));
    assert_eq!((p.columns[1].sql_type.as_str(), p.columns[1].detected.as_str()), ("BIGINT", "VARCHAR"));
}

#[test]
fn overrides_apply_on_import_and_keep_text_exact() {
    let dir = tempfile::tempdir().unwrap();
    let path = write(&dir, "codes.csv", "code,amount\n007,1.50\n042,2.25\n");
    let mut wb = Workbook::open_in_memory().unwrap();
    let t = wb.import_file_with(&path, Some("codes"), &types(&[("code", "VARCHAR"), ("amount", "DECIMAL(10,2)")])).unwrap();
    assert_eq!(t.row_count, 2);
    let cols = wb.columns("codes").unwrap();
    assert_eq!((cols[0].sql_type.as_str(), cols[1].sql_type.as_str()), ("VARCHAR", "DECIMAL(10,2)"));
    let v = wb.open_view(spec("codes")).unwrap().view_id;
    assert_eq!(all_rows(&wb, v), vec![vec![json!("007"), json!("1.50")], vec![json!("042"), json!("2.25")]]);
}

#[test]
fn a_late_bad_value_explains_itself_and_the_suggested_fix_works() {
    let dir = tempfile::tempdir().unwrap();
    let mut csv = String::from("n,label\n");
    // Beyond the 100,000-row type-detection sample.
    for i in 0..120_000 {
        csv.push_str(&format!("{i},x{i}\n"));
    }
    csv.push_str("oops,last\n");
    let path = write(&dir, "late.csv", &csv);
    let mut wb = Workbook::open_in_memory().unwrap();
    let err = wb.import_file_with(&path, None, &[]).unwrap_err();
    let problem = err.downcast_ref::<ImportProblem>().expect("a structured problem");
    assert_eq!(problem.line, Some(120_002), "header is line 1");
    assert_eq!(problem.column.as_deref(), Some("n"));
    assert_eq!(problem.value.as_deref(), Some("oops"));
    assert!(problem.message.contains("Import \"n\" as text"), "{}", problem.message);
    assert!(wb.list_tables().unwrap().is_empty(), "nothing was created");

    let fix = types(&[(problem.column.as_deref().unwrap(), problem.suggested_type.as_deref().unwrap())]);
    let t = wb.import_file_with(&path, None, &fix).unwrap();
    assert_eq!(t.row_count, 120_001);
    assert_eq!(scalar(&wb, "SELECT n FROM late WHERE label = 'last'"), json!("oops"));
    assert_eq!(scalar(&wb, "SELECT n FROM late WHERE label = 'x119999'"), json!("119999"));
}

#[test]
fn invalid_overrides_are_rejected_before_reading() {
    let dir = tempfile::tempdir().unwrap();
    let path = write(&dir, "t.csv", "a\n1\n");
    let mut wb = Workbook::open_in_memory().unwrap();
    assert!(wb.import_file_with(&path, None, &types(&[("a", "VARCHAR); DROP TABLE x; --")])).is_err());
    assert!(wb.import_file_with(&path, None, &types(&[("missing", "VARCHAR")])).unwrap_err().to_string().contains("no column"));
    assert!(wb.preview_file(&path, &types(&[("a", "MAP(INT, INT)")])).is_err());
    assert!(wb.list_tables().unwrap().is_empty());
}

#[test]
fn parquet_and_json_overrides_cast_after_reading() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = Workbook::open_in_memory().unwrap();
    wb.create_table_from_query("src", "SELECT i AS n, (i * 1.5)::DOUBLE AS x FROM range(5) r(i)").unwrap();
    let parquet = dir.path().join("src.parquet");
    wb.export_table("src", &parquet, ExportFormat::Parquet).unwrap();
    let json_path = dir.path().join("src.jsonl");
    wb.export_table("src", &json_path, ExportFormat::Json).unwrap();
    for (path, name) in [(&parquet, "from_parquet"), (&json_path, "from_json")] {
        let p = wb.preview_file(path, &types(&[("n", "VARCHAR")])).unwrap();
        assert_eq!(p.rows[3][0], json!("3"), "{name}");
        wb.import_file_with(path, Some(name), &types(&[("n", "VARCHAR"), ("x", "DECIMAL(10,1)")])).unwrap();
        let cols = wb.columns(name).unwrap();
        assert_eq!((cols[0].sql_type.as_str(), cols[1].sql_type.as_str()), ("VARCHAR", "DECIMAL(10,1)"), "{name}");
        assert_eq!(scalar(&wb, &format!("SELECT sum(x)::VARCHAR FROM {name}")), json!("15.0"));
    }
}

#[test]
fn xlsx_preview_lists_sheets_without_importing() {
    let dir = tempfile::tempdir().unwrap();
    let mut src = Workbook::open_in_memory().unwrap();
    src.with_sheets(|s| {
        let a = s.create("One")?.index;
        s.set(a, &[sheet_input(0, 0, "=NOPE(1)")])?;
        s.create("Two").map(|_| ())
    })
    .unwrap();
    let path = dir.path().join("two.xlsx");
    src.sheets().export_xlsx(&path).unwrap();
    let wb = Workbook::open_in_memory().unwrap();
    match wb.preview_any(&path, &[]).unwrap() {
        UploadPreview::Sheets { sheets, warnings } => {
            assert_eq!(sheets.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["One", "Two"]);
            assert!(warnings[0].contains("NOPE"), "{warnings:?}");
        }
        _ => panic!("sheets preview expected"),
    }
    assert!(wb.sheets().list().is_empty(), "previewing adds no sheets");
}

#[test]
fn long_imports_report_progress() {
    let dir = tempfile::tempdir().unwrap();
    let mut csv = String::with_capacity(40_000_000);
    csv.push_str("a,b,c\n");
    for i in 0..2_000_000u64 {
        csv.push_str(&format!("{i},{},{}\n", i * 7 % 1000, i % 13));
    }
    let path = write(&dir, "big.csv", &csv);
    let mut wb = Workbook::open_in_memory().unwrap();
    let handle = wb.progress_handle();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop2 = stop.clone();
    let poller = std::thread::spawn(move || {
        let mut seen = Vec::new();
        while !stop2.load(std::sync::atomic::Ordering::SeqCst) {
            if let Some(pct) = handle.query_progress().percentage() {
                seen.push(pct);
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        seen
    });
    wb.import_file_with(&path, None, &[]).unwrap();
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    let seen = poller.join().unwrap();
    assert!(!seen.is_empty(), "progress was reported during the import");
    assert!(seen.iter().all(|p| (0.0..=100.0).contains(p)), "{seen:?}");
}

fn options(delimiter: Option<&str>, header: Option<bool>, encoding: Option<&str>) -> crate::ImportOptions {
    crate::ImportOptions { delimiter: delimiter.map(Into::into), header, encoding: encoding.map(Into::into), decimal: None, sheets: None }
}

#[test]
fn a_file_is_read_as_the_person_says() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = Workbook::open_in_memory().unwrap();
    // The scan would take the comma; the person says it is a semicolon.
    let path = write(&dir, "odd.csv", "a;b,c\n1;2,3\n");
    let p = wb.preview_file_as(&path, &[], &options(Some(";"), None, None)).unwrap();
    assert_eq!(p.columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["a", "b,c"]);
    // Text everywhere: whether the first row is names cannot be worked out.
    let path = write(&dir, "names.csv", "Ada,London\nGrace,New York\n");
    let with = wb.preview_file_as(&path, &[], &options(None, Some(true), None)).unwrap();
    assert_eq!((with.columns[0].name.as_str(), with.rows.len()), ("Ada", 1));
    let without = wb.preview_file_as(&path, &[], &options(None, Some(false), None)).unwrap();
    assert_eq!((without.columns.len(), without.rows.len()), (2, 2));
    let t = wb.import_file_as(&path, Some("people"), &[], &options(None, Some(false), None)).unwrap();
    assert_eq!(t.row_count, 2, "the import reads the file as the preview did");
    let latin = dir.path().join("latin.csv");
    std::fs::write(&latin, b"name,n\ncaf\xe9,1\n").unwrap();
    let p = wb.preview_file_as(&latin, &[], &options(None, Some(true), Some("latin-1"))).unwrap();
    assert_eq!(p.rows[0][0], json!("caf\u{e9}"));
    assert!(wb.preview_file_as(&latin, &[], &options(None, None, Some("ebcdic"))).is_err());
}

#[test]
fn chosen_sheets_of_an_xlsx_come_in_alone() {
    let dir = tempfile::tempdir().unwrap();
    let mut src = Workbook::open_in_memory().unwrap();
    src.with_sheets(|s| {
        for name in ["One", "Two", "Three"] {
            let i = s.create(name)?.index;
            s.set(i, &[sheet_input(0, 0, name)])?;
        }
        Ok(())
    })
    .unwrap();
    let path = dir.path().join("three.xlsx");
    src.sheets().export_xlsx(&path).unwrap();
    let pick = |names: &[&str]| crate::ImportOptions { sheets: Some(names.iter().map(|n| n.to_string()).collect()), ..Default::default() };
    let mut wb = Workbook::open_in_memory().unwrap();
    assert!(wb.import_any_as(&path, None, &[], &pick(&["Four"])).is_err());
    assert!(wb.sheets().list().is_empty(), "a refused import adds nothing");
    let crate::Imported::Sheets { sheets, warnings } = wb.import_any_as(&path, None, &[], &pick(&["One", "Three"])).unwrap() else { panic!("sheets expected") };
    assert_eq!(sheets.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["One", "Three"]);
    assert!(warnings.iter().any(|w| w.contains("Two")), "{warnings:?}");
}

#[test]
fn arrow_files_come_in_with_a_preview_and_go_out_again() {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("src", "SELECT i::BIGINT AS id, 'n' || i AS name, (i * 1.25)::DECIMAL(12,2) AS amount, DATE '2026-01-01' + i::INT AS day FROM range(1000) r(i)").unwrap();
    let path = t.dir.path().join("out.arrow");
    t.wb.export_query("SELECT * EXCLUDE (_rf_id, _rf_ord) FROM src", &[], &path, crate::ExportFormat::Arrow).unwrap();
    assert!(std::fs::read(&path).unwrap().starts_with(b"ARROW1"));
    let back = t.wb.import_file(&path, Some("back")).unwrap();
    assert_eq!(back.row_count, 1000);
    let q = |t: &mut TempWb, table: &str| t.wb.run_query(&format!("SELECT sum(id), sum(amount), min(name), max(day) FROM {table}"), &[], 1).unwrap().rows;
    assert_eq!(q(&mut t, "src"), q(&mut t, "back"));
}

#[test]
fn a_damaged_arrow_file_is_refused_in_words() {
    let dir = tempfile::tempdir().unwrap();
    let old = write(&dir, "old.feather", "FEA1 and then something else");
    assert!(crate::arrowio::parquet_copy(&old).is_err());
    let cut = write(&dir, "cut.arrow", "ARROW1\0\0 cut short");
    assert!(crate::arrowio::parquet_copy(&cut).is_err());
    assert!(!crate::arrowio::sidecar(&cut).exists(), "nothing half made is left");
}

#[test]
fn a_decimal_comma_with_grouped_thousands_is_a_number() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = Workbook::open_in_memory().unwrap();
    let path = write(&dir, "de.csv", "name;total;pieces;day;code;mixed\nA;1.234,56;1.234;24.12.2026;1.2.3;1.234,5\nB;-12.000,00;2;01.02.2026;4.5.6;n/a\nC;7,5;12.345.678;03.02.2026;7;2\nD;;;;;\n");
    let auto = crate::ImportOptions::default();
    let p = wb.preview_file_as(&path, &[], &auto).unwrap();
    assert_eq!(p.guessed_decimal.as_deref(), Some(","));
    let ty = |p: &crate::FilePreview, n: &str| p.columns.iter().find(|c| c.name == n).unwrap().sql_type.clone();
    assert_eq!((ty(&p, "total").as_str(), ty(&p, "pieces").as_str()), ("DOUBLE", "BIGINT"));
    assert_eq!((ty(&p, "code").as_str(), ty(&p, "mixed").as_str()), ("VARCHAR", "VARCHAR"));
    assert!(!["BIGINT", "DOUBLE"].contains(&ty(&p, "day").as_str()), "a date is never a number");
    let t = wb.import_file_as(&path, Some("de"), &[], &auto).unwrap();
    assert_eq!(t.row_count, 4);
    let sums = wb.run_query("SELECT sum(total)::VARCHAR, sum(pieces)::VARCHAR FROM de", &[], 1).unwrap().rows;
    assert_eq!(sums[0], [json!("-10757.94"), json!("12346914")]);
    // A person's choice wins: text stays as written, an exact type is exact.
    let as_type = |t: &str| vec![crate::ColumnType { name: "total".into(), sql_type: t.into() }];
    let p = wb.preview_file_as(&path, &as_type("VARCHAR"), &auto).unwrap();
    assert_eq!(p.rows[0][1], json!("1.234,56"));
    let p = wb.preview_file_as(&path, &as_type("DECIMAL(18,2)"), &auto).unwrap();
    assert_eq!((ty(&p, "total").as_str(), &p.rows[0][1]), ("DECIMAL(18,2)", &json!("1234.56")));
    // With a decimal point said by the person, the values are left alone.
    let point = crate::ImportOptions { decimal: Some(".".into()), ..Default::default() };
    assert_eq!(ty(&wb.preview_file_as(&path, &[], &point).unwrap(), "total"), "VARCHAR");
}

/// A type that rounds, cuts or loses something is told before the import, with how often and an example.
#[test]
fn a_type_that_changes_values_is_told_in_the_preview() {
    let dir = tempfile::tempdir().unwrap();
    let path = write(&dir, "orders.csv", "code,amount,at,n\n007,20.00,2024-01-01 00:00:00,1\nA1,49.50,2024-01-02 10:30:00,2\n012,7.25,2024-01-03 00:00:00,3\n");
    let wb = Workbook::open_in_memory().unwrap();
    let changes = |types: &[ColumnType]| wb.preview_file(&path, types).unwrap().columns.into_iter().filter_map(|c| Some((c.name, c.changes?))).collect::<Vec<_>>();
    assert_eq!(changes(&[]), []);
    let told = |count: u64, from: &str, to: &str| crate::TypeChanges { count, of_first: None, from: from.into(), to: to.into() };
    assert_eq!(changes(&types(&[("amount", "BIGINT"), ("at", "DATE")])), [("amount".to_string(), told(2, "49.5", "50")), ("at".to_string(), told(1, "2024-01-02 10:30:00", "2024-01-02"))]);
    // Nothing is lost here.
    assert_eq!(changes(&types(&[("amount", "DECIMAL(18,2)"), ("code", "VARCHAR"), ("n", "DOUBLE")])), []);
    // Only the first rows of a long file are looked at, and that is said.
    let long = write(&dir, "long.csv", &format!("x\n{}", "1.5\n".repeat(1_500)));
    let c = wb.preview_file(&long, &types(&[("x", "BIGINT")])).unwrap().columns.remove(0).changes.unwrap();
    assert_eq!((c.count, c.of_first), (1_000, Some(1_000)));
    let zips = write(&dir, "zips.csv", "zip\n00123\n04500\nnone\n");
    let c = wb.preview_file(&zips, &types(&[("zip", "BIGINT")]));
    assert!(c.is_err() || c.unwrap().columns[0].changes.as_ref().is_some_and(|c| c.from == "00123" && c.to == "123"));
}

/// The reader stops at the first value it cannot read; the refusal names every one of them.
#[test]
fn a_refused_type_counts_every_value_that_does_not_fit() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = Workbook::open_in_memory().unwrap();
    let mut check = |name: &str, values: &[&str], ty: &str, rows: &[u32]| {
        let text: String = values.iter().enumerate().map(|(i, v)| format!("{i};\"{v}\"\n")).collect();
        let path = write(&dir, name, &format!("id;v\n{text}"));
        for error in [wb.preview_file(&path, &types(&[("v", ty)])).err(), wb.import_file_with(&path, None, &types(&[("v", ty)])).err()] {
            let error = error.unwrap_or_else(|| panic!("{name}: {ty} was taken"));
            let problem = error.downcast_ref::<ImportProblem>().unwrap();
            let found = problem.misfits.as_ref().unwrap_or_else(|| panic!("{name}: nothing said"));
            assert_eq!((found.count, found.of_first, found.rows.as_slice()), (rows.len() as u64, None, rows), "{name}");
        }
    };
    check("notes.csv", &["Call first", "", "Gift", "Call first", "2026-12-25", "Fragile", ""], "DATE", &[0, 2, 3, 5]);
    // The file's own way to write dates counts, as it does for the reader.
    check("days.csv", &["24/12/2026", "25/12/2026", "26/12/2026", "soon", "later"], "DATE", &[3, 4]);
    check("flags.csv", &["yes", "no", "maybe", "true", "?"], "BOOLEAN", &[2, 4]);
    check("whole.csv", &["1", "1.5", "x", "99999999999999999999", "y"], "BIGINT", &[2, 3, 4]);
    // With a decimal comma, `12,5` is a number.
    check("comma.csv", &["12,5", "7,25", "none", "3", "n/a"], "DOUBLE", &[2, 4]);

    // More rows than the preview shows: all are counted, and those of the preview are named.
    let many: String = (0..500).map(|i| if i % 2 == 0 { format!("{i},text {i}\n") } else { format!("{i},{i}\n") }).collect();
    let path = write(&dir, "many.csv", &format!("id,v\n{many}"));
    let error = wb.import_file_with(&path, None, &types(&[("v", "BIGINT")])).unwrap_err();
    let found = error.downcast_ref::<ImportProblem>().unwrap().misfits.clone().unwrap();
    assert_eq!((found.count, found.rows), (250, (0..20).step_by(2).collect::<Vec<u32>>()));
}

/// The server can keep a file under another name than the person gave it.
#[test]
fn issue_335_the_name_a_person_gave_is_the_one_shown() {
    let dir = tempfile::tempdir().unwrap();
    let path = write(&dir, "_con.csv", "a,b\n1,2\n");
    let mut wb = Workbook::open_in_memory().unwrap();
    let p = wb.reading_as("con.csv", |wb| wb.preview_file(&path, &[])).unwrap();
    assert_eq!(p.suggested_name, "con");
    let t = wb.reading_as("con.csv", |wb| wb.import_file(&path, None)).unwrap();
    assert_eq!(t.name, "con");
    let source = |wb: &Workbook, table: &str| wb.sheet_tables(None).unwrap().into_iter().find(|t| t.table == table).unwrap().source.label;
    assert_eq!(source(&wb, "con"), "con.csv");
    let broken = write(&dir, "q_4.json", "{\"a\": 1}\n{\"a\": \n");
    let error = wb.reading_as("q?4.json", |wb| wb.import_file(&broken, None)).unwrap_err().to_string();
    assert!(error.contains("\"q?4.json\"") && !error.contains("q_4"), "{error}");
    // Only while it is read: afterwards a file has its own name again.
    let t = wb.import_file(&path, None).unwrap();
    assert_eq!((t.name.as_str(), source(&wb, &t.name).as_str()), ("con_2", "_con.csv"));
}

/// The server goes on with the same workbook after a panic: the next person's import must not
/// carry the name, the person or the stop of the one that ended so.
#[test]
fn issue_335_a_panic_in_an_import_leaves_no_name_behind() {
    use std::panic::{catch_unwind, AssertUnwindSafe};
    let dir = tempfile::tempdir().unwrap();
    let path = write(&dir, "next.csv", "a\n1\n");
    let mut wb = Workbook::open_in_memory().unwrap();
    let stop = std::sync::Arc::new(crate::import::ImportStop::default());
    let stopped = catch_unwind(AssertUnwindSafe(|| {
        wb.acting_as("first", |wb| {
            wb.stoppable(&stop, |wb| {
                wb.reading_as("first.csv", |wb| {
                    wb.preview_file(&path, &[])?;
                    panic!("a bug that a file reaches");
                    #[allow(unreachable_code)]
                    Ok(())
                })
            })
        })
    }));
    assert!(stopped.is_err());
    assert!(stop.stop());
    assert_eq!(wb.preview_file(&path, &[]).unwrap().suggested_name, "next");
    let t = wb.import_file(&path, None).unwrap();
    assert_eq!(t.name, "next");
    assert_eq!(wb.sheet_tables(None).unwrap()[0].source.label, "next.csv");
    assert_eq!(wb.actor, None);
}
