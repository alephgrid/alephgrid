//! Results of formulas over Tables worked out after the change (`recalc.rs`), and results a
//! change keeps or moves without reading the Table.
use super::*;

/// sales (region, amount, cost), 1,000 records, and an ordinary sheet `Report`. Every read
/// of a Table is put off.
fn report() -> (TempWb, u32) {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("sales", "SELECT 'r' || (i % 20) AS region, (i % 97)::DOUBLE AS amount, i AS cost FROM range(1000) t(i)").unwrap();
    let s = t.wb.with_sheets(|s| s.create("Report")).unwrap().index;
    t.wb.put_off_results(Some(0));
    (t, s)
}

fn set(t: &mut TempWb, s: u32, cells: &[(u32, u32, &str)]) {
    t.wb.set_sheet_cells(s, &cells.iter().map(|(r, c, v)| sheet_input(*r, *c, v)).collect::<Vec<_>>()).unwrap();
}

fn shown(t: &TempWb, s: u32, row: u32, column: u32) -> String {
    t.wb.sheets().fetch_from(s, row, 1, column, 1).unwrap().rows[0][0].as_ref().map(|c| c.0.clone()).unwrap_or_default()
}

fn stale(t: &TempWb, s: u32) -> Vec<(u32, u32)> {
    t.wb.sheets().fetch(s, 0, 60, 10).unwrap().stale
}

/// Work out what waits, as the server's task does; the statements that read rows.
fn calculate(t: &mut TempWb) -> usize {
    let results = t.wb.reader().unwrap().waiting_results().unwrap().expect("something waits");
    let scans = results.scans;
    t.wb.store_results(results).unwrap();
    scans
}

fn edit_record(t: &mut TempWb, row: u64, column: &str, value: &str) {
    let view = t.wb.shared.table_view("sales").id;
    t.wb.edit(view, &[edit(row, column, value)]).unwrap();
}

#[test]
fn many_averages_share_one_scan() {
    let (mut t, s) = report();
    let formulas: Vec<String> = (0..20).map(|i| format!("=AVERAGEIFS(sales[amount],sales[region],\"r{i}\")")).collect();
    set(&mut t, s, &formulas.iter().enumerate().map(|(i, f)| (i as u32, 0, f.as_str())).collect::<Vec<_>>());
    assert_eq!((stale(&t, s).len(), t.wb.waiting_cells()), (20, 20));
    assert_eq!(calculate(&mut t), 1);
    assert_eq!((stale(&t, s).len(), t.wb.waiting_cells()), (0, 0));
    let want = t.wb.reader().unwrap().run_query("SELECT avg(amount) FROM sales WHERE region = 'r3'", &[], 1).unwrap().rows[0][0].as_f64().unwrap();
    assert!((shown(&t, s, 3, 0).parse::<f64>().unwrap() - want).abs() < 1e-6);
}

/// A formula over waiting cells would say 0: it waits as well, however far down the chain.
#[test]
fn formulas_over_waiting_cells_wait_too() {
    let (mut t, s) = report();
    t.wb.with_sheets(|x| x.create("Other")).unwrap();
    let other = t.wb.sheets().list().into_iter().find(|i| i.name == "Other").unwrap().index;
    set(&mut t, s, &[(0, 0, "=SUM(sales[amount])"), (1, 0, "5"), (2, 0, "=SUM(A1:A2)"), (3, 0, "=A3*2"), (4, 0, "=A2*2")]);
    set(&mut t, other, &[(0, 0, "=Report!$A$4")]);
    assert_eq!(stale(&t, s), vec![(0, 0), (2, 0), (3, 0)]);
    assert_eq!(stale(&t, other), vec![(0, 0)]);
    calculate(&mut t);
    assert!(stale(&t, s).is_empty() && stale(&t, other).is_empty());
}

