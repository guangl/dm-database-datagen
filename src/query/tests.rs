use super::*;

fn names(analysis: &Analysis) -> Vec<String> {
    analysis
        .tables
        .iter()
        .map(|t| format!("{}.{}", t.schema, t.name))
        .collect()
}

#[test]
fn nested_ctes_and_quoted_names() {
    let a = analyze(
        r#"
        WITH q AS (SELECT * FROM archive."Orders"),
             later AS (SELECT * FROM q JOIN items i ON q.id=i.id)
        SELECT * FROM later WHERE EXISTS (
            WITH items AS (SELECT * FROM inventory) SELECT 1 FROM items
        ) UNION ALL SELECT * FROM "Other"."q" "#,
        "Sales",
    )
    .unwrap();
    assert_eq!(
        names(&a),
        [
            "ARCHIVE.Orders",
            "Other.q",
            "Sales.INVENTORY",
            "Sales.ITEMS"
        ]
    );
}

#[test]
fn recursive_cte_is_not_a_table_and_earlier_siblings_keep_scope() {
    let a = analyze(
        "WITH a AS (SELECT * FROM b), b(n) AS
        (SELECT x FROM t UNION ALL SELECT n+1 FROM b WHERE n<5)
        SELECT * FROM a JOIN b ON a.x=b.n",
        "S",
    )
    .unwrap();
    assert_eq!(names(&a), ["S.B", "S.T"]);
}

#[test]
fn projection_order_by_and_from_subqueries_are_visited() {
    let a = analyze(
        "SELECT (SELECT max(x) FROM a) FROM (SELECT * FROM b) v
        WHERE EXISTS (SELECT 1 FROM c) ORDER BY (SELECT min(x) FROM d)",
        "S",
    )
    .unwrap();
    assert_eq!(names(&a), ["S.A", "S.B", "S.C", "S.D"]);
}

#[test]
fn extracts_only_resolved_filter_values_and_equijoins() {
    let a = analyze(
        "SELECT 1 FROM sales s JOIN detail d ON s.id=d.order_id
        WHERE s.label IN ('O''Brien','ok') AND -2=d.amount AND ambiguous=17
        AND NOT (s.label='gone')",
        "S",
    )
    .unwrap();
    assert_eq!(a.equalities.len(), 1);
    let (a_col, b_col) = &a.equalities[0];
    assert_eq!(
        (a_col.table.name.as_str(), a_col.column.as_str()),
        ("DETAIL", "ORDER_ID")
    );
    assert_eq!(
        (b_col.table.name.as_str(), b_col.column.as_str()),
        ("SALES", "ID")
    );
    let hints: Vec<_> = a
        .literals
        .iter()
        .map(|(c, v)| (c.column.as_str(), v.as_str()))
        .collect();
    assert_eq!(
        hints,
        [("AMOUNT", "-2"), ("LABEL", "O'Brien"), ("LABEL", "ok")]
    );
}

#[test]
fn locates_relations_and_using_keys_inside_a_parenthesized_join() {
    let a = analyze(
        "SELECT * FROM (a JOIN b USING (id, seq)) v JOIN c ON v.id=c.id",
        "S",
    )
    .unwrap();
    assert_eq!(names(&a), ["S.A", "S.B", "S.C"]);
    assert_eq!(a.equalities.len(), 2);
    for (left, right) in a.equalities {
        assert_eq!(left.table.name, "A");
        assert_eq!(right.table.name, "B");
        assert_eq!(left.column, right.column);
    }
}

#[test]
fn outer_join_shorthand_preserves_quoted_keys_and_typed_literals() {
    for join in ["LEFT JOIN", "RIGHT JOIN"] {
        let sql = format!(
            r#"SELECT * FROM a {join} b USING ("itemId")
               WHERE a.created = DATE '2024-01-02'"#
        );
        let analysis = analyze(&sql, "S").unwrap();
        let [(left, right)] = analysis.equalities.as_slice() else {
            panic!("expected one equality for {join}");
        };
        assert_eq!(left.column, "itemId");
        assert_eq!(right.column, "itemId");
        let [(col, value)] = analysis.literals.as_slice() else {
            panic!("expected one date literal for {join}");
        };
        assert_eq!(col.column, "CREATED");
        assert_eq!(value, "2024-01-02");
    }
}

#[test]
fn preserves_hints_and_unicode_sql_without_terminator() {
    let sql = "SELECT /*+ INDEX(客户 IX客户) */ 'x;y'\r\n FROM 客户";
    let a = analyze(&format!("{sql}; -- 尾注 ;"), "S").unwrap();
    assert_eq!(a.sql, sql);
}

#[test]
fn rejects_non_queries_and_unsupported_inputs_before_explain() {
    for sql in [
        "SELECT * FROM t; DELETE FROM t",
        "DELETE FROM t",
        "SELECT * INTO copy FROM t",
        "SELECT * FROM (SELECT * INTO copy FROM t) v",
        "SELECT * FROM t FOR UPDATE",
        "SELECT * FROM t WHERE EXISTS (SELECT 1 FROM q FOR UPDATE)",
        "SELECT * FROM t WHERE id=?",
        "SELECT * FROM t@other",
        "SELECT * FROM t()",
        "SELECT * FROM a JOIN b USING (a.id)",
        "SELECT * FROM a JOIN b USING (id) AS keys",
        "SELECT * FROM s.x.t",
        "SELECT 1",
        "WITH a AS (SELECT * FROM t) DELETE FROM t",
    ] {
        assert!(analyze(sql, "S").is_err(), "accepted {sql}");
    }
}

#[test]
fn nested_qualified_predicates_and_join_alias_visibility() {
    let a=analyze("SELECT * FROM (APP.T CROSS JOIN APP.U) WHERE ((APP.T.X) = 3 AND APP.T.Z=APP.T.Z) OR (APP.U.Y IN (1,2))","APP").unwrap();
    assert_eq!(a.literals.len(), 3);
    assert!(a.equalities.is_empty());
    let a = analyze(
        "SELECT * FROM APP.T t(x) NATURAL JOIN APP.U WHERE APP.T.X=2",
        "APP",
    )
    .unwrap();
    assert!(a.literals.is_empty());
    assert!(analyze("SELECT * FROM T /*!bad*/", "APP").is_err());
}

#[test]
fn parentheses_preserve_value_hints_but_expressions_are_not_evaluated() {
    let wrapped = analyze(
        "SELECT * FROM t WHERE ((id))=(42) AND n IN (('a'), ('b')) AND x=-(2) AND y=(2+1)",
        "S",
    )
    .unwrap();
    let plain = analyze(
        "SELECT * FROM t WHERE id=42 AND n IN ('a', 'b') AND x=-2",
        "S",
    )
    .unwrap();
    assert_eq!(wrapped.literals, plain.literals);
    assert_eq!(wrapped.literals.len(), 4);
}
