use super::*;
use crate::model::{Column, ForeignKey, Index, TableName};
use crate::query::ColumnRef;
use std::collections::HashSet;

fn analysis() -> Analysis {
    Analysis {
        sql: String::new(),
        tables: vec![],
        equalities: vec![],
        literals: vec![],
    }
}
fn name(n: &str) -> TableName {
    TableName {
        schema: "APP".into(),
        name: n.into(),
    }
}
fn number(n: &str, ndv: u64) -> Column {
    Column {
        name: n.into(),
        data_type: "INT".into(),
        distinct: Some(ndv),
        ..Default::default()
    }
}
fn table(n: &str, rows: u64, columns: Vec<Column>) -> Table {
    Table {
        name: name(n),
        rows: Some(rows),
        columns,
        ..Default::default()
    }
}
fn generated(g: &Generator<'_>, t: usize) -> Vec<Vec<Option<String>>> {
    (0..g.row_count(t)).map(|r| g.row(t, r).unwrap()).collect()
}

#[test]
fn scaled_distribution_keeps_null_fraction_and_hits_filter_without_losing_ndv() {
    let mut c = number("A", 4);
    c.nullable = true;
    c.nulls = Some(30);
    c.low = Some("10".into());
    c.high = Some("19".into());
    let tables = [table("T", 100, vec![c])];
    let mut a = analysis();
    let col = ColumnRef {
        table: name("T"),
        column: "A".into(),
    };
    a.literals = vec![(col.clone(), "13".into()), (col, "12".into())];
    let g = Generator::new(&tables, 0.5, 200, None, 77, &a).unwrap();
    let rows = generated(&g, 0);
    assert_eq!(rows.len(), 50);
    assert_eq!(rows.iter().filter(|r| r[0].is_none()).count(), 15);
    let values: HashSet<_> = rows.iter().filter_map(|r| r[0].as_deref()).collect();
    assert_eq!(values.len(), 4);
    assert!(values.contains("12") && values.contains("13") && values.contains("19"));
    assert_eq!(
        rows,
        generated(&Generator::new(&tables, 0.5, 200, None, 77, &a).unwrap(), 0)
    );
}

#[test]
fn child_uses_whole_composite_key_and_preserves_marginals() {
    let mut p = table("P", 6, vec![number("X", 2), number("Y", 3)]);
    p.primary_key = vec!["X".into(), "Y".into()];
    let mut c = table("C", 42, vec![number("A", 2), number("B", 3)]);
    c.foreign_keys = vec![ForeignKey {
        columns: vec!["A".into(), "B".into()],
        parent: p.name.clone(),
        parent_columns: p.primary_key.clone(),
    }];
    let ts = [c, p];
    let g = Generator::new(&ts, 1.0, 200, None, 4, &analysis()).unwrap();
    assert_eq!(g.order(), &[1, 0]);
    let parent: HashSet<_> = generated(&g, 1).into_iter().collect();
    assert_eq!(parent.len(), 6);
    assert_eq!(
        parent.iter().map(|r| &r[0]).collect::<HashSet<_>>().len(),
        2
    );
    assert_eq!(
        parent.iter().map(|r| &r[1]).collect::<HashSet<_>>().len(),
        3
    );
    assert_eq!(parent, generated(&g, 0).into_iter().collect());
}

#[test]
fn composite_index_uses_combination_count() {
    let mut t = table("T", 90, vec![number("A", 4), number("B", 3)]);
    t.indexes.push(Index {
        columns: vec!["A".into(), "B".into()],
        distinct: Some(7),
        ..Default::default()
    });
    let ts = [t];
    let g = Generator::new(&ts, 1.0, 100, None, 33, &analysis()).unwrap();
    let rows = generated(&g, 0);
    assert_eq!(rows.iter().collect::<HashSet<_>>().len(), 7);
    assert_eq!(rows.iter().map(|r| &r[0]).collect::<HashSet<_>>().len(), 4);
    assert_eq!(rows.iter().map(|r| &r[1]).collect::<HashSet<_>>().len(), 3);
}