#[test]
fn an_old_result_stays_until_the_new_one_is_stored() {
    let (mut t, s) = report();
    set(&mut t, s, &[(0, 0, "=MAX(sales[amount])")]);
    calculate(&mut t);
    assert_eq!(shown(&t, s, 0, 0), "96");
    edit_record(&mut t, 0, "amount", "500");
    assert_eq!((shown(&t, s, 0, 0).as_str(), stale(&t, s)), ("96", vec![(0, 0)]));

    // Asked before a later change of the same cell: not stored.
    let late = t.wb.reader().unwrap().waiting_results().unwrap().unwrap();
    edit_record(&mut t, 0, "amount", "700");
    t.wb.store_results(late).unwrap();
    assert_eq!((shown(&t, s, 0, 0).as_str(), t.wb.waiting_cells()), ("96", 1));

    // Closed in between: it goes on where it was.
    t.reopen();
    assert_eq!((stale(&t, s), t.wb.waiting_cells()), (vec![(0, 0)], 1));
    let before = t.wb.revision().unwrap();
    calculate(&mut t);
    assert_eq!((shown(&t, s, 0, 0).as_str(), t.wb.waiting_cells()), ("700", 0));
    assert_eq!(t.wb.revision().unwrap(), before, "no input changed");
}

/// While results are stored their marks go before their values are in place. A reader in between
/// waits for the change, and never gets the earlier value without its mark.
#[test]
fn a_mark_taken_away_inside_a_change_is_not_seen_before_the_change_ends() {
    let (mut t, s) = report();
    set(&mut t, s, &[(0, 0, "=MAX(sales[amount])"), (1, 0, "=A1*2")]);
    calculate(&mut t);
    edit_record(&mut t, 0, "amount", "500");
    let reader = t.wb.reader().unwrap();
    let (tell, told) = std::sync::mpsc::channel();
    let (go, may) = std::sync::mpsc::channel::<()>();
    let job = std::thread::spawn(move || {
        may.recv().unwrap();
        let block = reader.sheets().fetch_from(s, 0, 2, 0, 1).unwrap();
        let shown: Vec<String> = block.rows.iter().map(|r| r[0].as_ref().unwrap().0.clone()).collect();
        tell.send((shown, block.stale)).unwrap();
    });
    let mut early = None;
    let done = t.wb.mutating("test", None, |wb| -> anyhow::Result<()> {
        wb.set_waiting(Default::default())?;
        go.send(()).unwrap();
        // Long enough for a reader that does not wait; one that does gets its answer below.
        early = told.recv_timeout(std::time::Duration::from_secs(1)).ok();
        anyhow::bail!("taken back")
    });
    assert!(done.is_err());
    let seen = early.unwrap_or_else(|| told.recv_timeout(std::time::Duration::from_secs(20)).expect("the reader goes on when the change ends"));
    job.join().unwrap();
    assert_eq!(seen, (vec!["96".to_string(), "192".to_string()], vec![(0, 0), (1, 0)]), "the earlier values, and that they wait");
}

/// The same with the real order of things: someone reads again and again while results are stored.
#[test]
fn whoever_reads_while_results_are_stored_gets_a_mark_or_the_new_value() {
    let (mut t, s) = report();
    set(&mut t, s, &[(0, 0, "=MAX(sales[amount])"), (1, 0, "=A1*2")]);
    calculate(&mut t);
    let mut bad = Vec::new();
    for value in 1000..1005 {
        edit_record(&mut t, 0, "amount", &value.to_string());
        let results = t.wb.reader().unwrap().waiting_results().unwrap().unwrap();
        let reader = t.wb.reader().unwrap();
        let (ready, begun) = std::sync::mpsc::channel();
        let job = std::thread::spawn(move || {
            let mut ready = Some(ready);
            loop {
                let block = reader.sheets().fetch_from(s, 0, 1, 0, 1).unwrap();
                if block.stale.is_empty() {
                    return block.rows[0][0].as_ref().unwrap().0.clone();
                }
                ready.take().map(|r| r.send(()));
            }
        });
        begun.recv().unwrap();
        t.wb.store_results(results).unwrap();
        let shown = job.join().unwrap();
        if shown != value.to_string() {
            bad.push((value, shown));
        }
    }
    assert!(bad.is_empty(), "{} of 5 reads got the earlier value without a mark: {:?}", bad.len(), &bad[..bad.len().min(3)]);
}

/// What cells show, and those of them that wait.
type Read = (Vec<String>, Vec<(u32, u32)>);

