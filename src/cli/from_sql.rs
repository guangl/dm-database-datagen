use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use clap::{ArgGroup, Args};
use serde::Serialize;
use tokio::io::{AsyncRead, AsyncReadExt};

use crate::{
    cli::write_buffered,
    query::Analysis,
    query::input::decode_sql,
    snapshot::model::{Table, TableName},
    snapshot::{ExecutionPlan, Snapshot},
    synthesize::Generator,
};

#[derive(Args)]
#[command(group(ArgGroup::new("input").required(true).args(["sql", "sql_file", "snapshot"])))]
pub struct Options {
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
    pub fn check_output(&self, output: &Path) -> Result<()> {
        // Preserve the original SQL or snapshot when writing a report.
        if let Some(input) = self.snapshot.as_ref().or(self.sql_file.as_ref())
            && output.try_exists()?
            && input.try_exists()?
        {
            ensure!(
                !same_file::is_same_file(input, output).context("核对输入与输出文件失败")?,
                "输出不能覆盖输入文件"
            );
        }
        Ok(())
    }
}

#[derive(Serialize)]
struct RowCount {
    table: TableName,
    rows: usize,
}

#[derive(Serialize)]
struct DataRow<'a> {
    table: &'a TableName,
    values: Vec<Option<String>>,
}

#[derive(Serialize)]
struct Report {
    mode: &'static str,
    query: Analysis,
    tables: Vec<Table>,
    source_plan: ExecutionPlan,
    planned_rows: Vec<RowCount>,
    warnings: Vec<String>,
    generation_error: Option<String>,
    target_plan: Option<ExecutionPlan>,
}

async fn read_sql(
    sql: Option<String>,
    file: Option<PathBuf>,
    mut stdin: impl AsyncRead + Unpin,
) -> Result<String> {
    match (sql, file) {
        (Some(sql), None) => Ok(sql),
        (None, Some(path)) if path == Path::new("-") => {
            let mut bytes = Vec::new();
            stdin
                .read_to_end(&mut bytes)
                .await
                .context("从标准输入读取 SQL 失败")?;
            decode_sql(bytes)
        }
        (None, Some(path)) => {
            let bytes = tokio::fs::read(&path)
                .await
                .with_context(|| format!("读取 SQL 文件 {} 失败", path.display()))?;
            decode_sql(bytes).with_context(|| format!("解码 SQL 文件 {} 失败", path.display()))
        }
        _ => bail!("需要 --sql、--sql-file 或 --snapshot"),
    }
}

pub async fn run(options: Options, file: Option<std::fs::File>) -> Result<()> {
    ensure!(
        options.scale.is_finite() && options.scale > 0.0,
        "--scale 必须是正有限数"
    );
    ensure!(options.max_rows > 0, "--max-rows 必须大于零");
    let Some(ref snapshot_path) = options.snapshot else {
        let sql = read_sql(options.sql, options.sql_file, tokio::io::stdin()).await?;
        let analysis = crate::query::analyze(&sql, &options.schema)?;
        return write_buffered(file, move |out| {
            Ok(serde_json::to_writer_pretty(out, &analysis)?)
        })
        .await;
    };
    let snapshot = Snapshot::read(snapshot_path).await?;
    write_buffered(file, move |out| write_snapshot(snapshot, options, out)).await
}

fn write_snapshot(
    snapshot: Snapshot,
    options: Options,
    out: &mut dyn std::io::Write,
) -> Result<()> {
    log::info!("分析查询和 {} 张表的统计信息", snapshot.tables.len());
    let analysis = snapshot.analyze()?;
    let tables = &snapshot.tables;
    let generator = Generator::new(
        tables,
        options.scale,
        options.max_rows,
        options.fallback_rows,
        options.seed,
        &analysis,
    );
    let mut planned_rows = Vec::new();
    let mut warnings = Vec::new();
    let mut generation_error = None;

    match generator {
        Ok(generator) => {
            for &i in generator.order() {
                let rows = generator.row_count(i);
                log::debug!("表 {} 计划生成 {rows} 行", tables[i].name);
                planned_rows.push(RowCount {
                    table: tables[i].name.clone(),
                    rows,
                });
            }
            warnings.extend_from_slice(generator.warnings());
            if !warnings.is_empty() {
                log::warn!("生成计划有 {} 条警告，详见报告 warnings", warnings.len());
            }
            if options.rows {
                for &table in generator.order() {
                    for index in 0..generator.row_count(table) {
                        let row = DataRow {
                            table: &tables[table].name,
                            values: generator.row(table, index)?,
                        };
                        serde_json::to_writer(&mut *out, &row)?;
                        writeln!(out)?;
                    }
                }
                return Ok(());
            }
        }
        Err(error) if !options.rows => {
            log::warn!("无法生成测试行，详见报告 generation_error");
            generation_error = Some(format!("{error:#}"));
        }
        Err(error) => return Err(error),
    }
    let report = Report {
        mode: "preview",
        query: analysis,
        tables: snapshot.tables,
        source_plan: snapshot.source_plan,
        planned_rows,
        warnings,
        generation_error,
        target_plan: None,
    };
    serde_json::to_writer_pretty(&mut *out, &report)?;
    Ok(writeln!(out)?)
}

#[cfg(test)]
mod tests;
