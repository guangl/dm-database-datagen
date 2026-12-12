use std::collections::HashSet;

use crate::model::Column;

use super::Domain;

#[test]
fn bounded_domains_generate_distinct_values_and_normalize_predicates() {
    for (kind, low, high, literal, expected, invalid) in [
        (
            "TIME", "01:02:03", "01:03:03", "01:02:40", "01:02:40", "01:04:00",
        ),
        (
            "TIMESTAMP",
            "2025-01-01",
            "2025-01-02",
            "2025-01-01T12:00:00",
            "2025-01-01 12:00:00",
            "2025-01-03",
        ),
        ("REAL", "-8", "8", "2.5", "2.5", "NaN"),
        ("DOUBLE", "1", "9", "8", "8", "10"),
        ("VARCHAR", "A0", "A9", "A5", "A5", "B0"),
        ("DECIMAL", "-100", "900", "2.00e2", "200", "201"),
    ] {
        let mut c = Column {
            data_type: kind.into(),
            distinct: Some(4),
            ..Default::default()
        };
        c.low = Some(low.into());
        c.high = Some(high.into());
        c.scale = Some(if kind == "DECIMAL" { -2 } else { 0 });
        let (d, skipped) = Domain::new(&c, 4).unwrap();
        assert!(!skipped && d.capacity() >= 4, "{kind}");
        let values: HashSet<_> = (0..4).map(|i| d.value(i, 4)).collect();
        assert_eq!(values.len(), 4, "{kind}");
        assert!(values.iter().all(|v| d.literal(&c, v).is_some()));
        assert_eq!(d.literal(&c, literal).as_deref(), Some(expected));
        assert!(d.literal(&c, invalid).is_none());
    }
}

#[test]
fn categorical_endpoints_and_invalid_ranges() {
    for (low, high, ndv, expected) in [
        ("单", "单", 1, vec!["单"]),
        ("甲", "乙", 2, vec!["甲", "乙"]),
    ] {
        let mut c = Column {
            data_type: "VARCHAR".into(),
            distinct: Some(ndv),
            ..Default::default()
        };
        c.low = Some(low.into());
        c.high = Some(high.into());
        let (d, skipped) = Domain::new(&c, 4).unwrap();
        assert!(!skipped);
        assert_eq!(d.capacity(), ndv as usize);
        for (i, v) in expected.iter().enumerate() {
            assert_eq!(d.value(i, expected.len()), *v);
            assert!(d.literal(&c, v).is_some());
        }
        assert!(d.literal(&c, "missing").is_none());
        assert_eq!(d.comparison_key("ab "), "AB");
    }
    for (low, high) in [("Z", "A"), ("A", "AB"), ("一", "二")] {
        let c = Column {
            data_type: "VARCHAR".into(),
            length: Some(4),
            low: Some(low.into()),
            high: Some(high.into()),
            ..Default::default()
        };
        let (d, skipped) = Domain::new(&c, 4).unwrap();
        assert!(skipped);
        assert_eq!(d.value(3, 4), "3");
    }
    for kind in [
        "BOOLEAN",
        "TINYINT",
        "SMALLINT",
        "BIGINT",
        "TIME",
        "TIMESTAMP",
        "REAL",
    ] {
        let c = Column {
            data_type: kind.into(),
            high: Some(
                if kind == "TIME" {
                    "10:00:00"
                } else if kind == "TIMESTAMP" {
                    "2026-01-01"
                } else {
                    "1"
                }
                .into(),
            ),
            ..Default::default()
        };
        let (d, skipped) = Domain::new(&c, 2).unwrap();
        assert!(!skipped && d.capacity() >= 2);
        assert!(d.literal(&c, &d.value(0, 2)).is_some());
    }
    let c = Column {
        data_type: "INT".into(),
        ..Default::default()
    };
    let (d, _) = Domain::new(&c, 3).unwrap();
    for invalid in ["", ".", "x", "1.2", "1e99999"] {
        assert!(d.literal(&c, invalid).is_none());
    }
    assert!(
        Domain::new(
            &Column {
                data_type: "BLOB".into(),
                ..Default::default()
            },
            1
        )
        .is_err()
    );
}

#[test]
fn literals_use_real_type_limits_outside_the_synthetic_range() {
    let col = Column {
        data_type: "TINYINT".into(),
        ..Default::default()
    };
    let (domain, _) = Domain::new(&col, 3).unwrap();
    assert_eq!(domain.value(2, 3), "3");
    assert_eq!(domain.literal(&col, "-128").as_deref(), Some("-128"));
    assert_eq!(domain.literal(&col, "+127.0").as_deref(), Some("127"));
    assert!(domain.literal(&col, "-129").is_none());
    assert!(domain.literal(&col, "128").is_none());
}

#[test]
fn full_width_text_range_keeps_its_endpoints() {
    let low = "0".repeat(39);
    let high = u128::MAX.to_string();
    let column = Column {
        data_type: "CHAR".into(),
        length: Some(39),
        low: Some(low.clone()),
        high: Some(high.clone()),
        ..Default::default()
    };
    let (domain, skipped) = Domain::new(&column, 3).unwrap();
    assert!(!skipped);
    assert_eq!(domain.capacity(), usize::MAX);
    assert_eq!(domain.value(0, 3), low);
    assert_eq!(domain.value(2, 3), high);
}

#[test]
fn time_literals_stay_within_one_day() {
    let column = Column {
        data_type: "TIME".into(),
        ..Default::default()
    };
    let (domain, _) = Domain::new(&column, 2).unwrap();
    let last = "23:59:59.999999";
    assert_eq!(domain.literal(&column, last).as_deref(), Some(last));
    assert!(domain.literal(&column, "23:59:60").is_none());
    assert!(domain.bucket(&column, "23:59:60.123").is_none());
}