/// Someone reads A1 and A2 while `change` is at the fault point `at`: before its "commit", or when
/// it has just changed which cells wait. What they get, and whether they had to wait for its end.
fn read_before_commit(t: &mut TempWb, s: u32, at: &'static str, change: impl FnOnce(&mut TempWb)) -> (bool, Read) {
    use std::sync::mpsc::channel;
    use std::time::Duration;
    let reader = t.wb.reader().unwrap();
    let ((go, may), (tell, told), (keep, kept)) = (channel::<()>(), channel::<Read>(), channel());
    let job = std::thread::spawn(move || {
        may.recv().unwrap();
        let block = reader.sheets().fetch_from(s, 0, 2, 0, 1).unwrap();
        tell.send((block.rows.iter().map(|r| r[0].as_ref().unwrap().0.clone()).collect(), block.stale)).unwrap();
    });
    crate::faults::run_at(at, move || {
        go.send(()).unwrap();
        keep.send((told.recv_timeout(Duration::from_secs(1)).ok(), told)).unwrap();
    });
    change(t);
    let (early, told) = kept.try_recv().expect("the change came to that point");
    let waited = early.is_none();
    let seen = early.unwrap_or_else(|| told.recv_timeout(Duration::from_secs(20)).expect("the reader goes on when the change ends"));
    job.join().unwrap();
    (waited, seen)
}

/// A1 is the largest amount and shows 96, A2 is twice that. Amount 0 has become 500, and both wait.
fn largest_that_waits() -> (TempWb, u32) {
    let (mut t, s) = report();
    set(&mut t, s, &[(0, 0, "=MAX(sales[amount])"), (1, 0, "=A1*2")]);
    calculate(&mut t);
    edit_record(&mut t, 0, "amount", "500");
    (t, s)
}

fn read(values: [&str; 2], waits: bool) -> Read {
    (values.map(String::from).to_vec(), if waits { vec![(0, 0), (1, 0)] } else { Vec::new() })
}

/// Only a change that takes marks away or writes cells is waited for.
#[test]
fn a_reader_does_not_wait_for_a_change_that_stores_no_result() {
    let (mut t, s) = largest_that_waits();
    let put_off = read_before_commit(&mut t, s, "commit", |t| edit_record(t, 1, "amount", "700"));
    assert_eq!(put_off, (false, read(["96", "192"], true)), "a change that puts results off");

    t.wb.create_table_from_query("other", "SELECT 1 AS n").unwrap();
    let view = t.wb.open_view(spec("other")).unwrap().view_id;
    let elsewhere = read_before_commit(&mut t, s, "commit", |t| { t.wb.edit(view, &[edit(0, "n", "2")]).unwrap(); });
    assert_eq!(elsewhere, (false, read(["96", "192"], true)), "a Table that no formula reads, while cells wait");

    calculate(&mut t);
    let at_rest = read_before_commit(&mut t, s, "commit", |t| { t.wb.edit(view, &[edit(0, "n", "3")]).unwrap(); });
    assert_eq!(at_rest, (false, read(["700", "1400"], false)), "the same while nothing waits");
}

/// The last change is taken back: 96 is right again, and no value is written. Until that is
/// committed the largest amount is 500, so 96 without a mark is wrong.
#[test]
fn a_change_that_makes_the_earlier_value_right_again_is_waited_for() {
    type Change = fn(&mut TempWb);
    let back: [(&str, Change); 2] = [("an edit", |t| edit_record(t, 0, "amount", "0")), ("undo", |t| { t.wb.undo_step(None, false).unwrap().unwrap(); })];
    for (what, change) in back {
        let (mut t, s) = largest_that_waits();
        t.wb.put_off_results(None);
        assert_eq!(read_before_commit(&mut t, s, "commit", change), (true, read(["96", "192"], false)), "{what}");
    }

    // The change fails: the marks are there again before anybody reads.
    let (mut t, s) = largest_that_waits();
    t.wb.put_off_results(None);
    let failed = read_before_commit(&mut t, s, "commit", |t| {
        crate::faults::fail_next("commit");
        let view = t.wb.shared.table_view("sales").id;
        t.wb.edit(view, &[edit(0, "amount", "0")]).unwrap_err();
    });
    assert_eq!(failed, (true, read(["96", "192"], true)), "an edit that fails");
}

