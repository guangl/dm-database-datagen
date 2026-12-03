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
fn jdbc_failure_keeps_existing_report_and_surfaces_the_error() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let report = dir.path().join("report.json");
    fs::write(&report, "existing report")?;
    let mut command = datagen();
    command
        .args(["from-sql", "--snapshot"])
        .arg(SNAPSHOT)
        .args(["--apply", "--output"])
        .arg(&report)
        .env("JAVA_HOME", dir.path().join("missing-jdk"));
    for level in ["off", "error"] {
        let result = command.env("DATAGEN_LOG_LEVEL", level).output()?;
        assert!(!result.status.success());
        assert!(result.stdout.is_empty());
        let diagnostic = String::from_utf8(result.stderr)?;
        assert!(diagnostic.contains("Java"), "{diagnostic}");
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

#[cfg(unix)]
#[test]
fn jdbc_apply_receives_the_complete_spool_and_returns_its_plan() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir()?;
    let bin = dir.path().join("bin");
    fs::create_dir(&bin)?;
    let java = bin.join("java");
    fs::write(
        &java,
        r#"#!/bin/sh
set -eu
while [ "$#" -gt 0 ]; do
    case "$1" in
        --rows) rows=$2; shift ;;
        --manifest) manifest=$2; shift ;;
        --out) out=$2; shift ;;
    esac
    shift
done
test -s "$manifest"
test "$(wc -l < "$rows")" -eq 22
echo "child process stdout"
echo '{"columns":["OP"],"rows":[["fixture-plan"]]}' > "$out"
"#,
    )?;
    fs::set_permissions(&java, fs::Permissions::from_mode(0o700))?;
    let result = datagen()
        .args(["from-sql", "--snapshot"])
        .arg(SNAPSHOT)
        .args(["--apply", "--scale", "0.5"])
        .env("JAVA_HOME", dir.path())
        .output()?;
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let report: Value = serde_json::from_slice(&result.stdout)?;
    assert_eq!(report["target_plan"]["rows"][0][0], "fixture-plan");
    Ok(())
}
