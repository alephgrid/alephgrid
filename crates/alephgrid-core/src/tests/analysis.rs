use super::*;
use serde_json::json;
fn fixture() -> TempWb {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("sales","SELECT * FROM (VALUES (1,'north',10.00::DECIMAL(12,2)),(1,'north',20.00),(2,'south',30.00),(3,NULL,NULL),(NULL,'south',5.00)) t(id,region,amount)").unwrap();
    t.wb.create_table_from_query("people", "SELECT * FROM (VALUES (1,'Ada'),(1,'Grace'),(2,'Lin'),(NULL,'Null person')) t(id,name)")
        .unwrap();
    t
}
fn replace_in(table: &str, column: &str, find: &str, replacement: &str) -> ReplaceSpec {
    ReplaceSpec { table: table.into(), column: Some(column.into()), find: find.into(), replacement: replacement.into(), ..Default::default() }
}
fn summary() -> AnalysisSpec {
    AnalysisSpec::Summary {
        table: "sales".into(),
        groups: vec!["region".into()],
        aggregate: Aggregate::Sum,
        value: Some("amount".into()),
        pivot: None,
    }
}
#[test]
fn summary_pivot_profile_and_join_have_independent_oracles() {
    let t = fixture();
    let r = t.wb.analyze(&summary()).unwrap();
    assert_eq!(
        r.result.rows,
        vec![vec![json!("north"), json!("30.00")], vec![json!("south"), json!("35.00")], vec![json!(null), json!(null)]]
    );
    let pivot = AnalysisSpec::Summary {
        table: "sales".into(),
        groups: vec![],
        aggregate: Aggregate::Count,
        value: None,
        pivot: Some(Pivot { column: "region".into(), values: vec![Some("north".into()), Some("south".into()), None] }),
    };
    assert_eq!(t.wb.analyze(&pivot).unwrap().result.rows, vec![vec![json!(2), json!(2), json!(1)]]);
    let profile = AnalysisSpec::Profile { table: "sales".into(), columns: vec!["id".into()] };
    assert_eq!(
        t.wb.analyze(&profile).unwrap().result.rows,
        vec![vec![json!("id"), json!("INTEGER"), json!(5), json!(1), json!(3), json!(1)]]
    );
    for (join, count) in [(JoinKind::Inner, 5), (JoinKind::Left, 7)] {
        let spec = AnalysisSpec::Join { left: "sales".into(), right: "people".into(), left_key: "id".into(), right_key: "id".into(), join };
        let r = t.wb.analyze(&spec).unwrap();
        assert_eq!(r.result.rows.len(), count);
        assert_eq!(r.diagnostics.unwrap().rows[0], vec![json!(1), json!(1), json!(count)]);
    }
}
#[test]
fn saved_analysis_refreshes_and_snapshot_is_bounded() {
    let mut t = fixture();
    let a = t.wb.save_analysis(None, "By region", summary(), true).unwrap();
    t.reopen();
    assert_eq!(t.wb.analyses().unwrap()[0].id, a.id);
    t.wb.sql_change("UPDATE sales SET amount=40 WHERE id=2", &[]).unwrap();
    let r = t.wb.analyze(&t.wb.analyses().unwrap()[0].spec).unwrap();
    assert_eq!(r.result.rows[1][1], json!("45.00"));
    t.wb.materialize_analysis("summary", &a.spec).unwrap();
    assert_eq!(scalar(&t.wb, "SELECT count(*) FROM summary"), json!(3));
    t.wb.create_table_from_query("big", "SELECT i FROM range(11000) t(i)").unwrap();
    let spec =
        AnalysisSpec::Summary { table: "big".into(), groups: vec!["i".into()], aggregate: Aggregate::Count, value: None, pivot: None };
    let r = t.wb.analyze(&spec).unwrap().result;
    assert_eq!(r.rows.len(), OUTPUT_ROWS);
    assert!(r.truncated);
    assert!(t.wb.materialize_analysis("too_big", &spec).is_err());
    assert!(!t.wb.list_tables().unwrap().iter().any(|t| t.name == "too_big"));
    t.wb.delete_analysis(&a.id).unwrap();
    assert!(t.wb.analyses().unwrap().is_empty());
}
#[test]
fn replace_preview_apply_undo_restart_and_conflicts() {
    let mut t = fixture();
    let spec = replace_in("sales", "region", "north", "east'\n");
    let p = t.wb.replace_preview(&spec).unwrap();
    assert_eq!(p.matches, 2);
    assert_eq!(p.sample.rows[0], vec![json!("north"), json!("east'\n"), json!("region")]);
    assert_eq!(p.sample.revision, t.wb.revision().unwrap());
    let applied = t.wb.replace_apply(&spec, p.sample.revision).unwrap();
    t.reopen();
    assert_eq!(scalar(&t.wb, "SELECT count(*) FROM sales WHERE region='north'"), json!(0));
    t.wb.replace_undo(applied.undo_revision).unwrap();
    assert_eq!(scalar(&t.wb, "SELECT count(*) FROM sales WHERE region='north'"), json!(2));
    assert!(t.wb.replace_apply(&spec, p.sample.revision).is_err());
    let p = t.wb.replace_preview(&spec).unwrap();
    let applied = t.wb.replace_apply(&spec, p.sample.revision).unwrap();
    t.wb.sql_change("UPDATE sales SET region='new' WHERE id=1", &[]).unwrap();
    assert!(t.wb.replace_undo(applied.undo_revision).is_err());
    assert_eq!(scalar(&t.wb, "SELECT min(region) FROM sales WHERE id=1"), json!("new"));
}
#[test]
fn validation_and_faults_leave_state_unchanged() {
    let mut t = fixture();
    let invalid = AnalysisSpec::Join {
        left: "sales".into(),
        right: "people".into(),
        left_key: "amount".into(),
        right_key: "id".into(),
        join: JoinKind::Inner,
    };
    assert!(t.wb.analyze(&invalid).is_err());
    let internal = AnalysisSpec::Profile { table: "_rf_meta".into(), columns: vec!["value".into()] };
    assert!(t.wb.analyze(&internal).is_err());
    let malicious = AnalysisSpec::Summary {
        table: "sales; DROP TABLE sales".into(),
        groups: vec![],
        aggregate: Aggregate::Count,
        value: None,
        pivot: None,
    };
    assert!(t.wb.analyze(&malicious).is_err());
    let spec = replace_in("sales", "region", "north", "east");
    for point in ["history", "commit"] {
        let p = t.wb.replace_preview(&spec).unwrap();
        let before = fingerprint(&t.wb);
        faults::fail_next(point);
        assert!(t.wb.replace_apply(&spec, p.sample.revision).is_err());
        assert_eq!(before, fingerprint(&t.wb));
    }
}
#[test]
fn presentation_persists_and_bounds_are_enforced() {
    let mut t = fixture();
    let p = Presentation {
        hidden: vec!["id".into()],
        frozen: 1,
        formats: std::collections::BTreeMap::from([(
            "amount".into(),
            DisplayFormat { kind: DisplayKind::Number, decimals: 2, locale: "de-DE".into(), timezone: "UTC".into(), plain: false, symbol: None },
        )]),
        rules: vec![ColorRule { column: "amount".into(), condition: Condition::Greater, value: 20.0, color: "green".into() }],
        ..Default::default()
    };
    t.wb.save_presentation("sales", p.clone()).unwrap();
    // A currency is a format with a symbol, for display only.
    let money = |symbol: Option<&str>, column: &str| {
        let mut p = p.clone();
        let f = DisplayFormat { kind: DisplayKind::Currency, symbol: symbol.map(Into::into), ..p.formats["amount"].clone() };
        p.formats = std::collections::BTreeMap::from([(column.into(), f)]);
        p
    };
    for symbol in [None, Some("€"), Some("CHF"), Some("₹"), Some("$")] {
        t.wb.save_presentation("sales", money(symbol, "amount")).unwrap();
    }
    for symbol in ["", "12", "-", "a b", "<b>", "toolong"] {
        assert!(t.wb.save_presentation("sales", money(Some(symbol), "amount")).is_err(), "{symbol:?}");
    }
    t.reopen();
    assert_eq!(t.wb.presentation("sales").unwrap().formats["amount"].symbol.as_deref(), Some("$"));
    assert_eq!(t.wb.presentation("sales").unwrap().frozen, 1);
    let mut p = t.wb.presentation("sales").unwrap();
    p.frozen = 9;
    assert!(t.wb.save_presentation("sales", p).is_err());
    let mut p = t.wb.presentation("sales").unwrap();
    p.rules[0].color = "url(hostile)".into();
    assert!(t.wb.save_presentation("sales", p).is_err());
}

