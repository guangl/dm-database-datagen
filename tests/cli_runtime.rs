use std::{
    fs,
    process::{Command, Stdio},
};

use anyhow::Result;
use serde_json::Value;

const SNAPSHOT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/orders.snapshot.json"
);

fn datagen() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_datagen"));
    command.env_remove("DATAGEN_LOG_LEVEL");
    command
}

#[test]
fn generate_keeps_sql_identical_across_log_levels() -> Result<()> {
    let args = ["generate", "--rows", "2"];
    let normal = datagen().args(args).output()?;
    assert!(normal.status.success());
    assert!(String::from_utf8(normal.stderr)?.contains("INFO"));
    assert_eq!(
        std::str::from_utf8(&normal.stdout)?,
        "INSERT INTO \"DM_DATAGEN\" (ID, NAME) VALUES (1, 'row_1');\n\
         INSERT INTO \"DM_DATAGEN\" (ID, NAME) VALUES (2, 'row_2');\n"
    );

    let mut command = datagen();
    command.env("DATAGEN_LOG_LEVEL", "off").args(args);
    let quiet = command.output()?;
    assert!(quiet.status.success());
    assert!(quiet.stderr.is_empty());
    assert_eq!(quiet.stdout, normal.stdout);

    let explicit = command.args(["--log-level", "info"]).output()?;
    assert!(explicit.status.success());
    assert!(String::from_utf8(explicit.stderr)?.contains("INFO"));
    assert_eq!(explicit.stdout, normal.stdout);
    Ok(())
}

#[test]
fn preview_logs_a_warning_and_reports_the_planning_error_as_json() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let input = dir.path().join("missing-stats.json");
    let mut snapshot: Value = serde_json::from_slice(&fs::read(SNAPSHOT)?)?;
    snapshot["tables"][0]["rows"] = Value::Null;
    fs::write(&input, serde_json::to_vec(&snapshot)?)?;

    let result = datagen()
        .args(["from-sql", "--log-level", "warn", "--snapshot"])
        .arg(input)
        .output()?;
    assert!(result.status.success());
    let logs = String::from_utf8(result.stderr)?;
    assert!(logs.contains("WARN"), "{logs}");
    assert!(!logs.contains("INFO"), "{logs}");
    let report: Value = serde_json::from_slice(&result.stdout)?;
    assert!(
        report["generation_error"]
            .as_str()
            .unwrap()
            .contains("--fallback-rows")
    );
    Ok(())
}

#[test]
fn downstream_closing_the_sql_pipe_is_success() -> Result<()> {
    let mut child = datagen()
        .args(["--log-level", "off", "generate", "--rows", "100000"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    drop(child.stdout.take());
    let result = child.wait_with_output()?;
    assert!(result.status.success(), "{:?}", result.stderr);
    assert!(result.stderr.is_empty());
    Ok(())
}

#[test]
fn invalid_snapshot_keeps_existing_report_and_surfaces_the_error() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let report = dir.path().join("report.json");
    fs::write(&report, "existing report")?;
    let mut command = datagen();
    command
        .args(["from-sql", "--snapshot"])
        .arg(dir.path().join("missing.json"))
        .arg("--output")
        .arg(&report);
    for level in ["off", "error"] {
        let result = command.env("DATAGEN_LOG_LEVEL", level).output()?;
        assert!(!result.status.success());
        assert!(result.stdout.is_empty());
        let diagnostic = String::from_utf8(result.stderr)?;
        assert!(diagnostic.contains("missing.json"), "{diagnostic}");
        assert_eq!(
            diagnostic.contains("ERROR"),
            level == "error",
            "{diagnostic}"
        );
        assert_eq!(fs::read_to_string(&report)?, "existing report");
        assert_eq!(fs::read_dir(dir.path())?.count(), 1);
    }
    Ok(())
}

#[test]
fn snapshot_rows_are_written_in_dependency_order() -> Result<()> {
    let result = datagen()
        .args([
            "from-sql",
            "--snapshot",
            SNAPSHOT,
            "--rows",
            "--scale",
            "0.5",
        ])
        .output()?;
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let rows = String::from_utf8(result.stdout)?
        .lines()
        .map(serde_json::from_str::<Value>)
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(rows.len(), 22);
    assert!(
        rows[..2]
            .iter()
            .all(|r| r["table"]["name"] == "DEPT" && r["values"].as_array().unwrap().len() == 2)
    );
    assert!(
        rows[2..]
            .iter()
            .all(|r| r["table"]["name"] == "ORDERS" && r["values"].as_array().unwrap().len() == 4)
    );
    Ok(())
}

#[test]
fn sql_file_analysis_uses_the_supplied_schema_and_preserves_input() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let sql = dir.path().join("query.sql");
    fs::write(&sql, "SELECT ID FROM ORDERS WHERE ID=1")?;
    let mut cmd = datagen();
    cmd.args(["from-sql", "--schema", "APP", "--sql-file"])
        .arg(&sql);
    let result = cmd.output()?;
    assert!(result.status.success());
    let analysis: Value = serde_json::from_slice(&result.stdout)?;
    assert_eq!(
        analysis["tables"][0],
        serde_json::json!({"schema":"APP","name":"ORDERS"})
    );
    assert!(!cmd.arg("-o").arg(&sql).status()?.success());
    assert_eq!(fs::read_to_string(sql)?, "SELECT ID FROM ORDERS WHERE ID=1");
    Ok(())
}

