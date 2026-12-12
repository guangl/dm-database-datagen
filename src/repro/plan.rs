use super::Layout;
use crate::snapshot::{ExecutionPlan, files::records};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Serialize, Deserialize, PartialEq, Debug)]
pub(super) struct Node {
    level: u32,
    operation: String,
    table: Option<usize>,
    index: Option<usize>,
    scan: Option<String>,
    estimate: Option<u64>,
}

impl Node {
    pub(super) fn validate(&self, layout: &Layout) -> Result<()> {
        // Fail closed: a vendor extension or free text requires explicit support.
        ensure!(
            matches!(
                self.operation.as_str(),
                "NSET2"
                    | "PRJT2"
                    | "BLKUP2"
                    | "SSEK2"
                    | "CSCN2"
                    | "SSCN"
                    | "SSEK"
                    | "HASH2"
                    | "HAGR2"
                    | "SORT3"
                    | "SLCT2"
                    | "NEST LOOP INNER JOIN2"
                    | "HASH2 INNER JOIN"
                    | "MERGE INNER JOIN3"
                    | "PARALLEL"
                    | "CSEK2"
            ),
            "未收录的算子"
        );

        ensure!(
            matches!(self.scan.as_deref(), None | Some("ASC" | "DESC")),
            "未收录的扫描类型"
        );
        ensure!(self.table.is_none_or(|role| role < 2), "计划表未映射");
        ensure!(
            self.index.is_none_or(|role| role < layout.indexes.len()),
            "索引未映射"
        );
        Ok(())
    }
}

pub(super) fn nodes(plan: &ExecutionPlan, l: &Layout) -> Result<Vec<Node>> {
    // The snapshot loader has already checked row widths and header uniqueness.
    let column = |key: &str| {
        plan.columns
            .iter()
            .position(|v| v.trim().eq_ignore_ascii_case(key))
            .with_context(|| format!("缺少执行计划列 {key}"))
    };
    let level = column("LEVEL_ID")?;
    let operation = column("OPERATION")?;
    let table_name = column("TAB_NAME")?;
    let index_name = column("IDX_NAME")?;
    let scan = column("SCAN_TYPE")?;
    let estimate = column("ROW_NUMS")?;
    plan.rows
        .iter()
        .map(|row| {
            let field = |i: usize| row[i].as_deref().filter(|s| !s.is_empty() && *s != "NULL");
            let table = field(table_name)
                .map(|name| {
                    [&l.parent.name, &l.child.name]
                        .iter()
                        .position(|n| n.as_str() == name)
                        .context("计划表未映射")
                })
                .transpose()?;
            let index = field(index_name)
                .map(|name| {
                    let name = name
                        .strip_suffix("[is_global(0)]")
                        .or_else(|| name.strip_suffix("[is_global(1)]"))
                        .unwrap_or(name);
                    l.indexes
                        .iter()
                        .position(|v| v == name)
                        .context("索引未映射")
                })
                .transpose()?;

            let node = Node {
                level: field(level).context("缺少层级")?.parse()?,
                operation: field(operation).context("缺少算子")?.into(),
                table,
                index,
                scan: field(scan).map(str::to_owned),
                estimate: field(estimate).map(str::parse).transpose()?,
            };
            node.validate(l)?;
            Ok(node)
        })
        .collect()
}

#[derive(Serialize)]
pub(super) struct Difference {
    baseline: Option<Node>,
    position: usize,
    target: Option<Node>,
}

pub(super) fn differences(baseline: Vec<Node>, target: Vec<Node>) -> Vec<Difference> {
    let length = baseline.len().max(target.len());
    let mut baseline = baseline.into_iter();
    let mut target = target.into_iter();
    (0..length)
        .filter_map(|position| {
            let baseline = baseline.next();
            let target = target.next();
            (baseline != target).then_some(Difference {
                position,
                baseline,
                target,
            })
        })
        .collect()
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RuntimeNode {
    actual_rows: Option<u64>,
    elapsed_us: Option<u64>,
    spill_bytes: Option<u64>,
}

pub(super) fn runtime(path: Option<&Path>, n: usize) -> Result<Option<Vec<RuntimeNode>>> {
    let Some(p) = path else { return Ok(None) };
    let rows: Vec<RuntimeNode> = records(p, &["actual_rows", "elapsed_us", "spill_bytes"])?;
    ensure!(rows.len() == n, "实测指标与计划节点数不同");
    Ok(Some(rows))
}
