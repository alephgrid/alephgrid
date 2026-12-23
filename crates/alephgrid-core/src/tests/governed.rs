//! Track F of docs/GOVERNED_SCALE_PLAN.md in the engine: key figures before and after a
//! change, valuations over its diff, scratch reverts that never write, and what moved a
//! premise's tables.

use super::*;
use crate::changeset::{ChangeOp, NewChangeset};
use crate::figures::{FigureSource, RevertGroup, Valuation};

fn setup() -> TempWb {
    let mut t = TempWb::new();
    t.wb.create_table_from_query(
        "stock",
        "SELECT 'sku' || i AS sku, (10 + i)::INTEGER AS qty, (2.5 * (i + 1))::DOUBLE AS unit_cost, (100.0 + i)::DOUBLE AS price FROM range(20) r(i)",
    )
    .unwrap();
    t.wb.save_query(None, "Inventory value", crate::QueryKind::Query, "SELECT sum(qty * unit_cost) AS v FROM stock", &[]).unwrap();
    t
}

fn sql(s: &str) -> ChangeOp {
    ChangeOp::SqlChange { sql: s.into(), params: vec![] }
}

fn value_now(t: &TempWb) -> f64 {
    let r = t.wb.reader().unwrap();
    r.figure_values().unwrap()[0].value.unwrap()
}

#[test]
fn a_preview_measures_key_figures_before_and_after() {
    let mut t = setup();
    let f = t.wb.save_key_figure(None, "Inventory value", FigureSource::Query, "Inventory value", "", "$", "", "user:a").unwrap();
    let before = value_now(&t);
    let e = t.wb.preview_change_measured("agent:c1", &sql("UPDATE stock SET qty = qty + 10 WHERE sku = 'sku0'"), 10, &[]).unwrap();
    let impact = e.figures.iter().find(|i| i.figure == f.id).unwrap();
    assert_eq!(impact.before, Some(before));
    assert_eq!(impact.delta(), Some(25.0), "10 more at 2.50");
    // Nothing was written.
    assert_eq!(value_now(&t), before);
    // The digest is the plain preview's: figures are outside it.
    let plain = t.wb.preview_change("agent:c1", &sql("UPDATE stock SET qty = qty + 10 WHERE sku = 'sku0'"), 10).unwrap();
    assert_eq!(plain.digest, e.digest);
}

#[test]
fn key_figures_are_checked_when_pinned() {
    let mut t = setup();
    assert!(t.wb.save_key_figure(None, "Nothing", FigureSource::Query, "no such query", "", "", "", "user:a").is_err());
    t.wb.save_query(None, "Names", crate::QueryKind::Query, "SELECT sku FROM stock", &[]).unwrap();
    assert!(t.wb.save_key_figure(None, "Text", FigureSource::Query, "Names", "", "", "", "user:a").is_err(), "a figure is a number");
    assert!(t.wb.save_key_figure(None, "Cell", FigureSource::Cell, "", "B4", "", "", "user:a").is_err(), "a cell names its sheet");
    t.wb.save_key_figure(None, "Inventory value", FigureSource::Query, "Inventory value", "", "$", "", "user:a").unwrap();
    assert!(t.wb.save_key_figure(None, "inventory VALUE", FigureSource::Query, "Inventory value", "", "", "", "user:a").is_err(), "names are unique");
    // Figures survive a reopen (they live in the workbook).
    t.reopen();
    assert_eq!(t.wb.key_figures().unwrap().len(), 1);
}

#[test]
fn valuations_see_exactly_the_diff() {
    let mut t = setup();
    let total = Valuation { id: "b1".into(), table: "stock".into(), expr: "sum((coalesce(new.qty, 0) - coalesce(old.qty, 0)) * coalesce(new.unit_cost, old.unit_cost))".into(), key: None };
    let per_key = Valuation { id: "b2".into(), table: "stock".into(), expr: "new.price / old.price - 1".into(), key: Some("sku".into()) };
    let other = Valuation { id: "b3".into(), table: "elsewhere".into(), expr: "sum(1)".into(), key: None };
    let e = t
        .wb
        .preview_change_measured("agent:c1", &sql("UPDATE stock SET qty = qty + 4, price = price * 0.96 WHERE sku IN ('sku0', 'sku1')"), 10, &[total.clone(), per_key.clone(), other])
        .unwrap();
    let v = |id: &str| e.valuations.iter().find(|v| v.id == id).unwrap().clone();
    assert_eq!(v("b1").amount, Some(4.0 * 2.5 + 4.0 * 5.0));
    let k = v("b2");
    assert_eq!(k.keys_total, 2);
    assert!(k.keys.iter().all(|x| (x.amount + 0.04).abs() < 1e-9), "{:?}", k.keys);
    assert_eq!(v("b3").amount, Some(0.0), "a table the change does not touch values at 0");
    // Inserted rows have no old side; deleted rows no new side.
    let e = t.wb.preview_change_measured("agent:c1", &sql("INSERT INTO stock VALUES ('new', 3, 10.0, 1.0)"), 10, std::slice::from_ref(&total)).unwrap();
    assert_eq!(e.valuations[0].amount, Some(30.0));
    let e = t.wb.preview_change_measured("agent:c1", &sql("DELETE FROM stock WHERE sku = 'sku2'"), 10, &[total]).unwrap();
    assert_eq!(e.valuations[0].amount, Some(-(12.0 * 7.5)));
}