#[test]
fn row_export_fails_on_planning_errors_and_keeps_the_previous_file() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let snapshot = dir.path().join("source.json");
    let output = dir.path().join("rows.ndjson");
    let mut data: Value = serde_json::from_slice(&fs::read(SNAPSHOT)?)?;
    data["tables"][0]["rows"] = Value::Null;
    fs::write(&snapshot, serde_json::to_vec(&data)?)?;
    fs::write(&output, "previous rows")?;

    let mut cmd = datagen();
    cmd.args(["from-sql", "--rows", "--snapshot"])
        .arg(&snapshot)
        .arg("-o")
        .arg(&output);
    let failure = cmd.output()?;
    assert!(!failure.status.success());
    assert!(failure.stdout.is_empty());
    assert!(String::from_utf8(failure.stderr)?.contains("--fallback-rows"));
    assert_eq!(fs::read_to_string(&output)?, "previous rows");
    let success = cmd.args(["--fallback-rows", "4"]).output()?;
    assert!(success.status.success());
    assert!(success.stdout.is_empty());
    let rows = fs::read_to_string(&output)?;
    assert_eq!(rows.lines().count(), 44);
    for line in rows.lines() {
        let row: Value = serde_json::from_str(line)?;
        assert!(row["values"].is_array());
    }
    assert_eq!(fs::read_dir(dir.path())?.count(), 2);
    Ok(())
}

#[test]
fn generate_flushes_the_final_batch_and_rejects_a_directory() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let output = dir.path().join("out.sql");
    fs::write(&output, "old")?;
    let mut cmd = datagen();
    cmd.args(["generate", "--rows", "2001"]);
    let expected = cmd.output()?;
    assert!(expected.status.success());
    assert_eq!(
        String::from_utf8_lossy(&expected.stdout).lines().count(),
        2001
    );
    let written = cmd.arg("--output").arg(&output).output()?;
    assert!(written.status.success());
    assert!(written.stdout.is_empty());
    assert_eq!(fs::read(&output)?, expected.stdout);

    let failure = datagen()
        .args(["generate", "-o"])
        .arg(dir.path())
        .output()?;
    assert!(!failure.status.success());
    assert!(String::from_utf8(failure.stderr)?.contains("普通文件"));
    assert_eq!(fs::read_dir(dir.path())?.count(), 1);
    Ok(())
}

#[test]
fn downstream_closing_a_json_stream_is_success() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("large.sql");
    fs::write(&path, format!("SELECT '{}' FROM T", "a".repeat(256 * 1024)))?;
    let mut child = datagen()
        .args(["--log-level", "off", "from-sql", "--sql-file"])
        .arg(&path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    drop(child.stdout.take());
    let result = child.wait_with_output()?;
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(result.stderr.is_empty());
    Ok(())
}