/// A result that is stored, or given up, is read with its value or not at all, also when it is
/// the one shown before.
#[test]
fn whoever_reads_before_a_store_commits_waits_for_it() {
    let (mut t, s) = largest_that_waits();
    let stored = read_before_commit(&mut t, s, "set_waiting", |t| { calculate(t); });
    assert_eq!(stored, (true, read(["500", "1000"], false)), "a new result");

    t.wb.calculate(None).unwrap();
    assert_eq!(stale(&t, s), [(0, 0), (1, 0)], "Calculate now reads the rows again");
    let same = read_before_commit(&mut t, s, "set_waiting", |t| { calculate(t); });
    assert_eq!(same, (true, read(["500", "1000"], false)), "the same result again");

    edit_record(&mut t, 0, "amount", "600");
    let given_up = read_before_commit(&mut t, s, "set_waiting", |t| { t.wb.fail_results(&t.wb.waiting_tickets(), "it took too long").unwrap(); });
    assert_eq!(given_up, (true, read(["#CALC!", "#CALC!"], false)), "no result");
}

/// By hand, the cells that read a total are calculated after it is stored, in the same change.
/// Nobody gets them as they were in between.
#[test]
fn by_hand_what_reads_a_total_is_not_read_before_it_follows() {
    let (mut t, s) = largest_that_waits();
    t.wb.set_calculation(crate::CalculationOptions { manual: true, ..Default::default() }).unwrap();
    t.wb.calculate(None).unwrap();
    assert_eq!(stale(&t, s), [(0, 0), (1, 0)]);
    let seen = read_before_commit(&mut t, s, "set_waiting", |t| { calculate(t); });
    assert_eq!(seen, (true, read(["500", "1000"], false)));
}

#[test]
fn sums_counts_and_averages_move_with_an_edit() {
    let (mut t, s) = report();
    let formulas = ["=SUM(sales[amount])", "=COUNT(sales[amount])", "=AVERAGE(sales[amount])", "=SUMIFS(sales[amount],sales[region],\"r1\")", "=SUM(sales[cost])"];
    set(&mut t, s, &formulas.iter().enumerate().map(|(i, f)| (i as u32, 0, *f)).collect::<Vec<_>>());
    calculate(&mut t);
    let all = |t: &TempWb| (0..5).map(|r| shown(t, s, r, 0).parse::<f64>().unwrap()).collect::<Vec<_>>();
    for (row, column, value) in [(1, "amount", "1000.5"), (1, "region", "r2"), (2, "amount", ""), (2, "amount", "3"), (5, "cost", "-9")] {
        edit_record(&mut t, row, column, value);
        assert_eq!(t.wb.waiting_cells(), 0, "{column} = {value}: nothing is read again");
        let sql = "SELECT sum(amount), count(amount), avg(amount), sum(amount) FILTER (region = 'r1'), sum(cost) FROM sales";
        let want: Vec<f64> = t.wb.reader().unwrap().run_query(sql, &[], 1).unwrap().rows[0].iter().map(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()).unwrap()).collect();
        for (got, want) in all(&t).iter().zip(&want) {
            assert!((got - want).abs() < 1e-6, "{column} = {value}: {got} is not {want}");
        }
    }
}

#[test]
fn an_edit_leaves_formulas_over_other_columns_alone() {
    let (mut t, s) = report();
    set(&mut t, s, &[(0, 0, "=MAX(sales[amount])"), (1, 0, "=MAX(sales[cost])")]);
    calculate(&mut t);
    edit_record(&mut t, 0, "cost", "5000");
    assert_eq!(stale(&t, s), [(1, 0)]);
}

#[test]
fn a_failure_is_an_error_with_a_reason() {
    let (mut t, s) = report();
    set(&mut t, s, &[(0, 0, "=MAX(sales[amount])")]);
    let tickets = t.wb.waiting_tickets();
    t.wb.fail_results(&tickets, "it took too long").unwrap();
    assert!(shown(&t, s, 0, 0).starts_with('#'), "{}", shown(&t, s, 0, 0));
    assert_eq!(t.wb.waiting_cells(), 0);
}

#[test]
fn undo_takes_waiting_results_along() {
    let (mut t, s) = report();
    set(&mut t, s, &[(0, 0, "=MAX(sales[amount])")]);
    calculate(&mut t);
    edit_record(&mut t, 0, "amount", "500");
    calculate(&mut t);
    assert_eq!(shown(&t, s, 0, 0), "500");
    t.wb.undo_step(None, false).unwrap().unwrap();
    if t.wb.waiting_cells() > 0 {
        calculate(&mut t);
    }
    assert_eq!(shown(&t, s, 0, 0), "96");
}