#[test]
fn empty_sources_skew_and_quoted_identifiers() {
    let mut t = fixture();
    t.wb.rename_table("sales", "l").unwrap();
    t.wb.rename_table("people", "r").unwrap();
    let spec =
        AnalysisSpec::Join { left: "l".into(), right: "r".into(), left_key: "id".into(), right_key: "id".into(), join: JoinKind::Left };
    assert_eq!(t.wb.analyze(&spec).unwrap().result.rows.len(), 7);
    t.wb.create_table_from_query("odd name", "SELECT 'x' AS \"a\"\"b\", 3 AS n WHERE false").unwrap();
    let empty = AnalysisSpec::Summary { table: "odd_name".into(), groups: vec![], aggregate: Aggregate::Count, value: None, pivot: None };
    assert_eq!(t.wb.analyze(&empty).unwrap().result.rows, vec![vec![json!(0)]]);
    let p = AnalysisSpec::Profile { table: "odd_name".into(), columns: vec!["a\"b".into()] };
    assert_eq!(t.wb.analyze(&p).unwrap().result.rows[0][2], json!(0));
    t.wb.create_table_from_query("skew", "SELECT 1 AS id FROM range(1000)").unwrap();
    let join = AnalysisSpec::Join {
        left: "skew".into(),
        right: "skew".into(),
        left_key: "id".into(),
        right_key: "id".into(),
        join: JoinKind::Inner,
    };
    let result = t.wb.analyze(&join).unwrap();
    assert_eq!(result.diagnostics.unwrap().rows[0][2], json!(1000000));
    assert_eq!(result.result.rows.len(), 500);
    assert!(result.result.truncated);
}
#[test]
fn replacement_limits_and_undo_failure_are_atomic() {
    let mut t = fixture();
    t.wb.create_table_from_query("many", "SELECT 'aaa' AS s FROM range(10001)").unwrap();
    let s = replace_in("many", "s", "a", "x");
    // Once refused above 10,000 matches.
    let done = t.wb.replace_apply(&s, t.wb.revision().unwrap()).unwrap();
    assert_eq!((done.rows, done.cells), (10_001, 10_001));
    assert_eq!(scalar(&t.wb, "SELECT count(*) FROM many WHERE s = 'xxx'"), json!(10_001));
    t.wb.replace_undo(done.undo_revision).unwrap();
    assert_eq!(scalar(&t.wb, "SELECT count(*) FROM many WHERE s = 'aaa'"), json!(10_001));
    t.wb.create_table_from_query("more", "SELECT 'a' AS s FROM range(1000001)").unwrap();
    let all = replace_in("more", "s", "a", "x");
    let revision = t.wb.revision().unwrap();
    let e = t.wb.replace_apply(&all, revision).unwrap_err().to_string();
    assert!(e.contains("1,000,001 records") && e.contains("1,000,000"), "{e}");
    assert_eq!((t.wb.revision().unwrap(), scalar(&t.wb, "SELECT count(*) FROM more WHERE s = 'a'")), (revision, json!(1_000_001)));
    t.wb.create_table_from_query("expansion", "SELECT repeat('a',2000) AS s").unwrap();
    let s = replace_in("expansion", "s", "a", &"x".repeat(4096));
    assert!(t.wb.replace_apply(&s, t.wb.revision().unwrap()).unwrap_err().to_string().contains("4 MiB"));
    let s = replace_in("sales", "region", "north", "east");
    let applied = t.wb.replace_apply(&s, t.wb.revision().unwrap()).unwrap();
    let before = fingerprint(&t.wb);
    faults::fail_next("commit");
    assert!(t.wb.replace_undo(applied.undo_revision).is_err());
    assert_eq!(before, fingerprint(&t.wb));
    t.wb.replace_undo(applied.undo_revision).unwrap();
}
#[test]
fn schema_drift_is_explicit_and_presentation_keeps_a_visible_column() {
    let mut t = fixture();
    let a = t.wb.save_analysis(None, "Summary", summary(), true).unwrap();
    let b = t.wb.save_analysis(None, "Second", summary(), false).unwrap();
    t.wb.delete_analysis(&b.id).unwrap();
    let c = t.wb.save_analysis(None, "Third", summary(), false).unwrap();
    assert_ne!(b.id, c.id);
    t.wb.save_presentation("sales", Presentation { hidden: vec!["id".into(), "region".into()], ..Default::default() }).unwrap();
    t.wb.drop_column("sales", "amount").unwrap();
    assert!(t.wb.presentation("sales").unwrap().hidden.is_empty());
    assert!(t.wb.analyze(&a.spec).unwrap_err().to_string().contains("unknown column"));
}

