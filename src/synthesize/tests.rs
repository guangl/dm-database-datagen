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

#[test]
fn inline_text_width_limits_keys_endpoints_and_histogram_values() {
    let mut c = number("ID", 40);
    c.data_type = "varchar ( 1 )".into();
    let mut t = table("T", 40, vec![c]);
    t.primary_key = vec!["ID".into()];
    let mut tables = [t];
    assert!(Generator::new(&tables, 1.0, 40, None, 1, &analysis()).is_err());
    let g = Generator::new(&tables, 1.0, 36, None, 1, &analysis()).unwrap();
    let rows = generated(&g, 0);
    assert!(rows.iter().all(|row| row[0].as_ref().unwrap().len() == 1));
    assert_eq!(rows.into_iter().collect::<HashSet<_>>().len(), 36);

    tables[0].primary_key.clear();
    let c = &mut tables[0].columns[0];
    c.distinct = Some(1);
    c.low = Some("AB".into());
    c.high = c.low.clone();
    c.histogram.push(crate::model::Bucket {
        value: "AB".into(),
        count: 40,
    });
    let g = Generator::new(&tables, 1.0, 40, None, 1, &analysis()).unwrap();
    assert!(
        generated(&g, 0)
            .iter()
            .all(|row| row[0].as_ref().unwrap().len() == 1)
    );
    assert!(g.warnings().iter().any(|w| w.contains("直方图")));
}

#[test]
fn inline_parameters_must_agree_with_metadata() {
    for (kind, length, precision, scale) in [
        ("VARCHAR(1)", Some(2), None, None),
        ("DECIMAL(9,2)", None, Some(7), None),
        ("NUMBER(9,2)", None, None, Some(3)),
        ("TIMESTAMP(3)", None, None, Some(6)),
        ("VARCHAR(0)", None, None, None),
        ("VARCHAR(1", None, None, None),
        ("DECIMAL(8,2,1)", None, None, None),
        ("NUMERIC()", None, None, None),
    ] {
        let c = Column {
            data_type: kind.into(),
            length,
            precision,
            scale,
            ..Default::default()
        };
        assert!(Domain::new(&c, 1).is_err(), "{kind}");
    }
    let c = Column {
        data_type: "TIMESTAMP(3) WITHOUT TIME ZONE".into(),
        scale: Some(3),
        ..Default::default()
    };
    let (d, _) = Domain::new(&c, 2).unwrap();
    assert_eq!(d.value(1, 2), "2000-01-01 00:00:00.001");
}

#[test]
fn numeric_buckets_respect_storage_and_observed_bounds_beyond_fallback() {
    let mut c = number("PRICE", 2);
    c.data_type = "decimal( 4, 2 )".into();
    c.precision = Some(4);
    c.low = Some("-5".into());
    let (d, _) = Domain::new(&c, 2).unwrap();
    for invalid in ["-5.01", "100", "0.001"] {
        assert!(d.literal(&c, invalid).is_none());
    }
    for value in ["-5", "99.99"] {
        c.histogram.push(crate::model::Bucket {
            value: value.into(),
            count: 1,
        });
    }
    let tables = [table("T", 2, vec![c])];
    let g = Generator::new(&tables, 1.0, 2, None, 1, &analysis()).unwrap();
    let mut rows = generated(&g, 0);
    rows.sort();
    assert_eq!(
        rows,
        vec![vec![Some("-5.00".into())], vec![Some("99.99".into())]]
    );
}

#[test]
fn text_foreign_keys_check_only_referenced_values_after_substitution() {
    let mut p = table("P", 2, vec![number("ID", 2)]);
    p.columns[0].data_type = "VARCHAR(4)".into();
    p.primary_key = vec!["ID".into()];
    let mut c = table("C", 3, vec![number("PID", 1)]);
    c.columns[0].data_type = "VARCHAR(1)".into();
    c.foreign_keys.push(ForeignKey {
        columns: vec!["PID".into()],
        parent: p.name.clone(),
        parent_columns: p.primary_key.clone(),
    });
    let mut tables = [c, p];
    let mut a = analysis();
    let id = ColumnRef {
        table: name("P"),
        column: "ID".into(),
    };
    a.literals = vec![(id.clone(), "A".into()), (id, "中".into())];
    let g = Generator::new(&tables, 1.0, 10, None, 1, &a).unwrap();
    assert_eq!(generated(&g, 0), vec![vec![Some("A".into())]; 3]);
    tables[0].columns[0].distinct = Some(2);
    let err = Generator::new(&tables, 1.0, 10, None, 1, &a).err().unwrap();
    assert!(err.to_string().contains("外键列 PID") && err.to_string().contains("需要 3 字节"));
    tables[0].columns[0].nullable = true;
    tables[0].columns[0].nulls = Some(2);
    assert!(Generator::new(&tables, 1.0, 10, None, 1, &a).is_ok());
}

