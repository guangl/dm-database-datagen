use std::{
    env,
    ffi::OsString,
    path::{Path, PathBuf},
    process::Command,
    sync::Mutex,
};

use anyhow::{Result, ensure};

#[test]
fn requires_exactly_one_input() -> Result<()> {
    for args in [
        vec![],
        vec!["--sql", "SELECT 1", "--sql-file", "-"],
        vec!["--sql", "SELECT 1", "--snapshot", "a.json"],
    ] {
        let result = Command::new(env!("CARGO_BIN_EXE_datagen"))
            .arg("from-sql")
            .args(args)
            .output()?;
        assert_eq!(result.status.code(), Some(2));
        assert!(String::from_utf8(result.stderr)?.contains("--sql"));
    }
    Ok(())
}

fn jdk_tool(name: &str) -> PathBuf {
    env::var_os("JAVA_HOME")
        .filter(|x| !x.is_empty())
        .map(|home| {
            PathBuf::from(home)
                .join("bin")
                .join(format!("{name}{}", env::consts::EXE_SUFFIX))
        })
        .unwrap_or_else(|| name.into())
}

fn live(case: &str) -> Result<()> {
    // DM can deadlock on the shared catalog when both fixtures CREATE SCHEMA concurrently.
    static LIVE_DDL: Mutex<()> = Mutex::new(());
    let _guard = LIVE_DDL.lock().expect("live test lock");
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let work = tempfile::tempdir()?;
    let jar = root.join("jdbc/datagen-jdbc.jar");
    let javac = Command::new(jdk_tool("javac"))
        .args(["-encoding", "UTF-8", "-cp"])
        .arg(&jar)
        .arg("-d")
        .arg(work.path())
        .arg(root.join("tests/fixtures/jdbc/JdbcLive.java"))
        .status()?;
    ensure!(javac.success(), "compile JDBC test fixture");
    let cp: OsString = env::join_paths([work.path(), &jar])?;
    let status = Command::new(jdk_tool("java"))
        .args(["-Dfile.encoding=UTF-8", "-cp"])
        .arg(cp)
        .args(["datagen.JdbcLive", case, env!("CARGO_BIN_EXE_datagen")])
        .arg(jar)
        .arg(work.path())
        .status()?;
    ensure!(status.success(), "JDBC regression {case} failed");
    Ok(())
}

#[test]
#[ignore = "requires JDK and independent DM_SOURCE_JDBC_* / DM_TARGET_JDBC_* databases"]
fn preview_load_join_and_reject_a_second_load() -> Result<()> {
    live("load")
}

#[test]
#[ignore = "requires JDK and independent DM_SOURCE_JDBC_* / DM_TARGET_JDBC_* databases"]
fn rolls_back_parent_and_child_rows_together() -> Result<()> {
    live("rollback")
}
