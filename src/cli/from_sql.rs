use std::{
    borrow::Cow,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use clap::{ArgGroup, Args};
use serde::Serialize;

use crate::{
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
    pub fn input(&self) -> Option<&Path> {
        self.snapshot
            .as_deref()
            .or_else(|| self.sql_file.as_deref().filter(|p| *p != Path::new("-")))
    }

    pub fn run(&self, out: &mut dyn Write) -> Result<()> {
        ensure!(
            self.scale.is_finite() && self.scale > 0.0,
            "--scale 必须是正有限数"
        );
        ensure!(self.max_rows > 0, "--max-rows 必须大于零");
        if let Some(path) = &self.snapshot {
            return write_snapshot(Snapshot::read(path)?, self, out);
        }
        let sql = self.read_sql()?;
        let analysis = crate::query::analyze(&sql, &self.schema)?;
        Ok(serde_json::to_writer_pretty(out, &analysis)?)
    }

    fn read_sql(&self) -> Result<Cow<'_, str>> {
        if let Some(sql) = &self.sql {
            return Ok(sql.as_str().into());
        }
        let path = self
            .sql_file
            .as_deref()
            .context("需要 --sql、--sql-file 或 --snapshot")?;
        let bytes = if path == Path::new("-") {
            let mut bytes = Vec::new();
            io::stdin()
                .lock()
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

fn write_snapshot(snapshot: Snapshot, options: &Options, out: &mut dyn Write) -> Result<()> {
    log::info!("分析查询和 {} 张表的统计信息", snapshot.tables.len());
    let analysis = snapshot.query;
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
