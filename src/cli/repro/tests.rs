use super::*;
use std::{fs, io};

fn example(file: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join(file)
}

fn pack_example() -> Action {
    Action::Pack {
        layout: example("datagen.toml"),
        snapshot: example("snapshot.toml"),
        groups: example("groups.csv"),
        incident_plan: None,
        runtime: None,
    }
}

#[test]
fn sql_stops_at_the_first_failed_statement() -> Result<()> {
    let mut layout = Layout::read(&example("datagen.toml"))?;
    layout.indexes.push("IX_ORDERS".into());
    let mut case = Vec::new();
    pack_example().run(&mut case)?;
    let mut case: Case = serde_json::from_slice(&case)?;
    case.stats[0].indexes.push(IndexStats {
        role: 0,
        distinct: None,
        leaf_blocks: None,
        blevel: None,
    });
    let mut sql = Vec::new();
    layout.load(&case.groups, &case.stats, None, &mut sql)?;
    let mut offset = 0;
    for statement in sql.split_inclusive(|b| *b == b'\n') {
        let mut prefix = vec![0u8; offset];
        let err = layout
            .load(&case.groups, &case.stats, None, &mut prefix.as_mut_slice())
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
    let err = layout.gather(&case.stats, &mut io::sink()).unwrap_err();
    assert!(err.to_string().contains("缺少索引角色"));
    Ok(())
}

#[test]
fn comparison_and_pack_propagate_short_writes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("case.json");
    pack_example().run(&mut fs::File::create(&path)?)?;
    let compare = Action::Compare {
        case: path,
        layout: example("datagen.toml"),
        snapshot: example("snapshot.toml"),
        groups: example("groups.csv"),
        runtime: None,
    };
    for action in [pack_example(), compare] {
        let mut prefix = [0u8; 16];
        let error = action.run(&mut prefix.as_mut_slice()).unwrap_err();
        assert!(error.downcast_ref::<serde_json::Error>().unwrap().is_io());
        assert_eq!(prefix[0], b'{');
    }
    Ok(())
}

#[test]
fn packing_reports_duplicate_plan_headers_and_unmapped_columns() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let plan = dir.path().join("plan.csv");
    fs::write(&plan, "ID,id\n1,2\n")?;
    let mut action = pack_example();
    if let Action::Pack { incident_plan, .. } = &mut action {
        *incident_plan = Some(plan);
    }
    let err = action.run(&mut io::sink()).unwrap_err();
    assert!(err.to_string().contains("plan.csv"));
    assert!(format!("{err:#}").contains("表头为空或重复"));

    let mut layout = Layout::read(&example("datagen.toml"))?;
    layout.filter_a = "ABSENT".into();
    let snapshot = Snapshot::from_file(&example("snapshot.toml"))?;
    let err = stats(&snapshot, &layout).err().unwrap();
    assert!(err.to_string().contains("缺少布局中的列"));
    Ok(())
}

#[test]
fn legacy_package_still_matches_the_example_after_loading() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let layout = example("datagen.toml");
    let mut profile = Vec::new();
    Action::Profile {
        layout: layout.clone(),
    }
    .run(&mut profile)?;
    assert!(String::from_utf8(profile)?.contains("DENSE_RANK"));
    let mut bytes = Vec::new();
    pack_example().run(&mut bytes)?;
    let mut data: Case = serde_json::from_slice(&bytes)?;
    data.version = 1;
    data.stats[1].columns.insert(
        0,
        ColumnStats {
            distinct: Some(2),
            nulls: Some(0),
            bucket_counts: vec![],
        },
    );
    let case = dir.path().join("legacy.json");
    fs::write(&case, serde_json::to_vec(&data)?)?;
    let mut sql = Vec::new();
    Action::Sql {
        case: case.clone(),
        layout: layout.clone(),
        stats_after: Some(0),
    }
    .run(&mut sql)?;
    assert!(sql.starts_with(b"CALL SP_TAB_STAT_INIT"));
    let mut report = Vec::new();
    Action::Compare {
        case,
        layout,
        snapshot: example("snapshot.toml"),
        groups: example("groups.csv"),
        runtime: None,
    }
    .run(&mut report)?;
    let result: serde_json::Value = serde_json::from_slice(&report)?;
    assert_eq!(result["compared_stats_equal"], true);
    assert_eq!(result["groups_equal"], true);
    Ok(())
}