#[test]
fn different_values_are_counted_once_in_summaries_and_reports() {
    let t = fixture();
    let spec = AnalysisSpec::Summary { table: "sales".into(), groups: vec!["region".into()], aggregate: Aggregate::CountDistinct, value: Some("id".into()), pivot: None };
    let mut rows = t.wb.analyze(&spec).unwrap().result.rows;
    rows.sort_by_key(|r| r[0].to_string());
    // north: 1, 1; south: 2 and no value; no region: 3.
    assert_eq!(rows, vec![vec![json!("north"), json!(1)], vec![json!("south"), json!(1)], vec![json!(null), json!(1)]]);
    let AnalysisSpec::Summary { table, aggregate, value, .. } = spec else { unreachable!() };
    let pivot = Some(Pivot { column: "region".into(), values: vec![Some("north".into()), Some("south".into())] });
    let wide = AnalysisSpec::Summary { table: table.clone(), groups: vec![], aggregate, value: Some("amount".into()), pivot };
    assert_eq!(t.wb.analyze(&wide).unwrap().result.rows, vec![vec![json!(2), json!(2)]]);
    let measures = vec![crate::reports::Measure { aggregate, value, name: "ids".into() }];
    let report = AnalysisSpec::Report { table, groups: vec![], measures, calculated: vec![], totals: false, filters: vec![], pivot: None };
    // Reports end with `row_kind`.
    assert_eq!(t.wb.analyze(&report).unwrap().result.rows, vec![vec![json!(3), json!("total")]]);
    assert_eq!(serde_json::to_value(Aggregate::CountDistinct).unwrap(), json!("count_distinct"));
}
/// The columns that cannot be written are named with the reason, and a selection of a sorted
/// view is the records it shows there.
#[test]
fn a_replacement_covers_columns_and_a_selection() {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("t", "SELECT * FROM (VALUES (1,'ab','xa',DATE '2024-01-01',true),(2,'b','a',NULL,false),(3,'aa','a',NULL,NULL),(4,NULL,'b',NULL,NULL)) v(n,p,q,d,f)").unwrap();
    t.wb.add_formula_column("t", "up", "upper(p)").unwrap();
    let everywhere = ReplaceSpec { table: "t".into(), find: "a".into(), replacement: "z".into(), ..Default::default() };
    let p = t.wb.replace_preview(&everywhere).unwrap();
    assert_eq!(p.matches, 5);
    let skipped: Vec<(&str, &str)> = p.skipped.iter().map(|s| (s.column.as_str(), s.reason.as_str())).collect();
    assert_eq!(skipped, [
        ("n", "It holds numbers, and only text is replaced."),
        ("d", "It holds dates or times, and only text is replaced."),
        ("f", "It holds TRUE and FALSE, and only text is replaced."),
        ("up", "It is calculated: change its formula instead."),
    ]);
    // In the order of the records, a cell a row.
    assert_eq!(p.sample.rows[..3], [
        vec![json!("ab"), json!("zb"), json!("p")], vec![json!("xa"), json!("xz"), json!("q")], vec![json!("a"), json!("z"), json!("q")],
    ]);
    // Largest n first: rows 1 and 2 of the view are records 3 and 2.
    let mut sorted = spec("t");
    sorted.sort = vec![SortKey { column: "n".into(), desc: true }];
    let view = t.wb.open_view(sorted).unwrap().view_id;
    let selected = ReplaceSpec { rows: Some(ReplaceRows { view_id: view, start: 1, count: 2 }), columns: Some(vec!["n".into(), "q".into()]), ..everywhere.clone() };
    let p = t.wb.replace_preview(&selected).unwrap();
    assert_eq!((p.matches, p.skipped.len()), (2, 1));
    let done = t.wb.replace_apply(&selected, p.sample.revision).unwrap();
    assert_eq!((done.rows, done.cells, done.skipped), (2, 2, p.skipped));
    let texts = "SELECT string_agg(coalesce(p, '-') || '/' || q, ' ' ORDER BY n) FROM t";
    assert_eq!(scalar(&t.wb, texts), json!("ab/xa b/z aa/z -/b"));
    t.wb.replace_undo(done.undo_revision).unwrap();
    // Every column: two cells of one record are one record changed.
    let done = t.wb.replace_apply(&everywhere, t.wb.revision().unwrap()).unwrap();
    assert_eq!((done.rows, done.cells), (3, 5));
    assert_eq!(scalar(&t.wb, texts), json!("zb/xz b/z zz/z -/b"));
    // Columns that cannot be written, named: refused with the reason, nothing changed.
    let revision = t.wb.revision().unwrap();
    for s in [ReplaceSpec { column: Some("n".into()), ..everywhere.clone() }, ReplaceSpec { columns: Some(vec!["n".into()]), ..everywhere.clone() }] {
        let e = t.wb.replace_apply(&s, revision).unwrap_err().to_string();
        assert!(e.contains("It holds numbers"), "{e}");
    }
    for s in [
        ReplaceSpec { column: Some("p".into()), columns: Some(vec!["q".into()]), ..everywhere.clone() },
        ReplaceSpec { table: "_rf_meta".into(), ..everywhere.clone() },
        ReplaceSpec { rows: Some(ReplaceRows { view_id: 9_999, start: 0, count: 1 }), ..everywhere.clone() },
    ] {
        assert!(t.wb.replace_preview(&s).is_err() && t.wb.replace_apply(&s, revision).is_err(), "{s:?}");
    }
    assert_eq!(t.wb.revision().unwrap(), revision);
}

