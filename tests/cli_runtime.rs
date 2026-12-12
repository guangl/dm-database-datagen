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
fn refuses_a_directory_as_output_and_keeps_existing_files() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("existing.txt");
    fs::write(&file, "keep")?;
    let result = datagen()
        .args(["generate", "-o"])
        .arg(dir.path())
        .output()?;
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("普通文件"));
    assert_eq!(fs::read_to_string(file)?, "keep");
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