/// The names that LET and LAMBDA define are not Tables: counting the rows of one failed, and a
/// statement that fails ends the transaction the server types in.
#[test]
fn names_of_let_and_lambda_are_no_tables() {
    let (mut t, s) = report();
    t.wb.put_off_results(Some(10));
    set(&mut t, s, &[(0, 0, "a"), (1, 0, "bcd"), (2, 0, "ef")]);
    let cases = [
        ("=LET(a,3,b,a+1,b)", "4"),
        ("=SUM(MAP(A1:A3,LAMBDA(x,LEN(x))))", "6"),
        ("=LAMBDA(x,x*2)(4)", "8"),
        ("=REDUCE(0,A1:A3,LAMBDA(acc,v,acc+LEN(v)))", "6"),
        ("=SUM(SCAN(0,A1:A3,LAMBDA(acc,v,acc+LEN(v))))", "11"),
        ("=SUM(BYROW(A1:A3,LAMBDA(r,LEN(CONCAT(r)))))", "6"),
        ("=SUM(BYCOL(A1:A3,LAMBDA(c,LEN(CONCAT(c)))))", "6"),
        ("=SUM(MAKEARRAY(2,2,LAMBDA(r_1,c_1,r_1*c_1)))", "9"),
        ("=LET(f,LAMBDA(x,x+1),f(2))", "3"),
        // Named as the Table is, and still the name's own value.
        ("=LET(sales,3,sales*2)", "6"),
        ("=LET(sales,3,sales*2+COUNT(sales[amount]))", "1006"),
        ("=LET(n,COUNT(sales[amount]),n+1)", "1001"),
        ("=LET(n,SUMIFS(sales[amount],sales[region],\"none\"),n+1)", "1"),
    ];
    for (i, (formula, want)) in cases.iter().enumerate() {
        let row = 5 + i as u32;
        let id = format!("m{i}");
        // As the server does it: the whole change in one transaction.
        t.wb.mutate(Mutation { id: Some(&id), op: "sheet_set", actor: None, summary: "typed".into() }, None, |wb| {
            wb.set_sheet_cells(s, &[sheet_input(row, 2, formula)])?;
            Ok(serde_json::Value::Null)
        }).unwrap_or_else(|e| panic!("{formula}: {e:#}"));
        if !stale(&t, s).is_empty() { calculate(&mut t); }
        assert_eq!(shown(&t, s, row, 2), *want, "{formula}");
    }
    // Nor does any other name fail as one: it shows what is wrong in its cell.
    t.wb.mutate(Mutation { id: Some("last"), op: "sheet_set", actor: None, summary: "typed".into() }, None, |wb| {
        wb.set_sheet_cells(s, &[sheet_input(30, 2, "=nothing_called_so+1")])?;
        Ok(serde_json::Value::Null)
    }).unwrap();
    assert_eq!(shown(&t, s, 30, 2), "#NAME?");
}

/// A total over a Table on a hidden sheet, shown by a cell of a visible one. The same with the sheet
/// left visible, which passes. Hidden, the cell keeps the earlier total, also after the workbook is
/// opened again, until someone shows the sheet. Older than #321.
#[test]
fn issue_393_a_total_on_a_hidden_sheet_follows_its_table() {
    let mut seen = Vec::new();
    for hide in [false, true] {
        let (mut t, s) = report();
        t.wb.put_off_results(None);
        let calc = t.wb.with_sheets(|x| x.create("Calc")).unwrap().index;
        set(&mut t, calc, &[(0, 0, "=SUM(sales[amount])")]);
        set(&mut t, s, &[(0, 0, "=Calc!A1")]);
        let mut steps = vec![("entered", shown(&t, s, 0, 0))];
        if hide {
            t.wb.with_sheets(|x| x.hide_sheet(calc)).unwrap();
            steps.push(("hidden", shown(&t, s, 0, 0)));
        }
        edit_record(&mut t, 0, "amount", "500");
        steps.push(("an amount became 500", shown(&t, s, 0, 0)));
        t.reopen();
        steps.push(("opened again", shown(&t, s, 0, 0)));
        if hide {
            t.wb.with_sheets(|x| x.unhide_sheet("Calc")).unwrap();
            steps.push(("shown again", shown(&t, s, 0, 0)));
        }
        edit_record(&mut t, 0, "amount", "600");
        steps.push(("an amount became 600", shown(&t, s, 0, 0)));
        seen.push(steps);
    }
    assert_eq!(seen[0], [("entered", "46995"), ("an amount became 500", "47495"), ("opened again", "47495"), ("an amount became 600", "47595")].map(|(a, b)| (a, b.to_string())));
    assert_eq!(seen[1], [("entered", "46995"), ("hidden", "46995"), ("an amount became 500", "47495"), ("opened again", "47495"), ("shown again", "47495"), ("an amount became 600", "47595")].map(|(a, b)| (a, b.to_string())));
}