#[test]
fn exact_decimal_date_and_narrow_float_ranges() {
    let mut decimal = number("A", 3);
    decimal.data_type = "DECIMAL".into();
    decimal.precision = Some(38);
    decimal.scale = Some(2);
    decimal.low = Some("-999999999999999999999999999999999999.99".into());
    decimal.high = Some("999999999999999999999999999999999999.99".into());
    let mut date = number("D", 3);
    date.data_type = "DATE".into();
    date.low = Some("2024-02-28".into());
    date.high = Some("2024-03-01".into());
    let mut real = number("F", 3);
    real.data_type = "REAL".into();
    real.low = Some("1".into());
    real.high = Some(f32::from_bits(1_f32.to_bits() + 2).to_string());
    let ts = [table("T", 3, vec![decimal, date, real])];
    let g = Generator::new(&ts, 1.0, 100, None, 0, &analysis()).unwrap();
    let rows = generated(&g, 0);
    for c in 0..3 {
        assert_eq!(rows.iter().map(|r| &r[c]).collect::<HashSet<_>>().len(), 3);
    }
    assert!(rows.iter().any(|r| r[0].as_deref() == Some("0.00")));
    assert!(rows.iter().any(|r| r[1].as_deref() == Some("2024-02-29")));
}

#[test]
fn handles_empty_and_missing_stats_and_detects_infeasible_unique() {
    let mut t = table("T", 0, vec![number("A", 0)]);
    assert_eq!(
        Generator::new(std::slice::from_ref(&t), 1.0, 10, None, 0, &analysis())
            .unwrap()
            .row_count(0),
        0
    );
    t.rows = None;
    assert!(Generator::new(std::slice::from_ref(&t), 1.0, 10, None, 0, &analysis()).is_err());
    assert_eq!(
        Generator::new(std::slice::from_ref(&t), 1.0, 10, Some(100), 0, &analysis())
            .unwrap()
            .row_count(0),
        10
    );
    t.rows = Some(100);
    t.columns[0].data_type = "BIT".into();
    t.primary_key = vec!["A".into()];
    assert!(Generator::new(&[t], 1.0, 99, None, 0, &analysis()).is_err());
}

#[test]
fn chinese_frequency_histogram_keeps_skew_and_preserves_endpoints_without_buckets() {
    use crate::model::Bucket;
    let mut c = number("STATUS", 2);
    c.data_type = "VARCHAR".into();
    c.length = Some(10);
    c.low = Some("已付".into());
    c.high = Some("待付".into());
    c.nullable = true;
    c.nulls = Some(10);
    c.histogram = vec![
        Bucket {
            value: "已付".into(),
            count: 10,
        },
        Bucket {
            value: "待付".into(),
            count: 20,
        },
    ];
    let mut a = analysis();
    a.literals = vec![(
        ColumnRef {
            table: name("T"),
            column: "STATUS".into(),
        },
        "已付".into(),
    )];
    let mut tables = [table("T", 40, vec![c])];
    let g = Generator::new(&tables, 1.0, 100, None, 42, &a).unwrap();
    let rows = generated(&g, 0);
    for (v, n) in [(Some("已付"), 10), (Some("待付"), 20), (None, 10)] {
        assert_eq!(rows.iter().filter(|r| r[0].as_deref() == v).count(), n);
    }
    tables[0].columns[0].histogram.clear();
    let rows = generated(&Generator::new(&tables, 1.0, 100, None, 42, &a).unwrap(), 0);
    assert_eq!(
        rows.iter()
            .filter(|r| r[0].as_deref() == Some("已付"))
            .count(),
        15
    );
    assert_eq!(
        rows.iter()
            .filter(|r| r[0].as_deref() == Some("待付"))
            .count(),
        15
    );
}

