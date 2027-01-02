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

/// The engine says how far a running import is, and the number moves: one between 0 and 100 was seen.
/// The thread that looks can get no turn on a busy machine until an import is over. So the same file
/// is imported again until that thread has seen such a number. Without one it fails in the end.
#[test]
fn long_imports_report_progress() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};
    let dir = tempfile::tempdir().unwrap();
    let mut csv = String::with_capacity(40_000_000);
    csv.push_str("a,b,c\n");
    for i in 0..2_000_000u64 {
        csv.push_str(&format!("{i},{},{}\n", i * 7 % 1000, i % 13));
    }
    let path = write(&dir, "big.csv", &csv);
    let mut wb = Workbook::open_in_memory().unwrap();
    let handle = wb.progress_handle();
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let stop2 = stop.clone();
    let poller = std::thread::spawn(move || {
        let (mut seen, mut looks) = (Vec::new(), 0);
        while !stop2.load(Ordering::SeqCst) {
            looks += 1;
            if let Some(pct) = handle.query_progress().percentage() {
                seen.push(pct);
                if pct > 0.0 && pct < 100.0 {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        (seen, looks)
    });
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut imports = 0;
    loop {
        let info = wb.import_file_with(&path, None, &[]).unwrap();
        assert_eq!(info.row_count, 2_000_000);
        imports += 1;
        if poller.is_finished() || Instant::now() > deadline {
            break;
        }
        wb.drop_table(&info.name).unwrap();
    }
    stop.store(true, Ordering::SeqCst);
    let (seen, looks) = poller.join().unwrap();
    assert!(seen.iter().all(|p| (0.0..=100.0).contains(p)), "{seen:?}");
    let last = seen.last().copied();
    assert!(last.is_some_and(|p| p > 0.0 && p < 100.0), "no progress between 0 and 100 in {imports} imports: {looks} looks, {} with a number, the last {last:?}", seen.len());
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

// ---------------------------------------------------------------- row ids of Parquet and Arrow files
//
// A Parquet or Arrow import takes the ids of its rows from the file's own row numbers, so that the
// reader can use every thread. The ids, the order keys and everything else are what a window over
// the file gives. These tests look at the statement that really ran (the engine's own log of
// statements), and compare what it made with the window.

/// The distance between the order keys of two rows that lie next to each other.
const GAP: i64 = crate::storage::ORD_GAP;

/// A workbook in a file, opened as the server opens one. Threads and the order on disk can only be
/// tested so: in memory the engine writes nothing early.
fn on_disk(threads: u32, memory: &str) -> TempWb {
    on_disk_with_spill(threads, memory, "4GB")
}

/// [`on_disk`], with a limit for the temporary files too.
fn on_disk_with_spill(threads: u32, memory: &str, spill: &str) -> TempWb {
    let dir = tempfile::tempdir().unwrap();
    let settings = [
        ("threads", threads.to_string()),
        ("memory_limit", memory.to_string()),
        ("temp_directory", dir.path().join("spill").to_string_lossy().to_string()),
        ("max_temp_directory_size", spill.to_string()),
    ];
    let lock = crate::storage::Lockdown { allowed: vec![dir.path().to_path_buf()], settings: settings.into_iter().map(|(k, v)| (k.to_string(), v)).collect() };
    let wb = Workbook::open_locked(&dir.path().join("wb.duckdb"), &lock).unwrap();
    assert_eq!(wb.setting("threads").unwrap(), threads.to_string());
    assert_eq!(wb.setting("async_threads").unwrap(), "0", "files are written on the threads of the statement");
    log_statements(&wb);
    TempWb { dir, wb }
}

/// A Parquet file of `select`, in its order, with row groups of about `group` rows.
fn parquet_file(dir: &std::path::Path, name: &str, select: &str, group: u64) -> std::path::PathBuf {
    let path = dir.join(name);
    let c = duckdb::Connection::open_in_memory().unwrap();
    c.execute_batch(&format!("COPY ({select}) TO {} (FORMAT parquet, ROW_GROUP_SIZE {group})", crate::sql::lit(&path.to_string_lossy()))).unwrap();
    path
}

fn row_groups(wb: &Workbook, path: &std::path::Path) -> i64 {
    number(wb, &format!("SELECT num_row_groups FROM parquet_file_metadata({})", crate::sql::lit(&path.to_string_lossy())))
}

/// `rows` rows of the usual kinds of columns, and two nested ones: a list that may be NULL, empty or
/// of another length, and a struct that may be NULL or have a NULL field. `place` is the row's place
/// in the file, from 0.
fn many_kinds(rows: u64) -> String {
    format!(
        "SELECT *, CASE WHEN place % 4 = 0 THEN NULL ELSE range(place % 4 - 1) END AS steps,
           CASE WHEN place % 11 = 0 THEN NULL ELSE struct_pack(n := place % 10, w := CASE WHEN place % 6 = 0 THEN NULL ELSE 'w' || (place % 7) END) END AS pair
         FROM ({})",
        flat_kinds(rows)
    )
}

/// The flat columns of [`many_kinds`].
fn flat_kinds(rows: u64) -> String {
    format!(
        "SELECT i::BIGINT AS place, (i * 7919) % {rows} AS mixed, CASE WHEN i % 3 = 0 THEN NULL ELSE 'row ' || (i % 1000) END AS words,
           (i * 1.25)::DECIMAL(14,2) AS amount, DATE '2026-01-01' + (i % 365)::INTEGER AS day, CASE WHEN i % 5 = 0 THEN 'nan'::DOUBLE ELSE i / 7 END AS part, 1 AS same
         FROM range({rows}) r(i)"
    )
}

/// The first value of the first row, a whole number.
pub(super) fn number(wb: &Workbook, sql: &str) -> i64 {
    use duckdb::types::Value::*;
    match &wb.raw_query(sql).unwrap()[0][0] {
        BigInt(n) => *n,
        Int(n) => i64::from(*n),
        HugeInt(n) => i64::try_from(*n).unwrap(),
        UBigInt(n) => i64::try_from(*n).unwrap(),
        other => panic!("{sql}: {other:?}"),
    }
}

/// From now on the engine keeps the text of every statement it runs.
pub(super) fn log_statements(wb: &Workbook) {
    wb.raw_query("CALL enable_logging('QueryLog')").unwrap();
}

/// The statements that made the table `name`, as they ran. [`log_statements`] comes first.
fn made_by(wb: &Workbook, name: &str) -> Vec<String> {
    let start = format!("CREATE TABLE {} AS ", crate::sql::ident(name));
    wb.raw_query("SELECT message FROM duckdb_logs WHERE type = 'QueryLog'")
        .unwrap()
        .into_iter()
        .filter_map(|row| match row.into_iter().next() {
            Some(duckdb::types::Value::Text(text)) => Some(text.trim().to_string()),
            _ => None,
        })
        .filter(|text| text.starts_with(&start))
        .collect()
}

/// Whether the one statement that made the table `name` numbers the rows with a window. The plan
/// says so, not the text.
pub(super) fn made_with_window(wb: &Workbook, name: &str) -> bool {
    let ran = made_by(wb, name);
    assert_eq!(ran.len(), 1, "one statement makes the table {name}: {ran:?}");
    has_window(wb, &ran[0])
}

/// Whether the plan of a statement of [`made_by`] has a window.
fn has_window(wb: &Workbook, statement: &str) -> bool {
    let select = statement.split_once(" AS ").unwrap().1;
    let plan = format!("{:?}", wb.raw_query(&format!("EXPLAIN {select}")).unwrap()).to_uppercase();
    assert!(plan.contains("PARQUET") || plan.contains("CSV") || plan.contains("JSON"), "the plan reads a file: {plan}");
    plan.contains("WINDOW")
}

/// Every row of `table` has the id and the order key of its place in the file (the column `place`),
/// and there are `rows` of them.
fn assert_ids_are_places(wb: &Workbook, table: &str, rows: u64) {
    assert_eq!(number(wb, &format!("SELECT count(*) FROM {table}")), rows as i64, "{table}");
    let wrong = number(wb, &format!("SELECT count(*) FROM {table} WHERE _rf_id IS DISTINCT FROM place OR _rf_ord IS DISTINCT FROM place::BIGINT * {GAP}"));
    assert_eq!(wrong, 0, "rows of {table} with another id or order key than their place in the file");
}

/// The Table as a window over `select` makes it, under the name `old_way`.
fn make_the_old_way(wb: &Workbook, select: &str) {
    wb.conn
        .execute_batch(&format!("CREATE OR REPLACE TEMP TABLE old_way AS SELECT (row_number() OVER () - 1)::BIGINT AS _rf_id, _rf_id * {GAP} AS _rf_ord, * FROM ({select});"))
        .unwrap();
}

/// `table` and `old_way` have the same columns and the same rows, ids and order keys included.
fn assert_same_as_the_old_way(wb: &Workbook, table: &str) {
    let columns = |t: &str| wb.raw_query(&format!("SELECT column_name, column_type FROM (DESCRIBE {t})")).unwrap();
    assert_eq!(format!("{:?}", columns(table)), format!("{:?}", columns("old_way")), "{table}: names, types and order of the columns");
    for (a, b) in [(table, "old_way"), ("old_way", table)] {
        let more = number(wb, &format!("SELECT count(*) FROM (SELECT * FROM {a} EXCEPT ALL SELECT * FROM {b})"));
        assert_eq!(more, 0, "rows of {a} that are not in {b}");
    }
}

/// No row lies behind one with a larger id. Skipping blocks by id depends on it.
fn assert_stored_by_id(wb: &Workbook, table: &str) {
    let wrong = number(wb, &format!("SELECT count(*) FROM (SELECT _rf_id AS id, lag(_rf_id) OVER (ORDER BY rowid) AS above FROM {table}) WHERE above >= id"));
    assert_eq!(wrong, 0, "rows of {table} stored behind a row with a larger id");
}

fn arrow_file(t: &TempWb, name: &str, select: &str) -> std::path::PathBuf {
    let path = t.dir.path().join(name);
    t.wb.export_query(select, &[], &path, crate::ExportFormat::Arrow).unwrap();
    path
}

/// What the comparison with the old way rests on: rows that differ only inside a list or a struct differ.
#[test]
fn the_comparison_of_tables_sees_lists_and_structs() {
    let wb = Workbook::open_in_memory().unwrap();
    wb.conn.execute_batch(&format!("CREATE TEMP TABLE old_way AS {}; CREATE TEMP TABLE other AS FROM old_way;", many_kinds(100))).unwrap();
    assert_same_as_the_old_way(&wb, "other");
    assert_eq!(number(&wb, "SELECT count(DISTINCT coalesce(len(steps), -1)) FROM old_way"), 4, "NULL, empty, one and two values");
    assert!(number(&wb, "SELECT count(*) FROM old_way WHERE pair IS NOT NULL AND pair.w IS NULL") > 0);
    // Row 1 has an empty list, row 6 a struct with a NULL field.
    for change in ["steps = NULL WHERE place = 1", "steps = [7] WHERE place = 2", "pair = struct_pack(n := 6, w := 'x') WHERE place = 6", "pair = NULL WHERE place = 6"] {
        wb.conn.execute_batch(&format!("CREATE OR REPLACE TEMP TABLE other AS FROM old_way; UPDATE other SET {change};")).unwrap();
        assert_eq!(number(&wb, "SELECT count(*) FROM (SELECT * FROM other EXCEPT ALL SELECT * FROM old_way)"), 1, "{change}");
        assert_eq!(number(&wb, "SELECT count(*) FROM (SELECT * FROM old_way EXCEPT ALL SELECT * FROM other)"), 1, "{change}");
    }
}

#[test]
fn a_parquet_or_arrow_import_has_no_window_and_a_csv_import_has_one() {
    let mut t = on_disk(8, "2GB");
    let csv = write(&t.dir, "c.csv", "place,v\n0,a\n1,b\n");
    let json = write(&t.dir, "j.jsonl", "{\"place\": 0}\n{\"place\": 1}\n");
    let parquet = parquet_file(t.dir.path(), "p.parquet", &many_kinds(20_000), 5_000);
    let arrow = arrow_file(&t, "a.arrow", "SELECT i AS place, 'x' AS v FROM range(3000) r(i)");
    for (path, name) in [(&csv, "from_csv"), (&json, "from_json"), (&parquet, "from_parquet"), (&arrow, "from_arrow")] {
        t.wb.import_file(path, Some(name)).unwrap();
    }
    t.wb.import_file_with(&parquet, Some("typed"), &types(&[("mixed", "VARCHAR"), ("amount", "DOUBLE")])).unwrap();
    for (name, rows) in [("from_csv", 2), ("from_json", 2), ("from_parquet", 20_000), ("from_arrow", 3_000), ("typed", 20_000)] {
        assert_ids_are_places(&t.wb, name, rows);
    }
    let windows = ["from_csv", "from_json", "from_parquet", "from_arrow", "typed"].map(|name| (name, made_with_window(&t.wb, name)));
    assert_eq!(windows, [("from_csv", true), ("from_json", true), ("from_parquet", false), ("from_arrow", false), ("typed", false)]);
}

#[test]
fn import_ids_are_the_rows_of_the_file() {
    const ROWS: u64 = 1_000_000;
    let mut t = on_disk(8, "2GB");
    let path = parquet_file(t.dir.path(), "many.parquet", &many_kinds(ROWS), 10_000);
    assert!(row_groups(&t.wb, &path) >= 80, "many row groups, so that many threads read");
    let info = t.wb.import_file(&path, Some("many")).unwrap();
    assert_eq!(info.row_count, ROWS);
    // The place in the file is a column of it: what the window gives is checked against it too.
    make_the_old_way(&t.wb, &crate::import::reader_select(&path, &[]).unwrap());
    assert_ids_are_places(&t.wb, "old_way", ROWS);
    assert_ids_are_places(&t.wb, "many", ROWS);
    // Chosen types are cast after the read, and change no id.
    let chosen = types(&[("place", "INTEGER"), ("mixed", "VARCHAR"), ("amount", "DECIMAL(18,4)")]);
    t.wb.import_file_with(&path, Some("typed"), &chosen).unwrap();
    make_the_old_way(&t.wb, &crate::import::reader_select(&path, &chosen).unwrap());
    assert_ids_are_places(&t.wb, "typed", ROWS);
    assert_same_as_the_old_way(&t.wb, "typed");
    assert!(!made_with_window(&t.wb, "many") && !made_with_window(&t.wb, "typed"), "the ids came from a window, not from the file");
}

#[test]
fn an_arrow_import_is_the_same_as_with_a_window() {
    let mut t = on_disk(8, "2GB");
    let path = arrow_file(&t, "many.arrow", &many_kinds(300_000));
    t.wb.import_file(&path, Some("many")).unwrap();
    make_the_old_way(&t.wb, &crate::import::reader_select(&path, &[]).unwrap());
    assert_ids_are_places(&t.wb, "many", 300_000);
    assert_same_as_the_old_way(&t.wb, "many");
    assert!(!made_with_window(&t.wb, "many"), "the ids came from a window, not from the file");
}

/// Small, usual and large row groups. None of them is large for the memory there is.
#[test]
fn a_parquet_import_is_the_same_table_as_with_a_window() {
    const ROWS: u64 = 1_000_000;
    let mut t = on_disk(8, "2GB");
    let mut windows = Vec::new();
    for (group, at_least) in [(10_000, 80), (122_880, 8), (300_000, 3)] {
        let name = format!("groups_of_{group}");
        let path = parquet_file(t.dir.path(), &format!("{name}.parquet"), &many_kinds(ROWS), group);
        assert!(row_groups(&t.wb, &path) >= at_least, "{name}");
        t.wb.import_file(&path, Some(&name)).unwrap();
        make_the_old_way(&t.wb, &crate::import::reader_select(&path, &[]).unwrap());
        assert_ids_are_places(&t.wb, &name, ROWS);
        assert_same_as_the_old_way(&t.wb, &name);
        windows.push((group, made_with_window(&t.wb, &name)));
        std::fs::remove_file(&path).unwrap();
        t.wb.drop_table(&name).unwrap();
    }
    assert_eq!(windows, [(10_000, false), (122_880, false), (300_000, false)], "true: the ids came from a window, not from the file");
}

#[test]
fn rows_are_stored_in_the_order_of_their_ids() {
    const ROWS: u64 = 1_000_000;
    let mut t = on_disk(8, "2GB");
    let path = parquet_file(t.dir.path(), "stored.parquet", &many_kinds(ROWS), 10_000);
    t.wb.import_file(&path, Some("stored")).unwrap();
    assert_stored_by_id(&t.wb, "stored");
    let window = made_with_window(&t.wb, "stored");
    // And in the file itself, as the next open finds it.
    t.reopen();
    assert_stored_by_id(&t.wb, "stored");
    assert_ids_are_places(&t.wb, "stored", ROWS);
    assert!(!window, "the ids came from a window, not from the file");
}

/// The reader's name for a row's number is a name that a file may use itself. Such a column is data.
#[test]
fn a_file_with_a_column_named_file_row_number_is_numbered_by_place() {
    const ROWS: u64 = 50_000;
    let mut t = on_disk(8, "2GB");
    for (i, column) in ["file_row_number", "FILE_ROW_NUMBER", "File_Row_Number"].into_iter().enumerate() {
        let name = format!("own_{i}");
        let path = parquet_file(t.dir.path(), &format!("{name}.parquet"), &format!("SELECT i::BIGINT AS place, ({ROWS} - i)::BIGINT AS {column} FROM range({ROWS}) r(i)"), 5_000);
        t.wb.import_file(&path, Some(&name)).unwrap();
        assert_ids_are_places(&t.wb, &name, ROWS);
        assert_eq!(t.wb.columns(&name).unwrap().iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["place", column], "the column is kept as it is named");
        assert_eq!(number(&t.wb, &format!("SELECT count(*) FROM {name} WHERE {column} IS DISTINCT FROM {ROWS} - place")), 0, "{column}: its values are kept");
        assert!(made_with_window(&t.wb, &name), "{column}: the number of the row cannot be read beside it");
        // The same with a type chosen for it.
        let typed = format!("{name}_typed");
        t.wb.import_file_with(&path, Some(&typed), &types(&[(column, "VARCHAR")])).unwrap();
        assert_ids_are_places(&t.wb, &typed, ROWS);
        assert_eq!(t.wb.columns(&typed).unwrap()[1].sql_type, "VARCHAR");
    }
}

/// Each file counts its rows from 0. A path that stands for several files is numbered through.
#[test]
fn many_files_are_numbered_through() {
    let mut t = on_disk(8, "2GB");
    let rows = |from: u64, to: u64| format!("SELECT i::BIGINT AS place, 'v' || i AS v FROM range({from}, {to}) r(i)");
    let sets: [(&str, &[(u64, u64)]); 4] = [
        ("two", &[(0, 30_000), (30_000, 50_000)]),
        ("empty_first", &[(0, 0), (0, 20_000)]),
        ("empty_last", &[(0, 20_000), (20_000, 20_000)]),
        ("same_length", &[(0, 1_000), (1_000, 2_000), (2_000, 3_000)]),
    ];
    for (name, parts) in sets {
        for (i, (from, to)) in parts.iter().enumerate() {
            parquet_file(t.dir.path(), &format!("{name}-{i}.parquet"), &rows(*from, *to), 5_000);
        }
        for (table, pattern) in [(name.to_string(), format!("{name}-*.parquet")), (format!("{name}_q"), format!("{name}-?.parquet")), (format!("{name}_b"), format!("{name}-[0-9].parquet"))] {
            let path = t.dir.path().join(&pattern);
            t.wb.import_file(&path, Some(&table)).unwrap();
            assert_ids_are_places(&t.wb, &table, parts.last().unwrap().1);
            make_the_old_way(&t.wb, &crate::import::reader_select(&path, &[]).unwrap());
            assert_same_as_the_old_way(&t.wb, &table);
            // Known before anything is written: the Table is not written twice.
            assert!(made_with_window(&t.wb, &table), "{pattern}");
        }
    }
}

#[test]
fn an_empty_parquet_file_makes_an_empty_table() {
    let mut t = on_disk(8, "2GB");
    let path = parquet_file(t.dir.path(), "empty.parquet", "SELECT i::BIGINT AS place, 'v' AS v FROM range(0) r(i)", 5_000);
    let info = t.wb.import_file(&path, Some("empty")).unwrap();
    assert_eq!(info.row_count, 0);
    assert_eq!(t.wb.columns("empty").unwrap().iter().map(|c| (c.name.as_str(), c.sql_type.as_str())).collect::<Vec<_>>(), [("place", "BIGINT"), ("v", "VARCHAR")]);
    let meta = crate::storage::table_meta(&t.wb.conn, "empty").unwrap();
    assert_eq!((meta.next_id, meta.dense, meta.gen), (0, true, 0));
    let view = t.wb.open_view(spec("empty")).unwrap().view_id;
    t.wb.insert_rows(view, 0, 1).unwrap();
    assert_eq!(number(&t.wb, "SELECT _rf_id FROM empty"), 0, "the first row that is added is the first row");
    // A file of one row has one row group and one thread.
    let path = parquet_file(t.dir.path(), "one.parquet", "SELECT 0::BIGINT AS place, 'v' AS v", 5_000);
    t.wb.import_file(&path, Some("one")).unwrap();
    assert_ids_are_places(&t.wb, "one", 1);
}

/// A column of the file with the name that ids have in the workbook is data under another name. The
/// order of the rows never comes from it.
#[test]
fn a_file_with_its_own_rf_id_column_keeps_its_order() {
    const ROWS: u64 = 50_000;
    let mut t = on_disk(8, "2GB");
    let cases = [
        ("backwards", format!("SELECT i::BIGINT AS place, ({ROWS} - i)::BIGINT AS _rf_id FROM range({ROWS}) r(i)")),
        ("words", format!("SELECT i::BIGINT AS place, 'row ' || ({ROWS} - i) AS _rf_id FROM range({ROWS}) r(i)")),
        ("capitals", format!("SELECT i::BIGINT AS place, ({ROWS} - i)::BIGINT AS \"_RF_ID\" FROM range({ROWS}) r(i)")),
    ];
    let mut wrong = Vec::new();
    for (name, select) in &cases {
        let parquet = parquet_file(t.dir.path(), &format!("{name}.parquet"), select, 5_000);
        let csv = t.dir.path().join(format!("{name}.csv"));
        let c = duckdb::Connection::open_in_memory().unwrap();
        c.execute_batch(&format!("COPY ({select}) TO {} (FORMAT csv, HEADER)", crate::sql::lit(&csv.to_string_lossy()))).unwrap();
        for (path, table) in [(parquet, format!("{name}_parquet")), (csv, format!("{name}_csv"))] {
            if let Err(e) = t.wb.import_file(&path, Some(&table)) {
                wrong.push(format!("{table}: refused: {e}"));
                continue;
            }
            let ids = number(&t.wb, &format!("SELECT count(*) FROM {table} WHERE _rf_id IS DISTINCT FROM place"));
            let keys = number(&t.wb, &format!("SELECT count(*) FROM {table} WHERE _rf_ord IS DISTINCT FROM place::BIGINT * {GAP}"));
            if (ids, keys) != (0, 0) {
                wrong.push(format!("{table}: {ids} rows with a wrong id, {keys} with a wrong order key"));
                continue;
            }
            // The file's own column is still there, with its values.
            let columns = t.wb.columns(&table).unwrap();
            assert_eq!(columns.len(), 2, "{table}: {columns:?}");
            let own = &columns[1].name;
            assert!(*name == "capitals" || own == "rf_id", "{table}: {own}");
            let expected = if *name == "words" { format!("'row ' || ({ROWS} - place)") } else { format!("{ROWS} - place") };
            assert_eq!(number(&t.wb, &format!("SELECT count(*) FROM {table} WHERE {} IS DISTINCT FROM {expected}", crate::sql::ident(own))), 0, "{table}: its values are kept");
            // What a person sees first is the first row of the file.
            let view = t.wb.open_view(spec(&table)).unwrap().view_id;
            assert_eq!(t.wb.fetch(view, 0, 1).unwrap().rows[0][0], json!(0), "{table}");
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The same for a query: its own `_rf_id` gives no order.
#[test]
fn a_query_with_its_own_rf_id_column_keeps_its_order() {
    let mut t = on_disk(8, "2GB");
    t.wb.create_table_from_query("own", "SELECT i AS place, 9 - i AS _rf_id FROM range(9) r(i)").unwrap();
    assert_ids_are_places(&t.wb, "own", 9);
    assert_eq!(t.wb.columns("own").unwrap().iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["place", "rf_id"]);
}

/// The import is one change with the same records as ever, and later work names its rows by id.
#[test]
fn a_parquet_import_keeps_its_records() {
    const ROWS: u64 = 200_000;
    let mut t = on_disk(8, "2GB");
    let path = parquet_file(t.dir.path(), "records.parquet", &many_kinds(ROWS), 10_000);
    t.wb.acting_as("user:owner", |wb| wb.import_file(&path, Some("records"))).unwrap();
    let meta = crate::storage::table_meta(&t.wb.conn, "records").unwrap();
    assert_eq!((meta.next_id, meta.dense, meta.gen), (ROWS as i64, true, 0));
    assert_eq!(t.wb.revision().unwrap(), 1, "one change");
    let history = t.wb.history(0, 10).unwrap();
    assert_eq!(history.iter().map(|h| (h.op.as_str(), h.summary.as_str(), h.actor.as_deref())).collect::<Vec<_>>(), [("import", "import", Some("user:owner"))]);
    let home = t.wb.sheet_tables(None).unwrap().into_iter().find(|h| h.table == "records").unwrap();
    assert_eq!(home.source.label, "records.parquet");
    let refused = t.wb.acting_as("user:owner", |wb| wb.undo_step(None, false)).unwrap_err().to_string();
    assert_eq!(refused, "“import” cannot be undone: it made a table; delete the table instead");

    assert!(t.wb.verify_index("records").unwrap(), "the rows are still counted, not listed");
    let view = t.wb.open_view(spec("records")).unwrap().view_id;
    let same = "SELECT same FROM records WHERE _rf_id = 150000";
    t.wb.edit(view, &[edit(150_000, "same", "7")]).unwrap();
    assert_eq!(number(&t.wb, same), 7, "the edited row is the one shown there");
    t.wb.undo_step(None, false).unwrap().unwrap();
    assert_eq!(number(&t.wb, same), 1);
    t.wb.undo_step(None, true).unwrap().unwrap();
    assert_eq!(number(&t.wb, same), 7);
    t.wb.insert_rows(view, 100_000, 2).unwrap();
    assert_eq!(number(&t.wb, "SELECT count(*) FROM records WHERE _rf_id IN (200000, 200001) AND place IS NULL"), 2, "new rows take the next ids");
    t.wb.verify_index("records").unwrap();
    assert_eq!(t.wb.fetch(view, 99_999, 1).unwrap().rows[0][0], json!(99_999));
    assert_eq!(t.wb.fetch(view, 100_002, 1).unwrap().rows[0][0], json!(100_000));
}

/// Two values that do not fit, far apart, read by several threads. Which of them is named may
/// change from run to run.
#[test]
fn a_wrong_value_refuses_the_whole_parquet_file() {
    const ROWS: u64 = 200_000;
    let mut t = on_disk(8, "2GB");
    let select = format!("SELECT i::BIGINT AS place, CASE i WHEN 15000 THEN 'bad one' WHEN 185000 THEN 'bad two' ELSE i::VARCHAR END AS v FROM range({ROWS}) r(i)");
    let path = parquet_file(t.dir.path(), "wrong.parquet", &select, 10_000);
    let as_number = types(&[("v", "BIGINT")]);
    let before = fingerprint(&t.wb);
    for round in 0..20 {
        let error = t.wb.import_file_with(&path, Some("wrong"), &as_number).unwrap_err();
        let problem = error.downcast_ref::<ImportProblem>().unwrap_or_else(|| panic!("round {round}: {error:#}"));
        assert!(problem.message.contains("bad one") || problem.message.contains("bad two"), "round {round}: {}", problem.message);
        assert!(t.wb.list_tables().unwrap().is_empty(), "round {round}: nothing was created");
    }
    assert_eq!(fingerprint(&t.wb), before, "a refused file changes nothing");
    // The next change works, and so does the next open.
    t.wb.import_file(&path, Some("good")).unwrap();
    assert_ids_are_places(&t.wb, "good", ROWS);
    assert!(!made_with_window(&t.wb, "good"), "one thread read the file, so several were not tested");
    t.reopen();
    assert_ids_are_places(&t.wb, "good", ROWS);
}

/// Stopped at twenty different moments. Each time the import ends soon, and leaves nothing.
#[test]
fn a_running_parquet_import_can_be_cancelled() {
    use std::time::{Duration, Instant};
    const ROWS: u64 = 1_000_000;
    let mut t = on_disk(8, "2GB");
    let path = parquet_file(t.dir.path(), "big.parquet", &many_kinds(ROWS), 20_000);
    let at = Instant::now();
    t.wb.import_file(&path, Some("big")).unwrap();
    let whole = at.elapsed();
    t.wb.drop_table("big").unwrap();
    let TempWb { dir, mut wb } = t;
    let mut cancelled = 0;
    for round in 0..20u32 {
        let stop = std::sync::Arc::new(crate::import::ImportStop::default());
        let interrupt = wb.interrupt_handle();
        let (theirs, file) = (stop.clone(), path.clone());
        let job = std::thread::spawn(move || {
            let out = wb.stoppable(&theirs, |wb| wb.import_file(&file, Some("big"))).map(|info| info.row_count).map_err(|e| format!("{e:#}"));
            (wb, out)
        });
        std::thread::sleep(whole * (round + 1) / 22);
        let accepted = stop.stop();
        let deadline = Instant::now() + Duration::from_secs(60);
        while !job.is_finished() {
            // As the server does for a cancelled job: an interrupt between two statements is lost.
            if accepted {
                interrupt.interrupt();
            }
            assert!(Instant::now() < deadline, "round {round}: the import did not end");
            std::thread::sleep(Duration::from_millis(20));
        }
        let out;
        (wb, out) = job.join().unwrap();
        if accepted {
            let said = out.expect_err("a stop that was accepted wins");
            assert!(said.contains("Cancelled") || said.contains("nterrupt"), "round {round}: {said}");
            assert!(wb.list_tables().unwrap().is_empty(), "round {round}: a cancelled import leaves no table");
            cancelled += 1;
        } else {
            assert_eq!(out, Ok(ROWS), "round {round}: it was too late to stop it");
            wb.drop_table("big").unwrap();
        }
    }
    assert!(cancelled >= 5, "only {cancelled} of 20 imports were still running when they were stopped");
    wb.import_file(&path, Some("last")).unwrap();
    assert_ids_are_places(&wb, "last", ROWS);
    assert_stored_by_id(&wb, "last");
    assert!(!made_with_window(&wb, "last"), "one thread read the file, so several were not tested");
    let mut t = TempWb { dir, wb };
    t.reopen();
    assert_ids_are_places(&t.wb, "last", ROWS);
}

/// Each thread that reads holds a whole row group. Where the row groups of all threads are more than
/// the memory there is, the file is read by one thread, as before, and comes in.
#[test]
fn a_file_with_large_row_groups_comes_in_under_a_small_limit() {
    const ROWS: u64 = 750_000;
    // One thread needs more than 160 MB for this file, and has enough with 180 MB.
    const LIMIT_MB: i64 = 200;
    let mut t = on_disk(8, &format!("{LIMIT_MB}MB"));
    // Few columns, or the writer would take few threads by itself. Text that does not compress.
    let text: Vec<String> = (0..10).map(|k| format!("md5(i || '-{k}')")).collect();
    let path = parquet_file(t.dir.path(), "wide.parquet", &format!("SELECT i::BIGINT AS place, {} AS text FROM range({ROWS}) r(i)", text.join(" || ")), 125_000);
    let groups = row_groups(&t.wb, &path);
    let smallest = number(
        &t.wb,
        &format!("SELECT min(bytes)::BIGINT FROM (SELECT sum(total_compressed_size) AS bytes FROM parquet_metadata({}) GROUP BY row_group_id)", crate::sql::lit(&path.to_string_lossy())),
    );
    assert!(groups.min(8) * smallest > LIMIT_MB * 1_000_000, "{groups} row groups of at least {smallest} bytes do not fit in the limit together");
    t.wb.import_file(&path, Some("wide")).unwrap();
    assert_ids_are_places(&t.wb, "wide", ROWS);
    assert_stored_by_id(&t.wb, "wide");
    assert!(made_with_window(&t.wb, "wide"), "eight threads were let in");
}

/// Text that repeats is small in the file, and large in the parts of the Table that each thread
/// builds. Such a file may be too much for all threads at once. It comes in all the same.
#[test]
fn a_file_of_long_text_that_repeats_comes_in_under_a_small_limit() {
    const ROWS: u64 = 1_000_000;
    let mut t = on_disk_with_spill(8, "1GB", "500MB");
    let text = ["a", "b", "c", "d"].map(|c| format!("repeat(md5((i % 100)::VARCHAR), 25) AS {c}")).join(", ");
    let path = parquet_file(t.dir.path(), "repeats.parquet", &format!("SELECT i::BIGINT AS place, {text} FROM range({ROWS}) r(i)"), 122_880);
    // One thread has room enough, or this asks for what was never possible.
    let select = crate::import::reader_select(&path, &[]).unwrap();
    t.wb.conn
        .execute_batch(&format!("CREATE TABLE by_window AS SELECT (row_number() OVER () - 1)::BIGINT AS _rf_id, _rf_id * {GAP} AS _rf_ord, * FROM ({select});"))
        .unwrap_or_else(|e| panic!("the limits are too small for the old statement, raise them: {e}"));
    assert_ids_are_places(&t.wb, "by_window", ROWS);
    t.wb.conn.execute_batch("DROP TABLE by_window;").unwrap();
    t.wb.checkpoint().unwrap();

    t.wb.import_file(&path, Some("repeats")).unwrap();
    let ran = made_by(&t.wb, "repeats");
    let windows: Vec<bool> = ran.iter().map(|statement| has_window(&t.wb, statement)).collect();
    println!("statements that made the Table, true with a window: {windows:?}; the first try ran out of memory: {}", ran.len() == 2);
    assert!(matches!(windows[..], [_] | [false, true]), "{windows:?}");
    assert_ids_are_places(&t.wb, "repeats", ROWS);
    assert_stored_by_id(&t.wb, "repeats");
    let wrong = number(&t.wb, "SELECT count(*) FROM repeats WHERE a IS DISTINCT FROM repeat(md5((place % 100)::VARCHAR), 25) OR b IS DISTINCT FROM a OR c IS DISTINCT FROM a OR d IS DISTINCT FROM a");
    assert_eq!(wrong, 0, "rows with another text than the file has");
    // A try that failed leaves nothing: one Table, one change.
    assert_eq!(t.wb.list_tables().unwrap().len(), 1);
    assert_eq!(t.wb.history(0, 10).unwrap().iter().map(|h| h.op.as_str()).collect::<Vec<_>>(), ["import"]);
}

/// Makes the next import run out of memory in its first try: the limit falls when the import begins,
/// and is back when another try begins.
#[cfg(debug_assertions)]
fn short_of_memory(wb: &Workbook, meanwhile: impl FnOnce() + 'static) {
    let (low, back) = (wb.conn.try_clone().unwrap(), wb.conn.try_clone().unwrap());
    crate::faults::run_at("import", move || {
        low.execute_batch("SET memory_limit = '4MB'").unwrap();
        meanwhile();
        crate::faults::run_at("import", move || back.execute_batch("SET memory_limit = '2GB'").unwrap());
    });
}

/// The sizes in a file do not tell all that the threads need. An import that runs out of memory with
/// every thread is taken back and done once more with one.
#[cfg(debug_assertions)]
#[test]
fn an_import_that_runs_out_of_memory_is_tried_once_more_with_a_window() {
    const ROWS: u64 = 300_000;
    let mut t = on_disk(8, "2GB");
    let path = parquet_file(t.dir.path(), "short.parquet", &many_kinds(ROWS), 10_000);
    short_of_memory(&t.wb, || ());
    t.wb.import_file(&path, Some("short")).unwrap();
    let windows: Vec<bool> = made_by(&t.wb, "short").iter().map(|statement| has_window(&t.wb, statement)).collect();
    assert_eq!(windows, [false, true]);
    assert_ids_are_places(&t.wb, "short", ROWS);
    assert_stored_by_id(&t.wb, "short");
    assert_eq!(t.wb.revision().unwrap(), 1, "the try that failed is no change");
    assert_eq!(t.wb.list_tables().unwrap().len(), 1);

    // A person who stopped the import meanwhile gets no second try.
    let stop = std::sync::Arc::new(crate::import::ImportStop::default());
    let theirs = stop.clone();
    short_of_memory(&t.wb, move || assert!(theirs.stop()));
    t.wb.stoppable(&stop, |wb| wb.import_file(&path, Some("stopped"))).unwrap_err();
    t.wb.conn.execute_batch("SET memory_limit = '2GB'").unwrap();
    assert_eq!(made_by(&t.wb, "stopped").len(), 1);

    // Inside a larger change the import is refused, and so is the whole change.
    short_of_memory(&t.wb, || ());
    let refused = t.wb.mutating("larger", None, |wb| wb.import_file(&path, Some("inside"))).unwrap_err();
    assert!(crate::import::out_of_memory(&refused), "{refused:#}");
    t.wb.conn.execute_batch("SET memory_limit = '2GB'").unwrap();
    assert_eq!(made_by(&t.wb, "inside").len(), 1);
    assert_eq!((t.wb.revision().unwrap(), t.wb.list_tables().unwrap().len()), (1, 1));
    t.wb.import_file(&path, Some("after")).unwrap();
    assert_ids_are_places(&t.wb, "after", ROWS);
}

/// How long the statement of an import takes with a window and with the file's own row numbers, and
/// the whole import as it is now (`--ignored --nocapture`).
#[test]
#[ignore = "prints times"]
fn parquet_import_timings() {
    const ROWS: u64 = 2_000_000;
    let files = tempfile::tempdir().unwrap();
    for group in [122_880, 1_000_000] {
        let path = parquet_file(files.path(), &format!("g{group}.parquet"), &flat_kinds(ROWS), group);
        let file = crate::sql::lit(&path.to_string_lossy());
        let window = format!("CREATE TABLE timed AS SELECT (row_number() OVER () - 1)::BIGINT AS _rf_id, _rf_id * {GAP} AS _rf_ord, * FROM (SELECT * FROM read_parquet({file}));");
        let numbers = format!(
            "CREATE TABLE timed AS SELECT file_row_number::BIGINT AS _rf_id, (file_row_number * {GAP})::BIGINT AS _rf_ord, * EXCLUDE (file_row_number) FROM (SELECT * FROM read_parquet({file}, file_row_number = true));"
        );
        for threads in [1, 2, 4, 8] {
            let dir = tempfile::tempdir().unwrap();
            let lock = crate::storage::Lockdown { allowed: vec![dir.path().to_path_buf(), files.path().to_path_buf()], settings: vec![("threads".into(), threads.to_string()), ("memory_limit".into(), "2GB".into())] };
            let mut wb = Workbook::open_locked(&dir.path().join("wb.duckdb"), &lock).unwrap();
            assert_eq!(wb.setting("threads").unwrap(), threads.to_string());
            println!("{ROWS} rows, {} row groups of {group}, {threads} threads", row_groups(&wb, &path));
            for (what, statement) in [("window", Some(&window)), ("file row numbers", Some(&numbers)), ("import as it is now", None)] {
                let mut seconds = Vec::new();
                for _ in 0..3 {
                    let at = std::time::Instant::now();
                    match statement {
                        Some(sql) => wb.conn.execute_batch(sql).unwrap(),
                        None => drop(wb.import_file(&path, Some("timed")).unwrap()),
                    }
                    seconds.push(format!("{:.3}", at.elapsed().as_secs_f64()));
                    assert_ids_are_places(&wb, "timed", ROWS);
                    if statement.is_some() { wb.conn.execute_batch("DROP TABLE timed;").unwrap() } else { wb.drop_table("timed").unwrap() }
                    wb.checkpoint().unwrap();
                }
                println!("  {what}: {} s", seconds.join(", "));
            }
        }
    }
    // What is read before an import to tell whether there is memory for every thread: one row for
    // each column and row group. Here 200,000 of them.
    let columns: Vec<String> = (0..1_000).map(|c| format!("(i % 3)::TINYINT AS c{c}")).collect();
    let path = parquet_file(files.path(), "columns.parquet", &format!("SELECT {} FROM range({}) r(i)", columns.join(", "), 200 * 2_048), 2_048);
    let wb = Workbook::open_in_memory().unwrap();
    println!("metadata of {} row groups of 1,000 columns", row_groups(&wb, &path));
    for _ in 0..3 {
        let at = std::time::Instant::now();
        wb.raw_query(&format!(
            "SELECT row_group_id, sum(total_compressed_size), sum(total_uncompressed_size), min(num_values - row_group_num_rows) FROM parquet_metadata({}) GROUP BY row_group_id",
            crate::sql::lit(&path.to_string_lossy())
        ))
        .unwrap();
        println!("  {:.3} s", at.elapsed().as_secs_f64());
    }
}

/// Row numbers that are not 0 to n-1 are never taken as ids: the Table is made again with a window.
/// There are rows enough that the first Table is partly on disk before it is dropped.
#[test]
fn row_numbers_with_holes_are_not_taken_as_ids() {
    const ROWS: u64 = 300_000;
    let mut t = on_disk(8, "2GB");
    let select = format!("SELECT i::BIGINT AS place, 'v' || i AS v FROM range({ROWS}) r(i)");
    let numbers = [
        ("good", "i", 1),
        ("two_files", "i % 150000", 2),
        ("holes", "i * 2", 2),
        ("from_one", "i + 1", 2),
        ("below_zero", "i - 1", 2),
        ("nothing", "NULL::BIGINT", 2),
    ];
    for (name, number_of_row, statements) in numbers {
        let numbered = format!("SELECT i::BIGINT AS place, 'v' || i AS v, ({number_of_row})::BIGINT AS file_row_number FROM range({ROWS}) r(i)");
        t.wb.mutating("import", None, |wb| wb.create_table_from_select(name, &select, Some(&numbered))).unwrap();
        assert_ids_are_places(&t.wb, name, ROWS);
        assert_eq!(t.wb.columns(name).unwrap().iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["place", "v"], "{name}");
        let meta = crate::storage::table_meta(&t.wb.conn, name).unwrap();
        assert_eq!((meta.next_id, meta.dense, meta.gen), (ROWS as i64, true, 0), "{name}");
        assert_eq!(made_by(&t.wb, name).len(), statements, "{name}: statements that made the Table");
        // Whether the room of the first Table is free again shows in the size.
        t.wb.checkpoint().unwrap();
        println!("{name}: the workbook file has {} bytes", std::fs::metadata(t.path()).unwrap().len());
    }
    t.reopen();
    for (name, _, _) in numbers {
        assert_ids_are_places(&t.wb, name, ROWS);
        assert_stored_by_id(&t.wb, name);
    }
    println!("opened again: the workbook file has {} bytes", std::fs::metadata(t.path()).unwrap().len());
}
