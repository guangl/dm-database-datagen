use std::io::Write;

use anyhow::Result;
use serde::Serialize;

use crate::{
    model::{Table, TableName},
    query::Analysis,
    snapshot::{AnalyzedSnapshot, ExecutionPlan},
    synthesize::Generator,
};

#[derive(Serialize)]
struct RowCount<'a> {
    table: &'a TableName,
    rows: usize,
}

#[derive(Serialize)]
struct DataRow<'a> {
    table: &'a TableName,
    values: Vec<Option<String>>,
}

#[derive(Serialize)]
struct Report<'a> {
    mode: &'static str,
    query: &'a Analysis,
    tables: &'a [Table],
    source_plan: &'a ExecutionPlan,
    planned_rows: Vec<RowCount<'a>>,
    warnings: &'a [String],
    generation_error: Option<String>,
    target_plan: Option<ExecutionPlan>,
}

pub(super) fn write(
    data: &AnalyzedSnapshot,
    generator: Result<Generator<'_>>,
    rows: bool,
    out: &mut dyn Write,
) -> Result<()> {
    if let Ok(plan) = &generator {
        for &i in plan.order() {
            log::debug!(
                "表 {} 计划生成 {} 行",
                data.tables[i].name,
                plan.row_count(i)
            );
        }
        if !plan.warnings().is_empty() {
            log::warn!(
                "生成计划有 {} 条警告，详见报告 warnings",
                plan.warnings().len()
            );
        }
    }

    // A planning error is part of the preview, but must fail a row export.
    if rows {
        return write_rows(&data.tables, &generator?, out);
    }
    let mut report = Report {
        mode: "preview",
        query: &data.query,
        tables: &data.tables,
        source_plan: &data.source_plan,
        planned_rows: Vec::new(),
        warnings: &[],
        generation_error: None,
        target_plan: None,
    };
    match &generator {
        Ok(plan) => {
            report.warnings = plan.warnings();
            report.planned_rows = plan
                .order()
                .iter()
                .map(|&i| RowCount {
                    table: &data.tables[i].name,
                    rows: plan.row_count(i),
                })
                .collect();
        }
        Err(error) => {
            log::warn!("无法生成测试行，详见报告 generation_error");
            report.generation_error = Some(format!("{error:#}"));
        }
    }
    serde_json::to_writer_pretty(&mut *out, &report)?;
    Ok(writeln!(out)?)
}

fn write_rows(tables: &[Table], plan: &Generator<'_>, out: &mut dyn Write) -> Result<()> {
    for &table in plan.order() {
        for index in 0..plan.row_count(table) {
            let row = DataRow {
                table: &tables[table].name,
                values: plan.row(table, index)?,
            };
            serde_json::to_writer(&mut *out, &row)?;
            writeln!(out)?;
        }
    }
    Ok(())
}
