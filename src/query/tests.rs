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
    let a = analyze(
        "SELECT * FROM (APP.T CROSS JOIN APP.U)
         WHERE ((APP.T.X) = 3 AND APP.T.Z=APP.T.Z) OR (APP.U.Y IN (1,2))",
        "APP",
    )
    .unwrap();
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
fn cte_visibility_applies_to_descendants_without_leaking_between_siblings() {
    let a = analyze(
        "WITH early AS (
            SELECT * FROM src WHERE EXISTS (
                SELECT * FROM early JOIN later ON early.id=later.id
            )
         ), later AS (
            WITH private_cte AS (SELECT * FROM nested_src)
            SELECT * FROM private_cte JOIN early USING (id)
         )
         SELECT * FROM later JOIN private_cte USING (id)
         WHERE EXISTS (SELECT 1 FROM archive.later JOIN early USING (id))",
        "S",
    )
    .unwrap();
    assert_eq!(
        names(&a),
        [
            "ARCHIVE.LATER",
            "S.LATER",
            "S.NESTED_SRC",
            "S.PRIVATE_CTE",
            "S.SRC"
        ]
    );
    assert!(a.equalities.is_empty());
}

#[test]
fn join_bindings_are_local_to_each_from_item_and_parenthesized_join() {
    let a = analyze(
        "SELECT * FROM a, b JOIN c USING (id), (d JOIN e USING (seq)) joined
         WHERE a.id=c.id AND joined.seq=1 AND d.seq=2 AND b.tag='open'",
        "S",
    )
    .unwrap();
    let pairs: Vec<_> = a
        .equalities
        .iter()
        .map(|(left, right)| {
            (
                left.table.name.as_str(),
                right.table.name.as_str(),
                left.column.as_str(),
            )
        })
        .collect();
    assert_eq!(
        pairs,
        [("A", "C", "ID"), ("B", "C", "ID"), ("D", "E", "SEQ")]
    );
    let [(column, value)] = a.literals.as_slice() else {
        panic!("an alias for the parenthesized join should hide its children");
    };
    assert_eq!(column.table.name, "B");
    assert_eq!(value, "open");
}

#[test]
fn deduplicates_joins_and_sorts_values_while_ignoring_unresolved_expressions() {
    let a = analyze(
        "SELECT * FROM s.a x JOIN s.b y ON y.id=x.id
         WHERE x.id=y.id AND x.id IN (2, 1, NULL, 2, x.id+1, -y.id, +3)
         AND x.id=1 AND s.a.id=6 AND y.id NOT IN (7)",
        "S",
    )
    .unwrap();
    assert_eq!(a.equalities.len(), 1);
    let values: Vec<_> = a.literals.iter().map(|(_, value)| value.as_str()).collect();
    assert_eq!(values, ["+3", "1", "2"]);
}

#[test]
fn rejects_unsupported_tokens_even_after_a_statement_terminator() {
    for (sql, expected) in [
        (
            "SELECT * FROM t; /* one /* two */ */",
            "不支持嵌套或可执行注释",
        ),
        ("SELECT * FROM t;;", "仅支持一条 SELECT 查询"),
        ("SELECT * FROM t\0", "SQL 包含空字符"),
        ("SELECT $$dollar$$ FROM t", "不支持该方言的字符串语法"),
        ("VALUES (1)", "查询体只支持 SELECT 和集合运算"),
    ] {
        let error = analyze(sql, "S").unwrap_err();
        assert!(error.to_string().contains(expected), "{sql}: {error}");
    }
}

#[test]
fn qualified_names_and_reused_aliases_resolve_per_set_operand() {
    let a = analyze(
        "SELECT x.id FROM app.t x JOIN archive.t ON x.id=archive.t.id
         WHERE app.t.id=0 AND x.id=1
         UNION ALL (SELECT x.id FROM other.t x WHERE x.id=2)",
        "S",
    )
    .unwrap();
    let [(left, right)] = a.equalities.as_slice() else {
        panic!("the qualified join should resolve to two schemas");
    };
    assert_eq!(left.table.schema, "APP");
    assert_eq!(right.table.schema, "ARCHIVE");
    let literals: Vec<_> = a
        .literals
        .iter()
        .map(|(column, value)| (column.table.schema.as_str(), value.as_str()))
        .collect();
    assert_eq!(literals, [("APP", "1"), ("OTHER", "2")]);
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

#[test]
fn parenthesized_union_and_hierarchical_queries_visit_their_base_tables() {
    let union = analyze("(SELECT * FROM t) UNION ALL SELECT * FROM u", "S").unwrap();
    assert_eq!(names(&union), ["S.T", "S.U"]);
    let tree = analyze(
        "SELECT * FROM t START WITH id=1 CONNECT BY PRIOR id=pid",
        "S",
    )
    .unwrap();
    assert_eq!(names(&tree), ["S.T"]);
    assert!(sqlparser::dialect::Dialect::supports_connect_by(
        &parse::DmDialect
    ));
}

#[test]
fn skips_ambiguous_using_and_non_literal_predicates() {
    let a = analyze(
        "SELECT * FROM a JOIN b USING (id) JOIN c USING (seq)
        WHERE a.n=-a.m AND a.v=+'1' AND cat.s.a.id=2 AND abs(c.x) IN (3,4)",
        "S",
    )
    .unwrap();
    assert_eq!(a.equalities.len(), 1);
    assert_eq!(a.equalities[0].0.column, "ID");
    assert!(a.literals.is_empty());
}

#[test]
fn rejects_non_dm_string_and_relation_syntax() {
    for (sql, reason) in [
        ("SELECT $$value$$ FROM t", "字符串语法"),
        ("SELECT * FROM a LEFT SEMI JOIN b ON a.x=b.x", "JOIN 类型"),
        ("SELECT * FROM TABLE(f(1))", "FROM 表达式"),
    ] {
        assert!(
            analyze(sql, "S").unwrap_err().to_string().contains(reason),
            "{sql}"
        );
    }
}

#[test]
fn visitor_rejects_per_query_settings_before_entering_scope() {
    // Settings belong to other dialects, so exercise the visitor on a parsed AST.
    use sqlparser::{ast::Statement, parser::Parser};
    let Statement::Query(mut query) = Parser::parse_sql(
        &sqlparser::dialect::ClickHouseDialect {},
        "SELECT * FROM t SETTINGS max_threads=2",
    )
    .unwrap()
    .remove(0) else {
        panic!("expected query")
    };
    let mut analyzer = Analyzer {
        default_schema: "S",
        scopes: vec![],
        tables: BTreeSet::new(),
        hints: Hints::default(),
    };
    let err = analyzer.enter(&query).unwrap_err();
    assert!(err.to_string().contains("查询选项"));
    assert!(analyzer.scopes.is_empty());
    query.settings = None;
    analyzer.enter(&query).unwrap();
    assert_eq!(analyzer.scopes.len(), 1);
}
