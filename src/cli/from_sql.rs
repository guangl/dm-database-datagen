use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use clap::{ArgGroup, Args};
use serde::Serialize;
use tokio::io::AsyncReadExt;

use crate::{
    jdbc::Bridge,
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
struct RowCount {
    table: TableName,
    rows: usize,
}

#[derive(Serialize)]
pub struct Report {
    mode: &'static str,
    query: Analysis,
    tables: Vec<Table>,
    source_plan: ExecutionPlan,
    planned_rows: Vec<RowCount>,
    warnings: Vec<String>,
    generation_error: Option<String>,
    target_plan: Option<ExecutionPlan>,
}

pub async fn run(options: Options) -> Result<Report> {
    ensure!(
        options.scale.is_finite() && options.scale > 0.0,
        "--scale 必须是正有限数"
    );
    ensure!(options.max_rows > 0, "--max-rows 必须大于零");
    let bridge = if options.snapshot.is_none() || options.apply {
        Some(Bridge::new().await?)
    } else {
        None
    };
    let snapshot = if let Some(file) = options.snapshot {
        log::info!("读取输入快照");
        Snapshot::read(&file).await?
    } else {
        let sql = match (options.sql, options.sql_file) {
            (Some(sql), None) => sql,
            (None, Some(path)) if path == Path::new("-") => {
                let mut bytes = Vec::new();
                tokio::io::stdin()
                    .read_to_end(&mut bytes)
                    .await
                    .context("从标准输入读取 SQL 失败")?;
                decode_sql(bytes)?
            }
            (None, Some(path)) => {
                let bytes = tokio::fs::read(&path)
                    .await
                    .with_context(|| format!("读取 SQL 文件 {} 失败", path.display()))?;
                decode_sql(bytes)
                    .with_context(|| format!("解码 SQL 文件 {} 失败", path.display()))?
            }
            _ => bail!("需要 --sql、--sql-file 或 --snapshot"),
        };
        bridge
            .as_ref()
            .expect("SQL input uses JDBC")
            .export(&sql)
            .await?
    };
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
    let mut target_plan = None;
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
            if options.apply {
                log::info!("开始按外键依赖顺序生成测试行");
                target_plan = Some(
                    bridge
                        .as_ref()
                        .expect("apply uses JDBC")
                        .apply(&snapshot, &generator)
                        .await?,
                );
            }
        }
        Err(error) if !options.apply => {
            log::warn!("无法生成测试行，详见报告 generation_error");
            generation_error = Some(format!("{error:#}"));
        }
        Err(error) => return Err(error),
    }
    Ok(Report {
        mode: if options.apply { "applied" } else { "preview" },
        query: analysis,
        tables: snapshot.tables,
        source_plan: snapshot.source_plan,
        planned_rows,
        warnings,
        generation_error,
        target_plan,
    })
}