#[test]
fn undeclared_equalities_receive_matching_values() {
    let mut p = table("P", 10, vec![number("ID", 10)]);
    p.columns[0].low = Some("200".into());
    p.columns[0].high = Some("209".into());
    p.primary_key = vec!["ID".into()];
    let ts = [p, table("C", 20, vec![number("P_ID", 5)])];
    let mut a = analysis();
    a.equalities = vec![(
        ColumnRef {
            table: name("C"),
            column: "P_ID".into(),
        },
        ColumnRef {
            table: name("P"),
            column: "ID".into(),
        },
    )];
    let g = Generator::new(&ts, 1.0, 100, None, 12, &a).unwrap();
    let parent: HashSet<_> = generated(&g, 0).into_iter().collect();
    assert!(generated(&g, 1).iter().any(|r| parent.contains(r)));
}

#[test]
fn scaled_key_literals_from_parent_and_foreign_key_are_unique_and_reachable() {
    let mut p = table("P", 1000, vec![number("ID", 1000)]);
    p.columns[0].low = Some("1".into());
    p.columns[0].high = Some("1000".into());
    p.primary_key = vec!["ID".into()];
    let mut c = table("C", 2000, vec![number("P_ID", 1000)]);
    c.foreign_keys.push(ForeignKey {
        columns: vec!["P_ID".into()],
        parent: p.name.clone(),
        parent_columns: p.primary_key.clone(),
    });
    let ts = [p, c];
    let mut a = analysis();
    let pid = ColumnRef {
        table: name("P"),
        column: "ID".into(),
    };
    a.literals = vec![
        (pid.clone(), "42".into()),
        (
            ColumnRef {
                table: name("C"),
                column: "P_ID".into(),
            },
            "333".into(),
        ),
        (pid, "1234".into()),
    ];
    let g = Generator::new(&ts, 0.01, 50, None, 56, &a).unwrap();
    let parent: HashSet<_> = generated(&g, 0)
        .into_iter()
        .map(|r| r[0].clone().unwrap())
        .collect();
    let children: HashSet<_> = generated(&g, 1)
        .into_iter()
        .map(|r| r[0].clone().unwrap())
        .collect();
    assert_eq!(parent.len(), 10);
    assert_eq!(parent, children);
    assert!(parent.contains("42") && parent.contains("333"));
    assert!(!parent.contains("1234"));
}

#[test]
fn scientific_decimal_histogram_stays_exact() {
    use crate::model::Bucket;
    let mut c = number("PRICE", 3);
    c.data_type = "DECIMAL".into();
    c.precision = Some(8);
    c.scale = Some(2);
    c.low = Some("1.0E1".into());
    c.high = Some("5.0E1".into());
    c.histogram = [("1.0E1", 12), ("1.125E1", 5), ("5.0E1", 1)]
        .into_iter()
        .map(|(v, count)| Bucket {
            value: v.into(),
            count,
        })
        .collect();
    let ts = [table("T", 18, vec![c])];
    let g = Generator::new(&ts, 1.0, 100, None, 3, &analysis()).unwrap();
    let r = generated(&g, 0);
    for (v, n) in [("10.00", 12), ("11.25", 5), ("50.00", 1)] {
        assert_eq!(
            r.iter().filter(|row| row[0].as_deref() == Some(v)).count(),
            n
        );
    }
    let integer = number("I", 10);
    let (domain, _) = Domain::new(&integer, 10).unwrap();
    for invalid in ["1E-1", "1E+2147483647", "1E12379999999999", "1.2E", "1E2E3"] {
        assert!(domain.literal(&integer, invalid).is_none());
    }
}

#[test]
fn histogram_rounding_reserves_a_row_for_rare_values() {
    let weights = vec![("a".into(), 100), ("b".into(), 1), ("c".into(), 1)];
    assert_eq!(
        histogram::apportion(weights.clone(), 5, 3, &[]),
        vec![(3, "a".into()), (4, "b".into()), (5, "c".into())]
    );
    assert!(histogram::apportion(weights, 0, 3, &[]).is_empty());
}

