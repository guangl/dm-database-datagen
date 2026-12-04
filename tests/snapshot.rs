use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

use anyhow::Result;
use serde_json::Value;

const EXAMPLE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/orders.snapshot.json"
);

fn preview(path: &Path) -> Result<Output> {
    Ok(Command::new(env!("CARGO_BIN_EXE_datagen"))
        .args(["from-sql", "--snapshot"])
        .arg(path)
        .args(["--scale", "0.5"])
        .env("JAVA_HOME", path.join("not-a-jdk"))
        .env_remove("DM_SOURCE_JDBC_URL")
        .env_remove("DM_TARGET_JDBC_URL")
        .output()?)
}

#[test]
fn reads_a_real_jar_export_offline() -> Result<()> {
    let result = preview(Path::new(EXAMPLE))?;
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let report: Value = serde_json::from_slice(&result.stdout)?;
    assert_eq!(report["mode"], "preview");
    assert!(report["generation_error"].is_null());
    assert_eq!(report["planned_rows"][0]["rows"], 2);
    assert_eq!(report["planned_rows"][1]["rows"], 20);
    assert!(!report["source_plan"]["rows"].as_array().unwrap().is_empty());
    assert!(report["target_plan"].is_null());
    Ok(())
}

#[test]
fn keeps_the_export_when_the_report_path_matches_it() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("snapshot.json");
    let original = fs::read(EXAMPLE)?;
    fs::write(&path, &original)?;
    let alias = dir.path().join("alias.json");
    fs::hard_link(&path, &alias)?;
    for output in [&path, &alias] {
        let result = Command::new(env!("CARGO_BIN_EXE_datagen"))
            .args(["from-sql", "--snapshot"])
            .arg(&path)
            .arg("--output")
            .arg(output)
            .output()?;
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains("报告路径与输入快照相同"));
        assert_eq!(fs::read(output)?, original);
    }
    Ok(())
}

#[test]
fn rejects_an_unknown_version_and_incomplete_metadata() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("快照.json");
    let mut snapshot: Value = serde_json::from_str(&fs::read_to_string(EXAMPLE)?)?;
    snapshot["format_version"] = 2.into();
    fs::write(&path, serde_json::to_vec(&snapshot)?)?;
    let result = preview(&path)?;
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("版本"));
    snapshot["format_version"] = 1.into();
    snapshot["tables"].as_array_mut().unwrap().pop();
    fs::write(&path, serde_json::to_vec(&snapshot)?)?;
    let result = preview(&path)?;
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("缺少表"));
    Ok(())
}

#[test]
fn inconsistent_metadata_fails_before_generation() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("snapshot.json");
    let base: Value = serde_json::from_slice(&fs::read(EXAMPLE)?)?;
    for (pointer, replacement, message) in [
        ("/default_schema", "".into(), "默认模式"),
        (
            "/source_plan/rows",
            serde_json::json!([]),
            "源执行计划不完整",
        ),
        ("/roots", serde_json::json!([]), "基表列表"),
        ("/tables/0/columns", serde_json::json!([]), "列为空或重复"),
        ("/tables/0/ddl", "".into(), "DDL"),
    ] {
        let mut data = base.clone();
        *data.pointer_mut(pointer).unwrap() = replacement;
        fs::write(&path, serde_json::to_vec(&data)?)?;
        let result = preview(&path)?;
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains(message));
    }
    Ok(())
}