/// What #321 rests on. A column that reads a waiting cell goes by its earlier result, which is what
/// `_rf_links` holds, until the new one is stored. The rows themselves say nothing: only the cell
/// is marked. Storing the result is a revision, so a read can tell that its rows were replaced.
#[test]
fn issue_321_rows_go_by_the_earlier_result_of_a_waiting_cell_until_it_is_stored() {
    let (mut t, s) = report();
    set(&mut t, s, &[(0, 1, "=MAX(sales[amount])"), (1, 1, "=B1+1")]);
    calculate(&mut t);
    t.wb.create_table_from_query("offers", "SELECT i AS id FROM range(1, 4) t(i)").unwrap();
    t.wb.add_formula_column_as("offers", "price", "=[@id]+Report!$B$1", FormulaLanguage::Sheet).unwrap();
    t.wb.add_formula_column_as("offers", "next", "=[@id]+Report!$B$2", FormulaLanguage::Sheet).unwrap();
    let view = t.wb.open_view(spec("offers")).unwrap().view_id;
    let prices = |t: &TempWb| {
        let r = t.wb.reader().unwrap();
        let block = r.fetch(view, 0, 10, 1, None).unwrap();
        (block.rows.iter().map(|r| [r[0].as_f64().unwrap(), r[1].as_f64().unwrap()]).collect::<Vec<_>>(), block.stale)
    };
    assert_eq!(prices(&t), (vec![[97.0, 98.0], [98.0, 99.0], [99.0, 100.0]], None));

    edit_record(&mut t, 0, "amount", "500");
    let edited = t.wb.revision().unwrap();
    assert_eq!(stale(&t, s), [(0, 1), (1, 1)], "the cell waits, and the one that reads it");
    assert_eq!(prices(&t), (vec![[97.0, 98.0], [98.0, 99.0], [99.0, 100.0]], None), "the rows are the earlier ones");

    calculate(&mut t);
    assert!(stale(&t, s).is_empty());
    assert_eq!(prices(&t), (vec![[501.0, 502.0], [502.0, 503.0], [503.0, 504.0]], None));
    let stored = t.wb.revision().unwrap();
    assert!(stored > edited, "storing it is a revision");
    assert_eq!(t.wb.changed_tables(stored).unwrap(), [("offers".to_string(), false)]);
}

