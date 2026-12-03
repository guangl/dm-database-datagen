use std::{
    fs::File,
    io::{self, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};
use clap::{ArgGroup, Args};
use serde::Serialize;

use crate::{
    jdbc::Bridge,
    model::{Table, TableName},
    query::Analysis,
    snapshot::{ExecutionPlan, Snapshot},
    sql_input::read_sql,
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
    /// 读取 JDBC JAR 导出的 JSON 快照，可在离开源库后使用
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
    /// 通过 JDBC 在 DM_TARGET_JDBC_URL 指向的测试库创建对象并写入数据
    #[arg(long)]
    apply: bool,
}

impl Options {
    pub fn check_output(&self, output: &Path) -> Result<()> {
        // A report cannot be imported as a snapshot. Keep the reusable input intact.
        if let Some(input) = &self.snapshot
            && output.try_exists()?
            && input.try_exists()?
        {
            ensure!(
                !same_file::is_same_file(input, output).context("核对快照与报告的文件身份失败")?,
                "报告路径与输入快照相同"
            );
        }
        Ok(())
    }
}

#[derive(Serialize)]
struct RowCount<'a> {
    table: &'a TableName,
    rows: usize,
}

#[derive(Serialize)]
struct Report<'a> {
    mode: &'static str,
    query: &'a Analysis,
    tables: &'a [Table],
    source_plan: &'a ExecutionPlan,
    planned_rows: Vec<RowCount<'a>>,
    warnings: Vec<String>,
    generation_error: Option<String>,
    target_plan: Option<ExecutionPlan>,
}

pub fn run(options: Options, mut output: impl Write) -> Result<()> {
    ensure!(
        options.scale.is_finite() && options.scale > 0.0,
        "--scale 必须是正有限数"
    );
    ensure!(options.max_rows > 0, "--max-rows 必须大于零");
    let bridge = (options.snapshot.is_none() || options.apply)
        .then(Bridge::new)
        .transpose()?;
    let snapshot = if let Some(file) = options.snapshot {
        Snapshot::read(&file)?
    } else {
        let sql = match (options.sql, options.sql_file) {
            (Some(sql), None) => sql,
            (None, Some(path)) if path == Path::new("-") => {
                read_sql(io::stdin().lock()).context("从标准输入读取 SQL 失败")?
            }
            (None, Some(path)) => {
                let file = File::open(&path)
                    .with_context(|| format!("打开 SQL 文件 {} 失败", path.display()))?;
                read_sql(file).with_context(|| format!("读取 SQL 文件 {} 失败", path.display()))?
            }
            _ => bail!("需要 --sql、--sql-file 或 --snapshot"),
        };
        bridge.as_ref().expect("SQL input uses JDBC").export(&sql)?
    };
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
    let mut report = Report {
        mode: if options.apply { "applied" } else { "preview" },
        query: &analysis,
        tables,
        source_plan: &snapshot.source_plan,
        planned_rows: vec![],
        warnings: vec![],
        generation_error: None,
        target_plan: None,
    };
    match generator {
        Ok(generator) => {
            report.planned_rows = generator
                .order()
                .iter()
                .map(|&i| RowCount {
                    table: &tables[i].name,
                    rows: generator.row_count(i),
                })
                .collect();
            report.warnings.extend_from_slice(generator.warnings());
            if options.apply {
                report.target_plan = Some(
                    bridge
                        .as_ref()
                        .expect("apply uses JDBC")
                        .apply(&snapshot, &generator)?,
                );
            }
        }
        Err(error) if !options.apply => report.generation_error = Some(format!("{error:#}")),
        Err(error) => return Err(error),
    }
    serde_json::to_writer_pretty(&mut output, &report).map_err(io::Error::from)?;
    writeln!(output)?;
    Ok(())
}