#[test]
fn large_text_preserves_long_buckets_unless_width_is_explicit() {
    let value = "长".repeat(100);
    for kind in ["CLOB", "NCLOB", "TEXT", "LONG", "LONGVARCHAR"] {
        let mut col = number("BODY", 1);
        col.data_type = kind.into();
        col.histogram.push(crate::model::Bucket {
            value: value.clone(),
            count: 1,
        });
        let mut tables = [table("T", 1, vec![col])];
        let g = Generator::new(&tables, 1.0, 1, None, 1, &analysis()).unwrap();
        assert_eq!(g.row(0, 0).unwrap(), vec![Some(value.clone())]);
        assert!(g.warnings().is_empty());
        tables[0].columns[0].length = Some(256);
        let g = Generator::new(&tables, 1.0, 1, None, 1, &analysis()).unwrap();
        assert!(g.warnings().iter().any(|w| w.contains("直方图")));
        assert_ne!(g.row(0, 0).unwrap(), vec![Some(value.clone())]);
    }
}

#[test]
fn temporal_scale_has_the_same_limits_in_both_forms() {
    for kind in ["TIME", "TIMESTAMP", "DATETIME"] {
        for scale in [-1, 0, 3, 6, 7] {
            let inline = Column {
                data_type: format!("{kind}({scale})"),
                ..Default::default()
            };
            let separate = Column {
                data_type: kind.into(),
                scale: Some(scale),
                ..Default::default()
            };
            for col in [inline, separate] {
                assert_eq!(
                    Domain::new(&col, 2).is_ok(),
                    (0..=6).contains(&scale),
                    "{kind} {scale}"
                );
            }
        }
    }
}

#[test]
fn foreign_keys_check_representability_not_sample_bounds() {
    for (source, target, value, fits) in [
        ("BIGINT", "INT", "2147483648", false),
        ("BIGINT", "INT", "-2147483648", true),
        ("DECIMAL(6,3)", "DECIMAL(6,2)", "2.345", false),
        ("DECIMAL(6,3)", "DECIMAL(6,2)", "2.340", true),
        ("BIGINT", "DOUBLE", "9007199254740993", false),
        ("BIGINT", "DOUBLE", "9007199254740994", true),
        ("DECIMAL(5,2)", "REAL", "0.25", true),
        ("DECIMAL(5,2)", "DOUBLE", "0.10", false),
        ("DECIMAL(5,-2)", "DOUBLE", "1200", true),
        ("INT", "REAL", "0", true),
        ("DOUBLE", "REAL", "1e40", false),
        ("DOUBLE", "REAL", "16777217", false),
        ("DOUBLE", "REAL", "1.25", true),
        (
            "TIMESTAMP(6)",
            "TIMESTAMP(3)",
            "2026-01-01 00:00:00.000123",
            false,
        ),
        ("TIME(6)", "TIME(3)", "12:00:00.123", true),
    ] {
        let mut id = number("ID", 1);
        id.data_type = source.into();
        id.low = Some(value.into());
        id.high = id.low.clone();
        let mut p = table("P", 1, vec![id]);
        p.primary_key = vec!["ID".into()];
        let mut fk = number("PID", 1);
        fk.data_type = target.into();
        if target == "INT" {
            fk.low = Some("0".into());
        }
        let mut c = table("C", 2, vec![fk]);
        c.foreign_keys.push(ForeignKey {
            columns: vec!["PID".into()],
            parent: p.name.clone(),
            parent_columns: p.primary_key.clone(),
        });
        let tables = [c, p];
        let result = Generator::new(&tables, 1.0, 10, None, 1, &analysis());
        assert_eq!(result.is_ok(), fits, "{source} -> {target}, {value}");
        if let Ok(g) = result {
            assert_eq!(g.row(0, 0).unwrap(), g.row(1, 0).unwrap());
        } else {
            assert!(result.err().unwrap().to_string().contains("外键列 PID"));
        }
    }
}