#[test]
fn valuation_expressions_are_checked_before_saving() {
    let t = setup();
    let r = t.wb.reader().unwrap();
    let v = |expr: &str, key: Option<&str>| Valuation { id: "x".into(), table: "stock".into(), expr: expr.into(), key: key.map(str::to_string) };
    r.check_valuation(&v("sum(new.qty)", None)).unwrap();
    r.check_valuation(&v("new.price / old.price - 1", Some("sku"))).unwrap();
    assert!(r.check_valuation(&v("new.qty", None)).is_err(), "without a key, an aggregate");
    assert!(r.check_valuation(&v("sum(new.qty)) AS v FROM stock --", None)).is_err());
    assert!(r.check_valuation(&v("sum(new.nope)", None)).is_err());
    assert!(r.check_valuation(&v("sum(new.qty)", Some("nope"))).is_err());
    assert!(r.check_valuation(&Valuation { table: "nope".into(), ..v("sum(1)", None) }).is_err());
}

#[test]
fn scratch_reverts_never_write() {
    let mut t = setup();
    t.wb.save_key_figure(None, "Inventory value", FigureSource::Query, "Inventory value", "", "$", "", "user:a").unwrap();
    let start = value_now(&t);
    let r1 = t.wb.acting_as("user:a", |wb| wb.sql_change("UPDATE stock SET qty = qty + 100 WHERE sku = 'sku0'", &[])).unwrap();
    let _ = r1;
    let rev1 = t.wb.revision().unwrap();
    t.wb.acting_as("user:b", |wb| wb.sql_change("UPDATE stock SET qty = qty + 1 WHERE sku = 'sku1'", &[])).unwrap();
    let rev2 = t.wb.revision().unwrap();
    let now = value_now(&t);
    let figures = t.wb.key_figures().unwrap();
    let groups = vec![
        RevertGroup { label: "all".into(), revisions: vec![rev2, rev1] },
        RevertGroup { label: "a".into(), revisions: vec![rev1] },
    ];
    let out = t.wb.figures_without(&figures, &groups, std::time::Duration::from_secs(30)).unwrap();
    assert_eq!(out[0].values[0].value, Some(start));
    assert_eq!(out[1].values[0].value, Some(now - 250.0));
    assert!(out.iter().all(|g| g.refused.is_empty()));
    // Nothing was written: the revision and the figure are as they were.
    assert_eq!(t.wb.revision().unwrap(), rev2);
    assert_eq!(value_now(&t), now);
    let changes = t.wb.changes_since(0, 100).unwrap();
    assert!(changes.iter().any(|c| c.revision == rev1 && c.reversible && c.actor.as_deref() == Some("user:a")));
}

#[test]
fn table_changes_name_what_moved_a_premise() {
    let mut t = setup();
    let read_at = t.wb.revision().unwrap();
    let op = sql("UPDATE stock SET price = price + 1 WHERE sku = 'sku3'");
    let effect = t.wb.preview_change("agent:c1", &op, 10).unwrap();
    let cs = t
        .wb
        .create_changeset(NewChangeset { op: &op, title: "Raise sku3", rationale: "", proposer: "agent:c1", run: None, taint: &[], supersedes: None, operation_id: None }, &effect)
        .unwrap();
    t.wb.apply_changeset(&cs.id, "user:a").unwrap().unwrap();
    let r = t.wb.reader().unwrap();
    let changes = r.table_changes(&["STOCK".into()], read_at, 5).unwrap();
    assert_eq!(changes.first().and_then(|c| c.changeset.clone()), Some(cs.id.clone()));
    assert_eq!(changes.first().and_then(|c| c.title.clone()), Some("Raise sku3".into()));
    assert!(r.table_changes(&["stock".into()], r.revision().unwrap(), 5).unwrap().is_empty());
    // Premises are stored with the changeset's effect, outside its digest.
    let p = crate::Premise {
        id: "p1".into(), tool: "run_query".into(), what: "SELECT 1".into(), tables: vec![], columns: vec![], revision: read_at, rows: 1, coarse: false,
        digest: "d".into(), label: crate::Label::Internal, masking: String::new(), tolerance: None, sealed: None, request: serde_json::Value::Null, at_ms: 0, check: None,
    };
    t.wb.set_changeset_premises(&cs.id, &[p]).unwrap();
    let back = t.wb.changeset(&cs.id).unwrap().unwrap();
    assert_eq!(back.effect.premises.len(), 1);
    assert_eq!(back.effect.digest, effect.digest);
}
