use std::{fs, path::Path, process::Command};

use anyhow::{Result, ensure};
use serde_json::{Value, json};

fn run(dir: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let output = Command::new(env!("CARGO_BIN_EXE_datagen"))
        .current_dir(dir)
        .env_remove("DATAGEN_LOG_LEVEL")
        .args(args)
        .output()?;
    ensure!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(output.stdout)
}

#[test]
fn capture_resolves_config_paths_and_protects_optional_inputs() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let source = root.join("source");
    fs::create_dir(&source)?;
    run(&source, &["init"])?;
    let config = source.join("datagen.toml");
    let options = "incident_plan = \"plan.csv\"\nruntime = \"metrics.csv\"\n";
    fs::write(
        &config,
        format!("{options}{}", fs::read_to_string(&config)?),
    )?;
    fs::write(
        source.join("plan.csv"),
        "LEVEL_ID,OPERATION,TAB_NAME,IDX_NAME,SCAN_TYPE,ROW_NUMS\n0,CSCN2,ORDERS,,,9\n",
    )?;
    fs::write(
        source.join("metrics.csv"),
        "actual_rows,elapsed_us,spill_bytes\n7,12,\n",
    )?;

    let capture = ["capture", "-c", "source/datagen.toml"];
    run(root, &capture)?;
    let bytes = fs::read(source.join("case.json"))?;
    let case: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(case["incident_plan"], true);
    assert_eq!(case["plan"][0]["estimate"], 9);
    assert_eq!(
        case["runtime"],
        json!([{"actual_rows": 7, "elapsed_us": 12, "spill_bytes": null}])
    );

    let override_output = |name| run(root, &["capture", "-c", "source/datagen.toml", "-o", name]);
    override_output("override.json")?;
    assert_eq!(fs::read(root.join("override.json"))?, bytes);
    for name in ["plan.csv", "metrics.csv"] {
        let original = fs::read(source.join(name))?;
        fs::hard_link(source.join(name), root.join(name))?;
        let error = override_output(name).unwrap_err();
        assert!(error.to_string().contains("覆盖输入"), "{error}");
        assert_eq!(fs::read(root.join(name))?, original);
    }
    Ok(())
}

fn captured_example() -> Result<(tempfile::TempDir, Value)> {
    let dir = tempfile::tempdir()?;
    run(dir.path(), &["init"])?;
    run(dir.path(), &["capture"])?;
    let case = serde_json::from_slice(&fs::read(dir.path().join("case.json"))?)?;
    Ok((dir, case))
}

const COMPARE: &[&str] = &[
    "repro",
    "compare",
    "--case",
    "case.json",
    "--layout",
    "datagen.toml",
    "--snapshot",
    "snapshot.toml",
    "--groups",
    "groups.csv",
];

#[test]
fn compare_keeps_unmatched_nodes_and_separate_runtime_metrics() -> Result<()> {
    let (dir, case) = captured_example()?;
    let root = dir.path();
    let last = &case["plan"][2];
    fs::write(root.join("target.json"), r#"[{}, {}, {"actual_rows": 42}]"#)?;

    for (count, expected) in [
        (2, json!({"position": 2, "baseline": null, "target": last})),
        (4, json!({"position": 3, "baseline": last, "target": null})),
    ] {
        let mut baseline = case.clone();
        baseline["plan"]
            .as_array_mut()
            .unwrap()
            .resize(count, last.clone());
        baseline["runtime"] = Value::Array(vec![json!({"actual_rows": 7}); count]);
        fs::write(root.join("case.json"), serde_json::to_vec(&baseline)?)?;
        let args = [COMPARE, &["--runtime", "target.json"]].concat();
        let report: Value = serde_json::from_slice(&run(root, &args)?)?;
        assert_eq!(report["operator_differences"], json!([expected]));
        assert_eq!(report["baseline_runtime"].as_array().unwrap().len(), count);
        assert_eq!(report["baseline_runtime"][0]["actual_rows"], 7);
        assert_eq!(report["target_runtime"][2]["actual_rows"], 42);
    }
    Ok(())
}

#[test]
fn compare_rejects_incomplete_legacy_stats_and_unknown_versions() -> Result<()> {
    let (dir, mut case) = captured_example()?;
    let root = dir.path();
    // v1 requires the child ID column in addition to the foreign key.
    for (version, message) in [(1, "旧版明细表列统计"), (99, "不支持的复现包版本")]
    {
        case["version"] = version.into();
        fs::write(root.join("case.json"), serde_json::to_vec(&case)?)?;
        let error = run(root, COMPARE).unwrap_err();
        assert!(error.to_string().contains(message), "{error}");
    }
    Ok(())
}

#[test]
fn stats_error_does_not_replace_an_existing_load_script() -> Result<()> {
    let (dir, mut case) = captured_example()?;
    let root = dir.path();
    // Force buffered INSERTs to reach the staging file before statistics fail.
    case["groups"][0]["fanout"] = 2048.into();
    case["stats"][0]["indexes"] = json!([{"role": 0}]);
    fs::write(root.join("case.json"), serde_json::to_vec(&case)?)?;
    let script = root.join("load.sql");
    fs::write(&script, "existing script")?;
    let file_count = fs::read_dir(root)?.count();
    let args = [
        "repro",
        "sql",
        "--case",
        "case.json",
        "--layout",
        "datagen.toml",
        "-o",
        "load.sql",
    ];
    let error = run(root, &args).unwrap_err();
    assert!(error.to_string().contains("缺少索引角色"), "{error}");
    assert_eq!(fs::read_to_string(script)?, "existing script");
    assert_eq!(fs::read_dir(root)?.count(), file_count);
    Ok(())
}

#[test]
fn pack_rejects_an_unknown_snapshot_version() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    run(root, &["init"])?;
    let mut snapshot: Value = serde_json::from_str(include_str!("../examples/snapshot.json"))?;
    snapshot["format_version"] = 99.into();
    fs::write(root.join("future.json"), serde_json::to_vec(&snapshot)?)?;
    let args = [
        "repro",
        "pack",
        "--layout",
        "datagen.toml",
        "--snapshot",
        "future.json",
        "--groups",
        "groups.csv",
    ];
    let error = run(root, &args).unwrap_err();
    assert!(error.to_string().contains("版本"), "{error}");
    Ok(())
}