#[test]
fn composite_reference_rejects_repeated_columns_on_either_side() {
    let mut p = table("P", 4, vec![number("A", 2), number("B", 2)]);
    p.primary_key = vec!["A".into(), "B".into()];
    let mut c = table("C", 4, vec![number("K", 2), number("L", 2)]);
    c.foreign_keys.push(ForeignKey {
        columns: vec!["K".into(), "L".into()],
        parent: p.name.clone(),
        parent_columns: p.primary_key.clone(),
    });
    for child in [true, false] {
        let mut tables = [p.clone(), c.clone()];
        let key = &mut tables[1].foreign_keys[0];
        let cols = if child {
            &mut key.columns
        } else {
            &mut key.parent_columns
        };
        cols[1] = cols[0].clone();
        let error = Generator::new(&tables, 1.0, 10, None, 1, &analysis())
            .err()
            .unwrap();
        assert!(error.to_string().contains("重复"));
    }
}

#[test]
fn normalized_histogram_combines_equivalent_values_before_selecting_buckets() {
    let mut col = number("X", 2);
    col.data_type = "DECIMAL(6,2)".into();
    col.histogram = [("1", 5), ("1.00", 4), ("2", 1)]
        .into_iter()
        .map(|(value, count)| crate::model::Bucket {
            value: value.into(),
            count,
        })
        .collect();
    let mut tables = [table("T", 10, vec![col])];
    let g = Generator::new(&tables, 1.0, 10, None, 1, &analysis()).unwrap();
    let rows = generated(&g, 0);
    assert_eq!(
        rows.iter()
            .filter(|r| r[0].as_deref() == Some("1.00"))
            .count(),
        9
    );
    assert_eq!(
        rows.iter()
            .filter(|r| r[0].as_deref() == Some("2.00"))
            .count(),
        1
    );
    tables[0].columns[0].histogram.pop();
    let g = Generator::new(&tables, 1.0, 10, None, 1, &analysis()).unwrap();
    assert!(g.warnings().iter().any(|w| w.contains("小于目标基数")));
    assert_eq!(
        generated(&g, 0).into_iter().collect::<HashSet<_>>().len(),
        2
    );
    tables[0].columns[0].histogram[0].count = u64::MAX;
    let g = Generator::new(&tables, 1.0, 10, None, 1, &analysis()).unwrap();
    assert!(g.warnings().iter().any(|w| w.contains("溢出")));
}

#[test]
fn invalid_time_buckets_fall_back_without_panicking_or_truncating() {
    for (kind, value) in [
        ("TIME", "23:59:60"),
        ("TIME", "00:00:00.000000001"),
        ("TIMESTAMP", "2026-01-01 00:00:00.1234567"),
        ("TIMESTAMP", "2025-12-31 23:59:60"),
        ("TIMESTAMP", "2025-02-29"),
        ("DATE", "0000-01-01"),
    ] {
        let mut col = number("X", 1);
        col.data_type = kind.into();
        col.histogram.push(crate::model::Bucket {
            value: value.into(),
            count: 1,
        });
        let tables = [table("T", 1, vec![col])];
        let g = Generator::new(&tables, 1.0, 10, None, 1, &analysis()).unwrap();
        assert!(
            g.warnings().iter().any(|w| w.contains("无法转换")),
            "{value}"
        );
    }
}

#[test]
fn full_width_numeric_text_range_saturates_capacity() {
    let mut col = number("ID", 3);
    col.data_type = "VARCHAR(39)".into();
    col.low = Some("0".repeat(39));
    col.high = Some(u128::MAX.to_string());
    let (domain, _) = Domain::new(&col, 3).unwrap();
    assert_eq!(domain.capacity(), usize::MAX);
    assert_eq!(domain.value(2, 3), u128::MAX.to_string());
}

fn reference(table: &str, column: &str) -> ColumnRef {
    ColumnRef {
        table: name(table),
        column: column.into(),
    }
}

