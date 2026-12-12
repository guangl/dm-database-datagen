use super::*;
use std::{fs, io};

fn example(file: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join(file)
}
fn sources() -> Sources {
    Sources {
        snapshot: example("snapshot.toml"),
        groups: example("groups.csv"),
        incident_plan: None,
        runtime: None,
    }
}

#[test]
fn invalid_plan_and_missing_layout_columns_are_reported() -> Result<()> {
    let mut layout = Layout::read(&example("datagen.toml"))?;
    let mut src = sources();
    let dir = tempfile::tempdir()?;
    let plan = dir.path().join("plan.csv");
    fs::write(&plan, "ID,id\n1,2\n")?;
    src.incident_plan = Some(plan);
    let error = src.capture(&layout).err().unwrap();
    assert!(format!("{error:#}").contains("表头"), "{error:#}");
    let missing = ExecutionPlan {
        columns: vec!["ID".into()],
        rows: vec![],
    };
    assert!(
        plan::nodes(&missing, &layout)
            .unwrap_err()
            .to_string()
            .contains("LEVEL_ID")
    );
    layout.filter_a = "ABSENT".into();
    let err = stats::collect(&Snapshot::read(&src.snapshot)?, &layout)
        .err()
        .unwrap();
    assert!(err.to_string().contains("缺少布局中的列"));
    Ok(())
}

#[test]
fn sql_stops_at_the_first_failed_statement() -> Result<()> {
    let mut layout = Layout::read(&example("datagen.toml"))?;
    let mut case = sources().capture(&layout)?;
    layout.indexes.push("IX_ORDERS".into());
    case.stats[0]
        .indexes
        .push(serde_json::from_str(r#"{"role":0}"#)?);
    let mut sql = Vec::new();
    case.write_sql(&layout, None, &mut sql)?;
    let mut offset = 0;
    for statement in sql.split_inclusive(|b| *b == b'\n') {
        let mut prefix = vec![0u8; offset];
        let err = case
            .write_sql(&layout, None, &mut prefix.as_mut_slice())
            .unwrap_err();
        assert_eq!(
            err.downcast_ref::<io::Error>().unwrap().kind(),
            io::ErrorKind::WriteZero
        );
        assert_eq!(prefix, sql[..offset]);
        offset += statement.len();
    }
    assert!(String::from_utf8(sql)?.contains("SP_INDEX_STAT_INIT('APP','IX_ORDERS')"));
    layout.indexes.clear();
    let err = case.write_sql(&layout, None, &mut io::sink()).unwrap_err();
    assert!(err.to_string().contains("缺少索引角色"));
    Ok(())
}
