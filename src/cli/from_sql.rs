mod report;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use clap::{ArgGroup, Args};
use tokio::io::AsyncReadExt;

use super::output::Output;
use crate::{
    query::{self, input::decode_sql},
    snapshot::Snapshot,
    synthesize::Generator,
};

#[derive(Args)]
#[command(group(ArgGroup::new("input").required(true).args(["sql", "sql_file", "snapshot"])))]
pub(super) struct Options {
    /// 一条 SELECT 查询，支持 WITH
    #[arg(long)]
    sql: Option<String>,
    /// 从文件读取 UTF-8 或带 BOM 的 UTF-16 查询，使用 - 从标准输入读取
    #[arg(long, value_name = "PATH")]
    sql_file: Option<PathBuf>,
    /// 读取包含 SQL、表结构、统计信息和执行计划的 TOML 或 JSON 快照
    #[arg(long, value_name = "FILE")]
    snapshot: Option<PathBuf>,
    /// 按源表行数缩放
    #[arg(long, default_value_t = 1.0)]
    scale: f64,
    /// 每张表最多生成的行数
    #[arg(long, default_value_t = 10_000)]
    max_rows: usize,
    /// 未收集行数统计时采用的源表行数，仍参与缩放
    #[arg(long)]
    fallback_rows: Option<usize>,
    /// 固定种子可重复生成相同数据
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// 将合成的测试行按依赖顺序输出为 NDJSON
    #[arg(long, requires = "snapshot")]
    rows: bool,
    /// 单独分析 SQL 时未限定表名所属的模式
    #[arg(long, conflicts_with = "snapshot", default_value = "")]
    schema: String,
}

impl Options {
    pub(super) async fn run(self, path: Option<&Path>) -> Result<()> {
        let input = self.snapshot.as_deref().or(self.sql_file.as_deref());
        let output = Output::new(path, input)?;
        ensure!(
            self.scale.is_finite() && self.scale > 0.0,
            "--scale 必须是正有限数"
        );
        ensure!(self.max_rows > 0, "--max-rows 必须大于零");
        if let Some(snapshot) = self.snapshot {
            return output
                .buffered(move |out| {
                    let snapshot = Snapshot::from_file(&snapshot)?;
                    log::info!("分析查询和 {} 张表的统计信息", snapshot.tables.len());
                    let data = snapshot.analyze()?;
                    let generator = Generator::new(
                        &data.tables,
                        self.scale,
                        self.max_rows,
                        self.fallback_rows,
                        self.seed,
                        &data.query,
                    );
                    report::write(&data, generator, self.rows, out)
                })
                .await;
        }
        let sql = match (self.sql, self.sql_file) {
            (Some(sql), None) => sql,
            (None, Some(path)) => read_sql(&path).await?,
            _ => bail!("需要 --sql、--sql-file 或 --snapshot"),
        };
        output
            .buffered(move |out| {
                let analysis = query::analyze(&sql, &self.schema)?;
                Ok(serde_json::to_writer_pretty(out, &analysis)?)
            })
            .await
    }
}

async fn read_sql(path: &Path) -> Result<String> {
    if path == Path::new("-") {
        let mut bytes = Vec::new();
        tokio::io::stdin()
            .read_to_end(&mut bytes)
            .await
            .context("从标准输入读取 SQL 失败")?;
        return decode_sql(bytes);
    }
    let bytes = tokio::fs::read(path)
        .await
        .with_context(|| format!("读取 SQL 文件 {} 失败", path.display()))?;
    decode_sql(bytes).with_context(|| format!("解码 SQL 文件 {} 失败", path.display()))
}