#[test]
fn invalid_type_parameters_and_float_ranges_are_diagnosed() {
    for (kind, low, high, reason) in [
        ("TIMESTAMP(3) WITH TIME ZONE", None, None, "类型后缀"),
        ("INT(3)", None, None, "类型参数"),
        ("FLOAT(3)", None, None, "类型参数"),
        ("DECIMAL(39,0)", None, None, "精度"),
        ("NUMERIC(20,-39)", None, None, "小数位"),
        ("REAL", Some("0"), Some("1e40"), "浮点上下界"),
        ("DOUBLE", Some("10"), Some("1"), "浮点上下界"),
    ] {
        let c = Column {
            data_type: kind.into(),
            low: low.map(str::to_owned),
            high: high.map(str::to_owned),
            ..Default::default()
        };
        let err = Domain::new(&c, 2).err().unwrap();
        assert!(err.to_string().contains(reason), "{kind}: {err}");
    }
    let c = number("X", 1);
    let (d, _) = Domain::new(&c, 1).unwrap();
    assert!(d.literal(&c, "0.000e-500").is_some());
    assert!(d.literal(&c, "1.000e-500").is_none());
}

#[test]
fn histogram_can_exhaust_a_donor_without_removing_a_category() {
    let weights = vec![("common".into(), 99), ("rare".into(), 1)];
    assert_eq!(
        histogram::apportion(weights, 2, 2, &[]),
        vec![(1, "common".into()), (2, "rare".into())]
    );
}

#[test]
fn foreign_key_planning_reports_missing_or_shared_columns() {
    let mut p = table("P", 3, vec![number("ID", 3)]);
    p.primary_key = vec!["ID".into()];
    let mut c = table("C", 6, vec![number("K", 3), number("Y", 3)]);
    let fk = ForeignKey {
        columns: vec!["K".into()],
        parent: p.name.clone(),
        parent_columns: p.primary_key.clone(),
    };
    let mut missing = fk.clone();
    missing.parent = name("UNKNOWN");
    let mut bad_column = fk.clone();
    bad_column.parent_columns = vec!["UNKNOWN".into()];
    let mut mismatch = fk.clone();
    mismatch.columns.push("Y".into());
    for (keys, reason) in [
        (vec![missing], "未采集"),
        (vec![bad_column], "缺少列 UNKNOWN"),
        (vec![mismatch], "列对不完整"),
        (vec![fk.clone(), fk], "共享列"),
    ] {
        c.foreign_keys = keys;
        let err = Generator::new(&[c.clone(), p.clone()], 1.0, 10, None, 1, &analysis())
            .err()
            .unwrap();
        assert!(err.to_string().contains(reason), "{err}");
    }
}

fn linked_tables() -> [Table; 2] {
    let mut p = table("P", 4, vec![number("A", 2), number("B", 2)]);
    p.primary_key = vec!["A".into(), "B".into()];
    let mut c = table("C", 4, vec![number("X", 2), number("Y", 2), number("Z", 1)]);
    c.foreign_keys.push(ForeignKey {
        columns: vec!["X".into(), "Y".into()],
        parent: p.name.clone(),
        parent_columns: p.primary_key.clone(),
    });
    [p, c]
}

#[test]
fn partial_foreign_key_is_not_a_superset_of_the_primary_key() {
    let mut ts = linked_tables();
    ts[1].primary_key = vec!["X".into(), "Y".into()];
    ts[1].unique_keys = vec![vec!["X".into(), "Z".into()]];
    let result = Generator::new(&ts, 1.0, 10, None, 1, &analysis());
    assert!(
        result
            .err()
            .is_some_and(|e| e.to_string().contains("部分重叠"))
    );
}

#[test]
fn composite_foreign_key_uses_index_cardinality_and_ignores_partial_hints() {
    let mut ts = linked_tables();
    ts[1].indexes.push(Index {
        columns: vec!["X".into(), "Y".into()],
        distinct: Some(2),
        ..Default::default()
    });
    let mut a = analysis();
    a.literals = vec![
        (reference("C", "X"), "88".into()),
        (reference("P", "B"), "99".into()),
    ];
    let g = Generator::new(&ts, 1.0, 10, None, 2, &a).unwrap();
    let parents: HashSet<_> = generated(&g, 0).into_iter().collect();
    let children: HashSet<_> = generated(&g, 1)
        .into_iter()
        .map(|r| r[..2].to_vec())
        .collect();
    assert_eq!(children.len(), 2);
    assert!(children.is_subset(&parents));
    assert!(
        parents
            .iter()
            .flatten()
            .all(|x| matches!(x.as_deref(), Some("1" | "4")))
    );
}

