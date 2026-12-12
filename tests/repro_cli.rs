//! Public CLI contract for portable cases, including failures on stdout.
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

use anyhow::Result;
use serde_json::{Value, json};

fn datagen(dir: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_datagen"));
    cmd.current_dir(dir).env("DATAGEN_LOG_LEVEL", "off");
    cmd
}

fn demo() -> Result<(tempfile::TempDir, Value)> {
    let dir = tempfile::tempdir()?;
    for command in ["init", "capture"] {
        let result = datagen(dir.path()).arg(command).output()?;
        assert!(result.status.success(), "{:?}", result.stderr);
    }
    let case = serde_json::from_slice(&fs::read(dir.path().join("case.json"))?)?;
    Ok((dir, case))
}

fn reject(output: Output, expected: &str) {
    assert!(
        !output.status.success(),
        "accepted invalid input for {expected}"
    );
    assert!(output.stdout.is_empty(), "partial output for {expected}");
    let diagnostic = String::from_utf8_lossy(&output.stderr);
    assert!(diagnostic.contains(expected), "{diagnostic}");
    assert!(!diagnostic.contains("panicked"), "{diagnostic}");
}

const SQL: &[&str] = &[
    "repro",
    "sql",
    "--layout",
    "datagen.toml",
    "--case",
    "case.json",
];
const COMPARE: &[&str] = &[
    "repro",
    "compare",
    "--layout",
    "datagen.toml",
    "--case",
    "case.json",
    "--snapshot",
    "snapshot.toml",
    "--groups",
    "groups.csv",
];

#[test]
fn invalid_case_fails_before_any_sql_or_report_and_preserves_output_files() -> Result<()> {
    let (dir, original) = demo()?;
    let dir = dir.path();
    let dest = dir.join("load.sql");
    fs::write(&dest, "previous")?;
    for (pointer, value, message) in [
        ("/version", json!(99), "版本"),
        ("/stats", json!([]), "表统计"),
        ("/stats/1/columns", json!([]), "列统计"),
        ("/stats/0/indexes", json!([{"role": 0}]), "索引角色"),
        ("/plan", json!([]), "计划为空"),
        ("/plan/0/operation", json!("unknown"), "未收录的算子"),
        ("/plan/0/table", json!(2), "计划表未映射"),
        ("/plan/0/index", json!(0), "索引未映射"),
        ("/runtime", json!([]), "节点数不同"),
        ("/groups/0/fanout", json!(u64::MAX), "BIGINT"),
    ] {
        let mut case = original.clone();
        *case.pointer_mut(pointer).unwrap() = value;
        fs::write(dir.join("case.json"), serde_json::to_vec(&case)?)?;
        for command in [SQL, COMPARE] {
            reject(datagen(dir).args(command).output()?, message);
        }
        reject(
            datagen(dir).args(SQL).args(["-o", "load.sql"]).output()?,
            message,
        );
        assert_eq!(fs::read_to_string(&dest)?, "previous");
    }
    Ok(())
}

#[test]
fn capture_requires_all_column_and_index_roles() -> Result<()> {
    let (dir, original) = demo()?;
    let dir = dir.path();
    let config = dir.join("datagen.toml");
    let template = fs::read_to_string(&config)?;
    for (key, value, message) in [
        ("child_id = \"ID\"", "child_id = \"MISSING\"", "明细主键列"),
        ("filter_a = \"TENANT\"", "filter_a = \"\"", "不能为空"),
        ("indexes = []", "indexes = [\"IX_MISSING\"]", "缺少布局索引"),
    ] {
        fs::write(&config, template.replace(key, value))?;
        reject(datagen(dir).arg("capture").output()?, message);
        let case: Value = serde_json::from_slice(&fs::read(dir.join("case.json"))?)?;
        assert_eq!(case, original);
    }
    Ok(())
}

#[test]
fn json_snapshot_and_incident_plan_reject_ambiguous_headers() -> Result<()> {
    let (dir, _) = demo()?;
    let dir = dir.path();
    let mut snapshot: Value = serde_json::from_str(include_str!("../examples/snapshot.json"))?;
    let plan = &mut snapshot["source_plan"];
    plan["columns"]
        .as_array_mut()
        .unwrap()
        .push(json!(" operation "));
    for row in plan["rows"].as_array_mut().unwrap() {
        row.as_array_mut().unwrap().push(json!("unknown"));
    }
    fs::write(dir.join("plan.json"), serde_json::to_vec(plan)?)?;
    fs::write(dir.join("snapshot.json"), serde_json::to_vec(&snapshot)?)?;
    let mut pack = datagen(dir);
    pack.args([
        "repro",
        "pack",
        "--layout",
        "datagen.toml",
        "--groups",
        "groups.csv",
        "--snapshot",
    ]);
    reject(pack.arg("snapshot.json").output()?, "表头为空或重复");
    let config = dir.join("datagen.toml");
    let template = fs::read_to_string(&config)?;
    fs::write(config, format!("incident_plan = \"plan.json\"\n{template}"))?;
    reject(datagen(dir).arg("capture").output()?, "表头为空或重复");
    Ok(())
}

#[test]
fn comparison_keeps_added_and_removed_plan_nodes() -> Result<()> {
    let (dir, mut case) = demo()?;
    let dir = dir.path();
    let last = case["plan"].as_array_mut().unwrap().pop().unwrap();
    for longer in [false, true] {
        if longer {
            case["plan"]
                .as_array_mut()
                .unwrap()
                .extend([last.clone(), last.clone()]);
        }
        fs::write(dir.join("case.json"), serde_json::to_vec(&case)?)?;
        let output = datagen(dir).args(COMPARE).output()?;
        assert!(output.status.success());
        let report: Value = serde_json::from_slice(&output.stdout)?;
        let diff = &report["operator_differences"];
        let expected = if longer {
            json!([{"position": 3, "baseline": last, "target": null}])
        } else {
            json!([{"position": 2, "baseline": null, "target": last}])
        };
        assert_eq!(diff, &expected);
    }
    Ok(())
}
