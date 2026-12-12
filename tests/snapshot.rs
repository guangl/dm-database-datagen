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
        .output()?)
}

#[test]
fn reads_the_order_snapshot_offline() -> Result<()> {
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
        assert!(String::from_utf8_lossy(&result.stderr).contains("输出不能覆盖输入文件"));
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

#[test]
fn toml_and_json_distinguish_public_dual_from_a_local_table() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let toml = dir.path().join("demo.toml");
    let json = dir.path().join("demo.json");
    let mut export: Value = serde_json::from_str(include_str!("../examples/snapshot.json"))?;
    export["sql"] = "SELECT * FROM ORDERS CROSS JOIN ITEMS CROSS JOIN DUAL".into();
    let mut source = include_str!("../examples/snapshot.toml")
        .replace("WHERE o.TENANT", "CROSS JOIN DUAL WHERE o.TENANT");
    for local in [false, true] {
        if local {
            let name = serde_json::json!({"schema":"APP","name":"DUAL"});
            export["roots"].as_array_mut().unwrap().push(name.clone());
            export["tables"]
                .as_array_mut()
                .unwrap()
                .push(serde_json::json!({
                    "name": name, "ddl": "CREATE TABLE DUAL (X INT)", "rows": 1,
                    "columns": [{"name": "X", "data_type": "INT", "nullable": false}]
                }));
            source.push_str(
                r#"
[[tables]]
name = { schema = "APP", name = "DUAL" }
ddl = "CREATE TABLE DUAL (X INT)"
rows = 1
columns = [{ name = "X", data_type = "INT", nullable = false }]
"#,
            );
        }
        fs::write(&json, serde_json::to_vec(&export)?)?;
        fs::write(&toml, &source)?;
        for path in [&json, &toml] {
            let output = preview(path)?;
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let report: Value = serde_json::from_slice(&output.stdout)?;
            let tables = report["query"]["tables"].as_array().unwrap();
            assert_eq!(tables.iter().any(|t| t["name"] == "DUAL"), local);
            assert_eq!(tables.len(), if local { 3 } else { 2 });
        }
    }
    Ok(())
}

#[test]
fn toml_distinguishes_public_dual_from_real_tables_and_rejects_unused_tables() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let input = dir.path().join("snapshot.toml");
    let source = include_str!("../examples/snapshot.toml");
    for (sql, local_name, expected_tables) in [
        ("SELECT * FROM APP.ITEMS CROSS JOIN DUAL", "ORDERS", 1),
        ("SELECT * FROM APP.ITEMS CROSS JOIN DUAL", "DUAL", 2),
        ("SELECT * FROM APP.ITEMS CROSS JOIN OTHER.DUAL", "ORDERS", 2),
    ] {
        let mut data: toml::Table = toml::from_str(source)?;
        data["sql"] = sql.into();
        data["tables"][0]["name"]["name"] = local_name.into();
        data["tables"][1]["foreign_keys"][0]["parent"]["name"] = local_name.into();
        if sql.contains("OTHER.") {
            data["tables"][0]["name"]["name"] = "DUAL".into();
            data["tables"][0]["name"]["schema"] = "OTHER".into();
            data["tables"][1]["foreign_keys"][0]["parent"] = data["tables"][0]["name"].clone();
        }
        fs::write(&input, toml::to_string(&data)?)?;
        let output = preview(&input)?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let report: Value = serde_json::from_slice(&output.stdout)?;
        assert_eq!(
            report["query"]["tables"].as_array().unwrap().len(),
            expected_tables
        );
    }
    let mut data: toml::Table = toml::from_str(source)?;
    data["sql"] = "SELECT * FROM APP.ORDERS".into();
    fs::write(&input, toml::to_string(&data)?)?;
    let output = preview(&input)?;
    assert!(!output.status.success());
    assert!(String::from_utf8(output.stderr)?.contains("未引用的表"));
    Ok(())
}