#[test]
fn incomplete_and_overlapping_indexes_preserve_keys_and_warn_on_low_capacity() {
    let mut t = table("T", 8, vec![number("ID", 8), number("B", 2)]);
    t.primary_key = vec!["ID".into()];
    t.columns[1].data_type = "BIT".into();
    for columns in [vec![], vec!["ID".into()], vec!["B".into()]] {
        t.indexes.push(Index {
            columns,
            distinct: Some(8),
            ..Default::default()
        });
    }
    let ts = [t];
    let g = Generator::new(&ts, 1.0, 10, None, 2, &analysis()).unwrap();
    let rows = generated(&g, 0);
    assert_eq!(rows.iter().map(|r| &r[0]).collect::<HashSet<_>>().len(), 8);
    assert_eq!(rows.iter().map(|r| &r[1]).collect::<HashSet<_>>().len(), 2);
    assert_eq!(g.warnings().len(), 1);
    assert!(g.warnings()[0].contains("仅能生成 2 种"));
}

#[test]
fn unique_hints_use_complete_histograms_and_preserve_swapped_keys() {
    let mut t = table("T", 4, vec![number("K", 4), number("U", 4)]);
    t.unique_keys = vec![vec!["K".into()]];
    t.indexes.push(Index {
        unique: true,
        columns: vec!["U".into()],
        ..Default::default()
    });
    t.columns[0].histogram = ["1", "2", "3", "7"]
        .into_iter()
        .map(|v| crate::model::Bucket {
            value: v.into(),
            count: 1,
        })
        .collect();
    let ts = [t];
    let mut a = analysis();
    for value in ["9", "7", "7.00", "1"] {
        a.literals.push((reference("T", "K"), value.into()));
    }
    a.literals.push((reference("T", "U"), "88".into()));
    let g = Generator::new(&ts, 1.0, 10, None, 1, &a).unwrap();
    let rows = generated(&g, 0);
    let keys: HashSet<_> = rows.iter().map(|r| r[0].as_deref().unwrap()).collect();
    assert_eq!(keys, HashSet::from(["1", "3", "4", "7"]));
    assert_eq!(rows.iter().map(|r| &r[1]).collect::<HashSet<_>>().len(), 4);
    assert!(rows.iter().any(|r| r[1].as_deref() == Some("88")));
}

#[test]
fn case_only_hint_keeps_the_original_unique_slot() {
    let mut t = table("T", 4, vec![number("K", 4)]);
    t.primary_key = vec!["K".into()];
    t.columns[0].data_type = "VARCHAR(1)".into();
    t.columns[0].low = Some("0".into());
    t.columns[0].high = Some("z".into());
    let mut a = analysis();
    a.literals = vec![
        (reference("T", "K"), "0".into()),
        (reference("T", "K"), "B".into()),
    ];
    let ts = [t];
    let g = Generator::new(&ts, 1.0, 10, None, 1, &a).unwrap();
    let keys: HashSet<_> = generated(&g, 0)
        .into_iter()
        .map(|r| r[0].clone().unwrap())
        .collect();
    assert!(keys.contains("B"));
    assert_eq!(
        keys.iter()
            .map(|s| s.to_uppercase())
            .collect::<HashSet<_>>()
            .len(),
        4
    );
}

#[test]
fn ordinary_joins_use_valid_anchors_and_ignore_missing_or_empty_columns() {
    let mut a = analysis();
    a.literals.push((reference("T", "MISSING"), "99".into()));
    for col in ["MISSING", "EMPTY", "X"] {
        a.equalities
            .push((reference("T", col), reference("T", "Y")));
    }
    let mut t = table(
        "T",
        4,
        vec![number("X", 2), number("Y", 2), number("EMPTY", 0)],
    );
    t.columns[0].low = Some("20".into());
    t.columns[2].nullable = true;
    t.columns[2].nulls = Some(4);
    let ts = [t];
    let g = Generator::new(&ts, 1.0, 10, None, 1, &a).unwrap();
    let rows = generated(&g, 0);
    assert!(rows.iter().all(|row| row[2].is_none()));
    for col in [0, 1] {
        assert!(rows.iter().any(|row| row[col].as_deref() == Some("20")));
    }
}

