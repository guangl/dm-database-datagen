use std::{
    env,
    fs::{self, File},
    io::{BufReader, BufWriter, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use anyhow::{Context, Result, ensure};
use serde::Serialize;
use tempfile::TempDir;

use crate::{
    model::Table,
    snapshot::{ExecutionPlan, FORMAT_VERSION, Snapshot},
    synthesize::Generator,
};

pub const JAR: &[u8] = include_bytes!("../jdbc/datagen-jdbc.jar");

pub struct Bridge {
    work: TempDir,
    jar: PathBuf,
}

impl Bridge {
    pub fn new() -> Result<Self> {
        let mut builder = tempfile::Builder::new();
        builder.prefix("datagen-jdbc-");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(fs::Permissions::from_mode(0o700));
        }
        let work = builder.tempdir().context("创建 JDBC 临时工作目录失败")?;
        let jar = work.path().join("datagen-jdbc.jar");
        fs::write(&jar, JAR)?;
        Ok(Self { work, jar })
    }

    fn invoke(&self, action: &str, files: &[(&str, &Path)]) -> Result<()> {
        let java = env::var_os("JAVA_HOME")
            .filter(|v| !v.is_empty())
            .map(|home| {
                PathBuf::from(home).join("bin").join(if cfg!(windows) {
                    "java.exe"
                } else {
                    "java"
                })
            })
            .unwrap_or_else(|| PathBuf::from("java"));
        let mut command = Command::new(java);
        command
            .args(["-Dfile.encoding=UTF-8", "-jar"])
            .arg(&self.jar)
            .arg(action);
        for (flag, path) in files {
            command.arg(flag).arg(path);
        }
        // Each process receives the credentials for its own connection only.
        let unused = if action == "export" {
            "DM_TARGET_JDBC_"
        } else {
            "DM_SOURCE_JDBC_"
        };
        for key in ["URL", "USER", "PASSWORD"] {
            command.env_remove(format!("{unused}{key}"));
        }
        let status = command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .status()
            .context("无法启动 Java，请设置 JAVA_HOME 或将 java 加入 PATH")?;
        ensure!(status.success(), "JDBC {action} 失败（{status}）");
        Ok(())
    }

    pub fn export(&self, sql: &str) -> Result<Snapshot> {
        let input = self.work.path().join("query.sql");
        let snapshot = self.work.path().join("snapshot.json");
        fs::write(&input, sql)?;
        self.invoke("export", &[("--sql-file", &input), ("--out", &snapshot)])?;
        Snapshot::read(&snapshot)
    }

    pub fn apply(&self, snapshot: &Snapshot, generator: &Generator<'_>) -> Result<ExecutionPlan> {
        #[derive(Serialize)]
        struct Manifest<'a> {
            format_version: u32,
            source_db_id: &'a str,
            default_schema: &'a str,
            sql: &'a str,
            tables: &'a [Table],
            order: &'a [usize],
            row_counts: Vec<usize>,
        }

        let manifest_path = self.work.path().join("manifest.json");
        let rows_path = self.work.path().join("rows.ndjson");
        let plan_path = self.work.path().join("target-plan.json");
        let manifest = Manifest {
            format_version: FORMAT_VERSION,
            source_db_id: &snapshot.source_db_id,
            default_schema: &snapshot.default_schema,
            sql: &snapshot.sql,
            tables: &snapshot.tables,
            order: generator.order(),
            row_counts: (0..snapshot.tables.len())
                .map(|i| generator.row_count(i))
                .collect(),
        };
        let mut manifest_file = BufWriter::new(File::create(&manifest_path)?);
        serde_json::to_writer(&mut manifest_file, &manifest)?;
        manifest_file.flush()?;
        drop(manifest_file);
        {
            let mut rows = BufWriter::new(File::create(&rows_path)?);
            for &i in generator.order() {
                for j in 0..generator.row_count(i) {
                    serde_json::to_writer(&mut rows, &generator.row(i, j)?)?;
                    rows.write_all(b"\n")?;
                }
            }
            rows.flush()?;
        }
        self.invoke(
            "apply",
            &[
                ("--manifest", &manifest_path),
                ("--rows", &rows_path),
                ("--out", &plan_path),
            ],
        )?;
        serde_json::from_reader(BufReader::new(File::open(&plan_path)?))
            .context("测试数据已写入，读取测试库执行计划失败")
    }
}