#[test]
fn inline_stdin_and_utf16_file_resolve_the_same_predicates() -> Result<()> {
    use std::io::Write;
    let dir = tempfile::tempdir()?;
    let sql = "SELECT * FROM 客户 WHERE 编号=(42);";
    let file = dir.path().join("客户.sql");
    let bytes: Vec<_> = std::iter::once(0xfeff)
        .chain(sql.encode_utf16())
        .flat_map(u16::to_le_bytes)
        .collect();
    fs::write(&file, &bytes)?;
    let inline = datagen().args(["from-sql", "--sql", sql]).output()?;
    let disk = datagen()
        .args(["from-sql", "--sql-file"])
        .arg(file)
        .output()?;
    let mut child = datagen()
        .args(["from-sql", "--sql-file", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    child.stdin.take().unwrap().write_all(&bytes)?;
    let pipe = child.wait_with_output()?;
    assert!(inline.status.success() && disk.status.success() && pipe.status.success());
    assert_eq!(inline.stdout, disk.stdout);
    assert_eq!(inline.stdout, pipe.stdout);
    let report: Value = serde_json::from_slice(&inline.stdout)?;
    assert_eq!(report["literals"][0][1], "42");
    Ok(())
}

#[test]
fn init_keeps_existing_input_when_resuming_an_incomplete_setup() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let snapshot = dir.path().join("snapshot.toml");
    fs::write(&snapshot, "user snapshot")?;
    let output = datagen().current_dir(dir.path()).arg("init").output()?;
    assert!(output.status.success());
    assert_eq!(fs::read_to_string(snapshot)?, "user snapshot");
    assert!(dir.path().join("datagen.toml").is_file());
    assert!(dir.path().join("groups.csv").is_file());
    Ok(())
}

#[test]
fn direct_sql_and_invalid_input_diagnostics() -> Result<()> {
    let query = "SELECT * FROM orders";
    let result = datagen().args(["from-sql", "--sql", query]).output()?;
    assert!(result.status.success());
    let analysis: Value = serde_json::from_slice(&result.stdout)?;
    assert_eq!(analysis["sql"], query);

    let dir = tempfile::tempdir()?;
    fs::write(dir.path().join("invalid.sql"), [0xff])?;
    for (args, expected) in [
        (&["--sql", query, "--scale", "NaN"][..], "--scale"),
        (&["--sql-file", "absent.sql"], "读取 SQL 文件 absent.sql"),
        (&["--sql-file", "invalid.sql"], "解码 SQL 文件 invalid.sql"),
        (&["--sql", query, "--sql-file", "invalid.sql"], "--sql-file"),
        (&[], "--sql"),
    ] {
        let result = datagen()
            .current_dir(dir.path())
            .arg("from-sql")
            .args(args)
            .output()?;
        assert!(!result.status.success() && result.stdout.is_empty());
        let error = String::from_utf8(result.stderr)?;
        assert!(error.contains(expected), "{error}");
    }
    Ok(())
}

#[test]
fn planning_failure_does_not_replace_rows_file() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("case.json");
    let mut snapshot: Value = serde_json::from_slice(&fs::read(SNAPSHOT)?)?;
    snapshot["tables"][0]["rows"] = Value::Null;
    fs::write(&path, serde_json::to_vec(&snapshot)?)?;
    let output = dir.path().join("rows.ndjson");
    fs::write(&output, "previous")?;
    let result = datagen()
        .args(["from-sql", "--rows", "--snapshot"])
        .arg(&path)
        .arg("-o")
        .arg(&output)
        .output()?;
    assert!(!result.status.success() && result.stdout.is_empty());
    assert!(String::from_utf8(result.stderr)?.contains("--fallback-rows"));
    assert_eq!(fs::read_to_string(output)?, "previous");
    Ok(())
}

#[test]
fn init_resumes_without_replacing_files_and_rejects_directories() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    fs::write(root.join("snapshot.toml"), "private snapshot")?;
    fs::create_dir(root.join("groups.csv"))?;
    let init = || datagen().current_dir(root).arg("init").output();
    let failed = init()?;
    assert!(!failed.status.success());
    assert!(String::from_utf8(failed.stderr)?.contains("groups.csv"));
    assert!(!root.join("datagen.toml").exists());
    fs::remove_dir(root.join("groups.csv"))?;
    assert!(init()?.status.success());
    assert_eq!(
        fs::read_to_string(root.join("snapshot.toml"))?,
        "private snapshot"
    );
    assert!(root.join("groups.csv").is_file() && root.join("datagen.toml").is_file());
    Ok(())
}