/// #321: whether rows that were just read go by a cell that waits, by the columns they show and
/// what those follow, and whether the workbook moved meanwhile.
#[test]
fn issue_321_a_reader_tells_which_rows_go_by_a_waiting_cell() {
    let (mut t, s) = report();
    set(&mut t, s, &[(0, 1, "=MAX(sales[amount])"), (1, 1, "7"), (2, 1, "=B1+1")]);
    calculate(&mut t);
    t.wb.create_table_from_query("Offers", "SELECT i AS id FROM range(1, 4) t(i)").unwrap();
    for (name, formula) in [("fixed", "=[@id]+Report!$B$2"), ("Price", "=[@id]+Report!$B$1"), ("next", "=[@id]+Report!$B$3"), ("twice", "=[@price]*2")] {
        t.wb.add_formula_column_as("Offers", name, formula, FormulaLanguage::Sheet).unwrap();
    }
    t.wb.create_table_from_query("carts", "SELECT i AS id FROM range(1, 4) t(i)").unwrap();
    t.wb.add_formula_column_as("carts", "pays", "=XLOOKUP([@id],Offers[id],Offers[Price])", FormulaLanguage::Sheet).unwrap();
    t.wb.add_formula_column_as("carts", "flat", "=XLOOKUP([@id],Offers[id],Offers[fixed])", FormulaLanguage::Sheet).unwrap();
    let r = t.wb.reader().unwrap();
    let ask = |table: &str, columns: Option<&[&str]>, since: u64| r.cells_behind_rows(&[(table.into(), columns.map(|c| c.iter().map(|n| n.to_string()).collect()))], since).unwrap();
    use crate::CellsBehind::*;

    let rest = r.revision().unwrap();
    assert_eq!((ask("Offers", None, rest), ask("carts", None, rest), ask("sales", None, rest)), (AtRest, AtRest, AtRest));

    edit_record(&mut t, 0, "amount", "500");
    let waits = r.revision().unwrap();
    for (table, columns, want) in [
        ("Offers", None, Waiting),
        ("offers", Some(&["id", "price"][..]), Waiting),
        ("Offers", Some(&["next"][..]), Waiting),
        ("Offers", Some(&["twice"][..]), Waiting),
        ("Offers", Some(&["id", "fixed"][..]), AtRest),
        ("carts", Some(&["pays"][..]), Waiting),
        ("carts", Some(&["flat"][..]), AtRest),
        ("sales", None, AtRest),
    ] {
        assert_eq!(ask(table, columns, waits), want, "{table} {columns:?}");
    }

    // The change that stores the result takes the marks off the sheets first and commits later
    // (#309). The file still says that the cell waits.
    let slots = t.wb.waiting_tickets().into_iter().map(|(slot, _)| slot).collect();
    t.wb.sheets().set_waiting(Default::default());
    assert!(stale(&t, s).is_empty());
    assert_eq!((ask("Offers", Some(&["price"]), waits), ask("Offers", Some(&["next"]), waits), ask("Offers", Some(&["fixed"]), waits)), (Waiting, Waiting, AtRest));
    t.wb.sheets().set_waiting(slots);

    // Rows read while the cell waited, and the result stored before anybody asked. Before the
    // cell began to wait counts as well.
    calculate(&mut t);
    let done = r.revision().unwrap();
    assert!(done > waits);
    for since in [rest, waits] {
        assert_eq!((ask("Offers", Some(&["price"]), since), ask("carts", Some(&["pays"]), since)), (Moved, Moved));
        assert_eq!((ask("Offers", Some(&["id"]), since), ask("carts", Some(&["id"]), since), ask("sales", None, since)), (AtRest, AtRest, AtRest));
    }
    assert_eq!(ask("Offers", None, done), AtRest);
}

/// What asking costs in a workbook with many Tables and formulas (`--ignored --nocapture`).
#[test]
#[ignore = "prints times"]
fn issue_321_what_asking_costs() {
    let (mut t, s) = report();
    let mut cells: Vec<(u32, u32, String)> = vec![(0, 1, "=MAX(sales[amount])".into()), (1, 1, "7".into())];
    cells.extend((0..20_000u32).map(|i| (i, 3, format!("=$B$1+{i}"))));
    set(&mut t, s, &cells.iter().map(|(r, c, v)| (*r, *c, v.as_str())).collect::<Vec<_>>());
    calculate(&mut t);
    t.wb.create_table_from_query("offers", "SELECT i AS id FROM range(1000000) t(i)").unwrap();
    t.wb.add_formula_column_as("offers", "price", "=[@id]+Report!$B$1", FormulaLanguage::Sheet).unwrap();
    t.wb.add_formula_column_as("offers", "fixed", "=[@id]+Report!$B$2", FormulaLanguage::Sheet).unwrap();
    for i in 0..50 {
        t.wb.create_table_from_query(&format!("t{i}"), "SELECT i AS id FROM range(10) t(i)").unwrap();
        t.wb.add_formula_column_as(&format!("t{i}"), "x", "=[@id]*2", FormulaLanguage::Sheet).unwrap();
    }
    let r = t.wb.reader().unwrap();
    let time = |what: &str, table: &str, columns: Option<Vec<String>>| {
        let since = r.revision().unwrap();
        let mut took = Vec::new();
        let mut state = crate::CellsBehind::AtRest;
        for _ in 0..5 {
            let at = std::time::Instant::now();
            state = r.cells_behind_rows(&[(table.into(), columns.clone())], since).unwrap();
            took.push(at.elapsed().as_micros());
        }
        println!("{what}: {state:?}, microseconds {took:?}");
    };
    time("nothing waits, plain Table", "sales", None);
    time("nothing waits, Table that reads cells", "offers", None);
    edit_record(&mut t, 0, "amount", "500");
    time("a cell waits, plain Table", "sales", None);
    time("another cell waits", "offers", Some(vec!["fixed".into()]));
    time("a cell it reads waits", "offers", None);
    // One change, or each Table would go through all the others.
    let m = crate::workbook::Mutation { id: None, op: "many", actor: None, summary: "Many Tables".into() };
    let at = std::time::Instant::now();
    t.wb.mutate(m, None, |wb| {
        for i in 0..2_000 {
            wb.conn.execute_batch(&format!("CREATE TABLE main.many{i} (_rf_id BIGINT, _rf_ord BIGINT, id BIGINT);"))?;
        }
        Ok(serde_json::Value::Null)
    })
    .unwrap();
    println!("2,000 more Tables made in {:?}", at.elapsed());
    time("many Tables, plain one", "sales", None);
    time("many Tables, another cell waits", "offers", Some(vec!["fixed".into()]));
    time("many Tables, a cell it reads waits", "offers", None);
    let took = |f: &dyn Fn()| { let at = std::time::Instant::now(); f(); at.elapsed() };
    println!("many Tables: tables_read_by {:?}, the graph of all {:?}, nothing_waits {:?}", took(&|| { r.tables_read_by("offers").unwrap(); }), took(&|| { r.db().graph().unwrap(); }), took(&|| { r.nothing_waits().unwrap(); }));
}

