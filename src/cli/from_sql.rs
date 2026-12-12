mod report;

use std::{
    borrow::Cow,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use crate::{
    query::{self, input::decode_sql},
    snapshot::Snapshot,
    synthesize::Generator,
};
use anyhow::{Context, Result, ensure};
use clap::{ArgGroup, Args};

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
    pub(super) fn input(&self) -> Option<&Path> {
        self.snapshot
            .as_deref()
            .or_else(|| self.sql_file.as_deref().filter(|p| *p != Path::new("-")))
    }

    pub(super) fn run(&self, out: &mut dyn Write) -> Result<()> {
        ensure!(
            self.scale.is_finite() && self.scale > 0.0,
            "--scale 必须是正有限数"
        );
        ensure!(self.max_rows > 0, "--max-rows 必须大于零");
        if let Some(path) = &self.snapshot {
            let data = Snapshot::read(path)?;
            log::info!("分析查询和 {} 张表的统计信息", data.tables.len());
            let generator = Generator::new(
                &data.tables,
                self.scale,
                self.max_rows,
                self.fallback_rows,
                self.seed,
                &data.query,
            );
            return report::write(&data, generator, self.rows, out);
        }
        let sql = self.read_sql()?;
        let analysis = query::analyze(&sql, &self.schema)?;
        Ok(serde_json::to_writer_pretty(out, &analysis)?)
    }

    fn read_sql(&self) -> Result<Cow<'_, str>> {
        read_sql(
            self.sql.as_deref(),
            self.sql_file.as_deref(),
            io::stdin().lock(),
        )
    }
}
fn read_sql<'a>(
    inline: Option<&'a str>,
    path: Option<&Path>,
    mut stdin: impl Read,
) -> Result<Cow<'a, str>> {
    ensure!(
        inline.is_some() != path.is_some(),
        "需要 --sql、--sql-file 或 --snapshot"
    );
    if let Some(sql) = inline {
        return Ok(sql.into());
    }
    let path = path.context("需要 --sql、--sql-file 或 --snapshot")?;
    let bytes = if path == Path::new("-") {
        let mut bytes = Vec::new();
        stdin
            .read_to_end(&mut bytes)
            .context("从标准输入读取 SQL 失败")?;
        bytes
    } else {
        std::fs::read(path).with_context(|| format!("读取 SQL 文件 {} 失败", path.display()))?
    };
    Ok(decode_sql(bytes)
        .with_context(|| format!("解码 SQL 文件 {} 失败", path.display()))?
        .into())
}

#[cfg(test)]
mod tests;
