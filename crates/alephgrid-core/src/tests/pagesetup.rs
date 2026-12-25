//! Page setup of a sheet: one undo step, along with rows and copies, and through a file.

use super::*;
use crate::sheets::{CellArea, SheetInput};
use crate::{LineRun, PageFit, PageSetup, PageText, Paper};

#[test]
fn page_setup_is_kept_follows_and_travels() {
    let mut t = TempWb::new();
    t.wb.with_sheets(|s| s.create("It's, mine").map(|_| ())).unwrap();
    t.wb.with_sheets(|s| s.set(0, &[SheetInput { row: 20, column: 3, value: "x".into(), base: None }])).unwrap();
    let get = |t: &TempWb, sheet: u32| t.wb.reader().unwrap().sheet_page_setup(sheet).unwrap();
    assert_eq!(get(&t, 0), PageSetup::default());
    let set = PageSetup {
        area: Some(CellArea { row: 0, column: 0, rows: 21, columns: 4 }), paper: Paper::A3, landscape: true, fit: PageFit::Page,
        gridlines: true, repeat_rows: Some(LineRun { start: 0, count: 1 }), repeat_columns: Some(LineRun { start: 0, count: 2 }),
        footer: PageText { center: "{page} / {pages}".into(), ..Default::default() }, row_breaks: vec![10], column_breaks: vec![2], ..Default::default()
    };
    t.wb.set_sheet_page_setup(0, set.clone()).unwrap();
    t.wb.set_sheet_page_setup(0, set.clone()).unwrap(); // The same again is no step.
    assert_eq!(get(&t, 0), set);
    t.wb.undo_step(None, false).unwrap();
    assert_eq!(get(&t, 0), PageSetup::default(), "one step");
    t.wb.set_sheet_page_setup(0, set.clone()).unwrap();
    assert!(t.wb.set_sheet_page_setup(0, PageSetup { percent: 0, ..set.clone() }).is_err());

    // Rows above it move the breaks and the area.
    t.wb.with_sheets(|s| s.insert_rows(0, 5, 2)).unwrap();
    let moved = get(&t, 0);
    assert_eq!((moved.area.unwrap().rows, &moved.row_breaks[..]), (23, &[12][..]));
    t.wb.with_sheets(|s| s.duplicate(0)).unwrap();
    t.wb.copy_sheet_things(0, 1).unwrap();
    assert_eq!(get(&t, 1), moved);

    let file = t.dir.path().join("pages.xlsx");
    let notes = t.wb.reader().unwrap().export_xlsx_round_trip(&file, &[], true).unwrap();
    assert!(!notes.iter().any(|n| n.contains("header")), "{notes:?}");
    let mut back = TempWb::new();
    back.wb.import_any(&file, None).unwrap();
    assert_eq!((get(&back, 0), get(&back, 1)), (moved.clone(), moved));
    assert!(back.wb.sheets().names().is_empty(), "the print area is no named range");
}