#[test]
fn incomplete_or_invalid_histogram_uses_fallback_and_warns() {
    for (value, ndv, warning) in [("1", 2, "小于目标基数"), ("bad", 1, "无法转换")] {
        let mut col = number("A", ndv);
        col.histogram = vec![crate::model::Bucket {
            value: value.into(),
            count: 10,
        }];
        let tables = [table("T", 10, vec![col])];
        let g = Generator::new(&tables, 1.0, 100, None, 1, &analysis()).unwrap();
        assert!(g.warnings().iter().any(|w| w.contains(warning)));
        assert_eq!(
            generated(&g, 0).into_iter().collect::<HashSet<_>>().len(),
            ndv as usize
        );
    }
}

#[test]
fn empty_parent_requires_nullable_child_and_an_acyclic_reference() {
    let p = table("P", 0, vec![number("ID", 1)]);
    let mut c = table("C", 5, vec![number("PID", 1)]);
    c.foreign_keys.push(ForeignKey {
        columns: vec!["PID".into()],
        parent: p.name.clone(),
        parent_columns: vec!["ID".into()],
    });
    let mut tables = [p, c];
    assert!(Generator::new(&tables, 1.0, 5, None, 1, &analysis()).is_err());
    tables[1].columns[0].nullable = true;
    let g = Generator::new(&tables, 1.0, 5, None, 1, &analysis()).unwrap();
    assert_eq!(generated(&g, 1), vec![vec![None]; 5]);
    tables[1].foreign_keys[0].parent = name("C");
    assert!(Generator::new(&tables, 1.0, 5, None, 1, &analysis()).is_err());
}

#[test]
fn overlapping_indexes_preserve_uniqueness_or_report_conflict() {
    let mut t = table("T", 8, vec![number("A", 2), number("B", 2), number("C", 2)]);
    t.unique_keys = vec![vec!["A".into(), "B".into()]];
    let mut index = Index {
        columns: vec!["B".into(), "C".into()],
        distinct: Some(4),
        ..Default::default()
    };
    t.indexes = vec![index.clone()];
    let tables = [t.clone()];
    let g = Generator::new(&tables, 1.0, 10, None, 1, &analysis()).unwrap();
    assert!(g.warnings().iter().any(|s| s.contains("重叠")));
    assert_eq!(
        generated(&g, 0)
            .iter()
            .map(|r| &r[..2])
            .collect::<HashSet<_>>()
            .len(),
        8
    );
    index.unique = true;
    t.indexes = vec![index];
    assert!(Generator::new(&[t], 1.0, 10, None, 1, &analysis()).is_err());
}

#[test]
fn missing_stats_and_invalid_endpoint_use_index_cardinality() {
    let mut col = number("X", 4);
    col.distinct = None;
    col.low = Some("invalid".into());
    let mut t = table("T", 20, vec![col]);
    t.indexes.push(Index {
        columns: vec!["X".into()],
        distinct: Some(3),
        ..Default::default()
    });
    let tables = [t];
    let g = Generator::new(&tables, 1.0, 20, None, 0, &analysis()).unwrap();
    assert!(g.warnings().iter().any(|w| w.contains("统计边界")));
    assert!(g.warnings().iter().any(|w| w.contains("缺少不同值")));
    assert_eq!(
        generated(&g, 0).into_iter().collect::<HashSet<_>>().len(),
        3
    );
}

#[test]
fn fixed_seed_matches_three_digit_key_sequence_and_reordered_foreign_key() {
    let mut parent = table("P", 8, vec![number("A", 2), number("B", 2), number("C", 2)]);
    parent.primary_key = vec!["A".into(), "B".into(), "C".into()];
    let mut child = table("C", 8, vec![number("X", 2), number("Y", 2), number("Z", 2)]);
    child.foreign_keys.push(ForeignKey {
        columns: vec!["Y".into(), "Z".into(), "X".into()],
        parent: parent.name.clone(),
        parent_columns: parent.primary_key.clone(),
    });
    let tables = [parent, child];
    let generator = Generator::new(&tables, 1.0, 8, None, 17, &analysis()).unwrap();
    // A power-of-two row count gives the same permutation on 32- and 64-bit hosts.
    let values = |index| {
        generated(&generator, index)
            .into_iter()
            .map(|row| row.into_iter().map(Option::unwrap).collect::<String>())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        values(0),
        ["888", "188", "818", "111", "881", "181", "811", "118"]
    );
    assert_eq!(
        values(1),
        ["181", "111", "888", "118", "881", "811", "188", "818"]
    );
    assert!(generator.row(2, 0).is_err());
    assert!(generator.row(0, 8).is_err());
}