/// `offers` with a column over a cell that waits after a change of an amount, and one over a
/// plain 7. Amount 0 becomes 500, and nothing is stored yet.
fn offers_that_wait() -> TempWb {
    let (mut t, s) = report();
    set(&mut t, s, &[(0, 1, "=MAX(sales[amount])"), (1, 1, "7")]);
    calculate(&mut t);
    t.wb.create_table_from_query("offers", "SELECT i AS id FROM range(1, 4) t(i)").unwrap();
    for (name, formula) in [("fixed", "=[@id]+Report!$B$2"), ("price", "=[@id]+Report!$B$1")] {
        t.wb.add_formula_column_as("offers", name, formula, FormulaLanguage::Sheet).unwrap();
    }
    edit_record(&mut t, 0, "amount", "500");
    t
}

/// Ask `r` about four reads in a thread of its own; `None` where no answer came within 5 seconds.
/// The first that gets none keeps the later ones waiting.
fn ask_elsewhere(r: Reader) -> Vec<(&'static str, Option<crate::CellsBehind>)> {
    const ASKED: [(&str, &str); 4] = [("sales", "amount"), ("offers", "id"), ("offers", "fixed"), ("offers", "price")];
    let (tell, told) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let since = r.revision().unwrap();
        for (table, column) in ASKED {
            let _ = tell.send(r.cells_behind_rows(&[(table.into(), Some(vec![column.into()]))], since).unwrap());
        }
    });
    ASKED.iter().map(|(_, column)| (*column, told.recv_timeout(std::time::Duration::from_secs(5)).ok())).collect()
}

/// Rows that read no cell are final, and the others are not known to be. Nobody waits to say so.
fn answered_at_once(answers: &[(&str, Option<crate::CellsBehind>)]) {
    use crate::CellsBehind::*;
    assert_eq!(answers[..2], [("amount", Some(AtRest)), ("id", Some(AtRest))], "{answers:?}");
    assert!(answers[2..].iter().all(|(_, a)| matches!(a, Some(Waiting | Moved))), "None is no answer in time: {answers:?}");
}

/// #321: the change that stores results has changed the sheets and has not committed. A reader
/// that asks about rows is not kept waiting until it does.
#[test]
fn issue_321_asking_about_rows_does_not_wait_until_results_are_stored() {
    let mut t = offers_that_wait();
    let results = t.wb.reader().unwrap().waiting_results().unwrap().unwrap();
    let r = t.wb.reader().unwrap();
    let (tell, told) = std::sync::mpsc::channel();
    crate::faults::run_at("commit", move || tell.send(ask_elsewhere(r)).unwrap());
    assert!(t.wb.store_results(results).unwrap().revision.is_some());
    answered_at_once(&told.try_recv().expect("the change stopped before its commit"));
}

/// The writer holds the sheets themselves for as long as it calculates.
#[test]
fn issue_321_asking_about_rows_does_not_wait_for_the_sheets() {
    let t = offers_that_wait();
    let r = t.wb.reader().unwrap();
    let sheets = t.wb.sheets();
    let answers = ask_elsewhere(r);
    drop(sheets);
    answered_at_once(&answers);
}
