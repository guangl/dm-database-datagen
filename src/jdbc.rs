use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use tempfile::TempDir;
use tokio::{fs::File, io::AsyncWriteExt, process::Command};

use crate::{
    snapshot::model::Table,
    snapshot::{ExecutionPlan, FORMAT_VERSION, Snapshot, read_json},
    synthesize::Generator,
};

pub const JAR: &[u8] = include_bytes!("../jdbc/datagen-jdbc.jar");

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceConnection {
    url: Option<String>,
    user: Option<String>,
    password: Option<String>,
}

pub(crate) fn private_directory(prefix: &str) -> Result<TempDir> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(prefix);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    builder.tempdir().context("创建私有临时目录失败")
}

pub struct Bridge {
    pub source: SourceConnection,
    work: TempDir,
    jar: PathBuf,
}

impl Bridge {
    pub async fn new() -> Result<Self> {
        tokio::task::spawn_blocking(|| {
            let work = private_directory("datagen-jdbc-")?;
            let jar = work.path().join("datagen-jdbc.jar");
            fs::write(&jar, JAR).context("写入 JDBC JAR 失败")?;
            Ok(Self {
                work,
                jar,
                source: SourceConnection::default(),
            })
        })
        .await
        .context("准备 JDBC 工作目录的任务中断")?
    }

    async fn invoke(&self, action: &str, files: &[(&str, &Path)]) -> Result<()> {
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
        let unused = if action != "apply" {
            "DM_TARGET_JDBC_"
        } else {
            "DM_SOURCE_JDBC_"
        };
        for key in ["URL", "USER", "PASSWORD"] {
            command.env_remove(format!("{unused}{key}"));
        }
        if action != "apply" {
            for (key, value) in [
                ("URL", &self.source.url),
                ("USER", &self.source.user),
                ("PASSWORD", &self.source.password),
            ] {
                if let Some(value) = value {
                    command.env(format!("DM_SOURCE_JDBC_{key}"), value);
                }
            }
        }
        let start = Instant::now();
        log::info!("启动 JDBC {action}");
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .context("无法启动 Java，请设置 JAVA_HOME 或将 java 加入 PATH")?;
        let status = loop {
            tokio::select! {
                status = child.wait() => break status,
                _ = tokio::time::sleep(Duration::from_secs(30)) => {
                    log::info!("JDBC {action} 仍在运行，已等待 {} 秒", start.elapsed().as_secs());
                }
            }
        }
        .with_context(|| format!("等待 JDBC {action} 失败"))?;
        let seconds = start.elapsed().as_secs_f64();
        ensure!(
            status.success(),
            "JDBC {action} 失败（{status}），耗时 {seconds:.2} 秒"
        );
        log::info!("JDBC {action} 完成，耗时 {seconds:.2} 秒");
        Ok(())
    }

    pub async fn export(&self, sql: &str) -> Result<Snapshot> {
        let input = self.work.path().join("query.sql");
        let snapshot = self.work.path().join("snapshot.json");
        tokio::fs::write(&input, sql)
            .await
            .context("写入 JDBC 查询文件失败")?;
        self.invoke("export", &[("--sql-file", &input), ("--out", &snapshot)])
            .await?;
        Snapshot::read(&snapshot).await
    }

    pub async fn capture(
        &self,
        sql: &Path,
        layout: &impl Serialize,
        params: &Path,
    ) -> Result<PathBuf> {
        let layout_path = self.work.path().join("layout.json");
        tokio::fs::write(&layout_path, serde_json::to_vec(layout)?).await?;
        let output = self.work.path().join("capture.json");
        self.invoke(
            "capture",
            &[
                ("--sql-file", sql),
                ("--repro-layout", &layout_path),
                ("--params", params),
                ("--out", &output),
            ],
        )
        .await?;
        Ok(output)
    }

    pub async fn apply(
        &self,
        snapshot: &Snapshot,
        generator: &Generator<'_>,
    ) -> Result<ExecutionPlan> {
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
        {
            let mut file = File::create(&manifest_path).await?;
            file.write_all(&serde_json::to_vec(&manifest)?).await?;
            file.flush().await?;
        }
        write_rows(&rows_path, generator)
            .await
            .context("生成 JDBC 测试行文件失败")?;
        self.invoke(
            "apply",
            &[
                ("--manifest", &manifest_path),
                ("--rows", &rows_path),
                ("--out", &plan_path),
            ],
        )
        .await?;
        read_json(&plan_path)
            .await
            .context("测试数据已写入，读取测试库执行计划失败")
    }
}

async fn write_rows(path: &Path, generator: &Generator<'_>) -> Result<()> {
    const BATCH_BYTES: usize = 64 * 1024;
    let mut rows = File::create(path).await?;
    let mut batch = Vec::with_capacity(BATCH_BYTES);
    for (position, &table) in generator.order().iter().enumerate() {
        let count = generator.row_count(table);
        log::debug!(
            "生成表 {}/{} 的 {} 行测试数据",
            position + 1,
            generator.order().len(),
            count
        );
        for row in 0..count {
            serde_json::to_writer(&mut batch, &generator.row(table, row)?)?;
            batch.push(b'\n');
            if batch.len() >= BATCH_BYTES {
                rows.write_all(&batch).await?;
                batch.clear();
            }
        }
    }
    rows.write_all(&batch).await?;
    rows.flush().await?;
    Ok(())
}