#[test]
fn rejects_malformed_dependencies_before_emitting_rows() {
    let parent = table("P", 4, vec![number("ID", 4)]);
    let mut child = table("C", 4, vec![number("PID", 4)]);
    let invalid = |child: Table| {
        let tables = [parent.clone(), child];
        Generator::new(&tables, 1.0, 8, None, 0, &analysis())
            .err()
            .unwrap()
            .to_string()
    };
    child.foreign_keys.push(ForeignKey {
        columns: vec!["PID".into()],
        parent: name("ABSENT"),
        parent_columns: vec![],
    });
    assert!(invalid(child.clone()).contains("未采集"));
    child.foreign_keys[0].parent = parent.name.clone();
    assert!(invalid(child.clone()).contains("外键列对不完整"));
    child.foreign_keys[0].parent_columns = vec!["UNKNOWN".into()];
    assert!(invalid(child.clone()).contains("缺少列 UNKNOWN"));
    child.foreign_keys[0].parent_columns = vec!["ID".into()];
    child.foreign_keys.push(child.foreign_keys[0].clone());
    assert!(invalid(child).contains("共享列"));
}

#[test]
fn nullable_unique_parent_exposes_only_the_non_null_prefix() {
    let mut key = number("ID", 4);
    key.nullable = true;
    key.nulls = Some(4);
    let mut parent = table("P", 8, vec![key]);
    parent.unique_keys.push(vec!["ID".into()]);
    let mut child = table("C", 16, vec![number("PID", 12)]);
    child.foreign_keys.push(ForeignKey {
        columns: vec!["PID".into()],
        parent: parent.name.clone(),
        parent_columns: vec!["ID".into()],
    });
    let tables = [child, parent, table("INDEPENDENT", 1, vec![number("A", 1)])];
    let generator = Generator::new(&tables, 1.0, 16, None, 32, &analysis()).unwrap();
    assert_eq!(generator.order(), &[1, 2, 0]);
    let parent: HashSet<_> = generated(&generator, 1)
        .into_iter()
        .flatten()
        .flatten()
        .collect();
    assert_eq!(parent.len(), 4);
    let children: HashSet<_> = generated(&generator, 0)
        .into_iter()
        .flatten()
        .map(Option::unwrap)
        .collect();
    assert_eq!(parent, children);
}

#[test]
fn invalid_planning_parameters_and_virtual_columns_are_rejected() {
    let mut table = table("T", 3, vec![]);
    assert!(Generator::new(&[], f64::NAN, 1, None, 0, &analysis()).is_err());
    assert!(Generator::new(&[], 1.0, 0, None, 0, &analysis()).is_err());
    assert!(Generator::new(&[table.clone()], 1.0, 1, None, 0, &analysis()).is_err());
    table.columns.push(Column {
        virtual_column: true,
        ..number("V", 1)
    });
    assert!(Generator::new(&[table], 1.0, 1, None, 0, &analysis()).is_err());
}

#[test]
fn rejects_unrepresentable_temporal_literals_and_falls_back_for_leap_seconds() {
    for (kind, literal) in [
        ("TIME", "23:59:60"),
        ("TIMESTAMP", "2024-12-31 23:59:60"),
        ("DATE", "0000-01-01"),
        ("TIMESTAMP", "+10000-01-01"),
    ] {
        let mut col = number("K", 1);
        col.data_type = kind.into();
        col.histogram.push(crate::model::Bucket {
            value: literal.into(),
            count: 1,
        });
        let tables = [table("T", 1, vec![col])];
        let g = Generator::new(&tables, 1.0, 1, None, 0, &analysis()).unwrap();
        assert!(
            g.warnings().iter().any(|w| w.contains("无法转换")),
            "{literal}"
        );
        assert_ne!(g.row(0, 0).unwrap()[0].as_deref(), Some(literal));
    }
}