#[test]
fn empty_index_metadata_cannot_disable_a_real_unique_key() {
    let mut t = table("T", 3, vec![number("ID", 2)]);
    t.columns[0].data_type = "BIT".into();
    t.primary_key = vec!["ID".into()];
    t.unique_keys = vec![vec![]];
    let err = Generator::new(&[t], 1.0, 10, None, 1, &analysis())
        .err()
        .unwrap();
    assert!(err.to_string().contains("唯一键"));
}

#[test]
fn invalid_time_range_identifies_the_table_and_column() {
    let mut t = table("EVENTS", 2, vec![number("CREATED", 2)]);
    t.columns[0].data_type = "TIMESTAMP".into();
    t.columns[0].low = Some("2025-02-01".into());
    t.columns[0].high = Some("2025-01-31".into());
    let err = Generator::new(&[t], 1.0, 10, None, 1, &analysis())
        .err()
        .unwrap();
    assert!(err.to_string().contains("EVENTS") && err.to_string().contains("CREATED"));
    assert!(err.root_cause().to_string().contains("上下界"));
}

#[test]
fn unique_foreign_key_checks_the_entire_cycle_once_despite_redundant_indexes() {
    let mut ts = linked_tables();
    ts[1].primary_key = vec!["X".into(), "Y".into()];
    ts[1].unique_keys = vec![vec!["X".into(), "Y".into(), "Z".into()]];
    ts[1].columns[0].data_type = "TINYINT".into();
    let g = Generator::new(&ts, 1.0, 10, None, 1, &analysis()).unwrap();
    assert_eq!(generated(&g, 1).len(), 4);
    ts[0].columns[0].high = Some("128".into());
    let err = Generator::new(&ts, 1.0, 10, None, 1, &analysis())
        .err()
        .unwrap();
    assert!(err.to_string().contains("外键列 X"));
}

#[test]
fn single_column_histograms_do_not_override_multicolumn_index_cardinality() {
    let mut t = table("T", 8, vec![number("A", 2), number("B", 2)]);
    t.indexes.push(Index {
        columns: vec!["A".into(), "B".into()],
        distinct: Some(4),
        ..Default::default()
    });
    t.columns[0].histogram = ["100", "101"]
        .into_iter()
        .map(|v| crate::model::Bucket {
            value: v.into(),
            count: 4,
        })
        .collect();
    let ts = [t];
    let g = Generator::new(&ts, 1.0, 10, None, 1, &analysis()).unwrap();
    let rows = generated(&g, 0);
    assert!(
        rows.iter()
            .all(|r| matches!(r[0].as_deref(), Some("1" | "8")))
    );
    assert_eq!(rows.into_iter().collect::<HashSet<_>>().len(), 4);
}

#[test]
fn unusable_bucket_and_excess_literals_respect_cardinality() {
    let mut col = number("N", 1);
    col.histogram.push(crate::model::Bucket {
        value: "1".into(),
        count: 0,
    });
    let tables = [table("T", 3, vec![col])];
    let mut a = analysis();
    a.literals = vec![
        (reference("T", "N"), "5".into()),
        (reference("T", "N"), "9".into()),
    ];
    let g = Generator::new(&tables, 1.0, 3, None, 1, &a).unwrap();
    assert!(g.warnings().iter().any(|w| w.contains("直方图")));
    assert_eq!(generated(&g, 0), vec![vec![Some("5".into())]; 3]);
}

#[test]
fn narrower_child_checks_each_rank_of_a_mixed_key() {
    let mut tables = linked_tables();
    tables[1].columns[0].data_type = "SMALLINT".into();
    tables[1].columns.push(number("K", 2));
    tables[1].primary_key = vec!["X".into(), "Y".into(), "K".into()];
    let g = Generator::new(&tables, 1.0, 10, None, 1, &analysis()).unwrap();
    let children = generated(&g, 1);
    assert_eq!(children.iter().collect::<HashSet<_>>().len(), 4);
    assert!(
        children
            .iter()
            .all(|c| generated(&g, 0).iter().any(|p| p[..] == c[..2]))
    );
}