#[test]
fn generate_replaces_files_but_rejects_invalid_destinations() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let output = dir.path().join("demo.sql");
    fs::write(&output, "old")?;
    let write = |path: &std::path::Path| {
        datagen()
            .args(["generate", "--rows", "1", "-o"])
            .arg(path)
            .output()
    };
    assert!(write(&output)?.status.success());
    assert_eq!(
        fs::read_to_string(output)?,
        "INSERT INTO \"DM_DATAGEN\" (ID, NAME) VALUES (1, 'row_1');\n"
    );
    for (path, message) in [
        (dir.path().to_owned(), "普通文件"),
        (
            dir.path().join("missing").join("output.sql"),
            "创建输出文件",
        ),
    ] {
        let result = write(&path)?;
        assert!(!result.status.success());
        assert!(String::from_utf8(result.stderr)?.contains(message));
    }
    Ok(())
}

#[test]
fn missing_capture_config_and_invalid_layout_explain_which_file_failed() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let result = datagen().current_dir(dir.path()).arg("capture").output()?;
    assert!(!result.status.success());
    assert!(String::from_utf8(result.stderr)?.contains("datagen init"));
    fs::write(dir.path().join("bad.toml"), "password='private'")?;
    let result = datagen()
        .current_dir(dir.path())
        .args(["repro", "profile", "--layout", "bad.toml"])
        .output()?;
    assert!(!result.status.success());
    let error = String::from_utf8(result.stderr)?;
    assert!(error.contains("bad.toml") && error.contains("[layout]") && !error.contains("private"));
    Ok(())
}

#[test]
fn capture_resolves_optional_inputs_and_default_output_relative_to_config() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("bundle");
    fs::create_dir(&root)?;
    let config = include_str!("../examples/datagen.toml")
        .replace("output = \"case.json\"", "")
        .replace("# incident_plan", "incident_plan")
        .replace("# runtime", "runtime");
    fs::write(root.join("datagen.toml"), config)?;
    fs::write(
        root.join("snapshot.toml"),
        include_str!("../examples/snapshot.toml"),
    )?;
    fs::write(
        root.join("groups.csv"),
        include_str!("../examples/groups.csv"),
    )?;
    fs::write(
        root.join("incident-plan.csv"),
        "LEVEL_ID,OPERATION,TAB_NAME,IDX_NAME,SCAN_TYPE,ROW_NUMS\n0,CSCN2,ORDERS,,,1\n",
    )?;
    fs::write(
        root.join("metrics.csv"),
        "actual_rows,elapsed_us,spill_bytes\n1,40,0\n",
    )?;
    let capture = || {
        datagen()
            .current_dir(dir.path())
            .args(["capture", "-c", "bundle/datagen.toml"])
            .output()
    };
    let result = capture()?;
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let original = fs::read(root.join("case.json"))?;
    let case: Value = serde_json::from_slice(&original)?;
    assert_eq!(case["incident_plan"], true);
    assert_eq!(case["runtime"][0]["elapsed_us"], 40);
    assert!(!dir.path().join("case.json").exists());

    for (file, invalid) in [
        ("groups.csv", &[0xff][..]),
        ("incident-plan.csv", &[0xff]),
        ("incident-plan.csv", b"ID,id\n1,2\n"),
        ("snapshot.toml", b"not toml"),
    ] {
        let path = root.join(file);
        let saved = fs::read(&path)?;
        fs::write(&path, invalid)?;
        let failed = capture()?;
        assert!(!failed.status.success());
        assert!(String::from_utf8(failed.stderr)?.contains(file));
        assert_eq!(fs::read(root.join("case.json"))?, original);
        fs::write(path, saved)?;
    }
    Ok(())
}

#[test]
fn debug_preview_logs_the_plan_to_stderr() -> Result<()> {
    let output = datagen()
        .args(["--log-level", "debug", "from-sql", "--snapshot", SNAPSHOT])
        .output()?;
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8(output.stderr)?.contains("计划生成"));
    let report: Value = serde_json::from_slice(&output.stdout)?;
    assert!(!report["planned_rows"].as_array().unwrap().is_empty());
    Ok(())
}