#[test]
fn empty_index_metadata_cannot_disable_primary_key_generation() {
    let mut t = table("T", 5, vec![number("ID", 1)]);
    t.primary_key = vec!["ID".into()];
    t.indexes.push(Index {
        unique: true,
        ..Default::default()
    });
    let ts = [t];
    let g = Generator::new(&ts, 1.0, 5, None, 3, &analysis()).unwrap();
    assert_eq!(
        generated(&g, 0).into_iter().collect::<HashSet<_>>().len(),
        5
    );
}

#[test]
fn repeated_columns_in_keys_and_foreign_keys_are_rejected() {
    let mut t = table("T", 2, vec![number("ID", 2)]);
    t.primary_key = vec!["ID".into(), "ID".into()];
    assert!(Generator::new(std::slice::from_ref(&t), 1.0, 5, None, 0, &analysis()).is_err());
    t.primary_key.pop();
    let mut child = table("C", 2, vec![number("A", 2), number("B", 2)]);
    child.foreign_keys.push(ForeignKey {
        columns: vec!["A".into(), "B".into()],
        parent: t.name.clone(),
        parent_columns: vec!["ID".into(), "ID".into()],
    });
    assert!(Generator::new(&[t, child], 1.0, 5, None, 0, &analysis()).is_err());
}

#[test]
fn normalized_histogram_duplicates_do_not_reduce_cardinality() {
    let mut c = number("K", 2);
    c.histogram = ["1", "1.0"]
        .map(|value| crate::model::Bucket {
            value: value.into(),
            count: 5,
        })
        .to_vec();
    let tables = [table("T", 10, vec![c])];
    let g = Generator::new(&tables, 1.0, 10, None, 0, &analysis()).unwrap();
    assert!(g.warnings().iter().any(|w| w.contains("重复值")));
    assert_eq!(
        generated(&g, 0).into_iter().collect::<HashSet<_>>().len(),
        2
    );
}

#[test]
fn stable_dependency_order_and_deep_foreign_key_hints() {
    fn linked(i: usize, parent: Option<usize>) -> Table {
        let mut t = table(&format!("T{i}"), 1, vec![number("ID", 1)]);
        t.primary_key = vec!["ID".into()];
        if let Some(p) = parent {
            t.foreign_keys.push(ForeignKey {
                columns: t.primary_key.clone(),
                parent: name(&format!("T{p}")),
                parent_columns: t.primary_key.clone(),
            });
        }
        t
    }
    let tables = [
        linked(0, Some(1)),
        linked(1, None),
        linked(2, Some(1)),
        linked(3, None),
        linked(4, Some(0)),
    ];
    let g = Generator::new(&tables, 1.0, 1, None, 0, &analysis()).unwrap();
    assert_eq!(g.order(), &[1, 2, 3, 0, 4]);

    let depth = 2048;
    let tables: Vec<_> = (0..depth)
        .map(|i| linked(i, (i + 1 < depth).then_some(i + 1)))
        .collect();
    let mut query = analysis();
    query.literals.push((
        ColumnRef {
            table: name("T0"),
            column: "ID".into(),
        },
        "42".into(),
    ));
    let g = Generator::new(&tables, 1.0, 1, None, 0, &query).unwrap();
    assert!(g.order().iter().copied().eq((0..depth).rev()));
    assert_eq!(g.row(0, 0).unwrap(), vec![Some("42".into())]);
    assert_eq!(g.row(0, 0).unwrap(), g.row(depth - 1, 0).unwrap());
}

#[test]
fn scaling_large_sources_keeps_the_null_fraction_before_platform_clamping() {
    let mut c = number("X", 10);
    c.nullable = true;
    c.nulls = Some(5_000_000_000);
    let tables = [table("T", 10_000_000_000, vec![c])];
    let g = Generator::new(&tables, 1e-9, 20, None, 0, &analysis()).unwrap();
    assert_eq!(g.row_count(0), 10);
    assert_eq!(
        generated(&g, 0)
            .iter()
            .filter(|row| row[0].is_none())
            .count(),
        5
    );
}