/// With and without capital letters, a preview counts what Find counts and what is then changed.
#[test]
fn a_replacement_can_ignore_capital_letters() {
    let mut t = TempWb::new();
    t.wb.create_table_from_query("t", "SELECT * FROM (VALUES (1,'Lamp a.b'),(2,'desk LAMP lamp'),(3,'A.B'),(4,'axb'),(5,NULL)) v(n,p)").unwrap();
    let view = t.wb.open_view(spec("t")).unwrap().view_id;
    let texts = "SELECT string_agg(p, '|' ORDER BY n) FROM t";
    let mut run = |find: &str, replacement: &str, match_case: Option<bool>| {
        let s = ReplaceSpec { table: "t".into(), column: Some("p".into()), find: find.into(), replacement: replacement.into(), match_case, ..Default::default() };
        let p = t.wb.replace_preview(&s).unwrap();
        let found = t.wb.find_in_view(view, find, match_case.unwrap_or(true), 0, false, true, &FindWithin::default()).unwrap();
        assert_eq!(found.matches, Some(p.matches));
        let done = t.wb.replace_apply(&s, p.sample.revision).unwrap();
        assert_eq!(done.cells, p.matches);
        let out = scalar(&t.wb, texts);
        t.wb.replace_undo(done.undo_revision).unwrap();
        (p.matches, out)
    };
    assert_eq!(run("lamp", "x", Some(false)), (2, json!("x a.b|desk x x|A.B|axb")));
    assert_eq!(run("lamp", "x", None), (1, json!("Lamp a.b|desk LAMP x|A.B|axb")));
    // Neither the text nor the replacement is a pattern.
    assert_eq!(run("a.b", r"\0$1\", Some(false)), (2, json!(r"Lamp \0$1\|desk LAMP lamp|\0$1\|axb")));
}
