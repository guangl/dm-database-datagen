use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::Layout;
use crate::snapshot::ExecutionPlan;

#[derive(Serialize, Deserialize, PartialEq)]
pub(super) struct Node {
    level: u32,
    operation: String,
    table: Option<usize>,
    index: Option<usize>,
    scan: Option<String>,
    estimate: Option<u64>,
}

impl Layout {
    fn table_role(&self, name: &str) -> Result<usize> {
        [self.parent.name.as_str(), self.child.name.as_str()]
            .iter()
            .position(|&table| table == name)
            .context("计划表未映射")
    }

    fn index_role(&self, name: &str) -> Result<usize> {
        let name = name
            .strip_suffix("[is_global(0)]")
            .or_else(|| name.strip_suffix("[is_global(1)]"))
            .unwrap_or(name);
        self.indexes
            .iter()
            .position(|index| index == name)
            .context("索引未映射")
    }
}

// Never copy arbitrary operation names, scan descriptions or source identifiers.
fn operation(value: Option<&str>) -> Result<String> {
    let op = value.context("缺少算子")?;
    ensure!(
        matches!(
            op,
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
        "未收录的算子，停止打包"
    );
    Ok(op.to_owned())
}

pub(super) fn nodes(plan: &ExecutionPlan, layout: &Layout) -> Result<Vec<Node>> {
    ensure!(!plan.rows.is_empty(), "执行计划为空");
    // Resolve column positions once. Each row is checked before indexing.
    let position = |name: &str| {
        plan.columns
            .iter()
            .position(|c| c == name)
            .context("缺少执行计划列")
    };
    let level = position("LEVEL_ID")?;
    let op = position("OPERATION")?;
    let table = position("TAB_NAME")?;
    let index = position("IDX_NAME")?;
    let scan_type = position("SCAN_TYPE")?;
    let estimate = position("ROW_NUMS")?;
    plan.rows
        .iter()
        .map(|row| {
            ensure!(row.len() == plan.columns.len(), "执行计划列数错误");
            let field = |i: usize| row[i].as_deref().filter(|s| !s.is_empty() && *s != "NULL");
            let scan = field(scan_type);
            ensure!(
                matches!(scan, None | Some("ASC" | "DESC")),
                "未收录的扫描类型"
            );
            Ok(Node {
                level: field(level).context("缺少层级")?.parse()?,
                operation: operation(field(op))?,
                table: field(table)
                    .map(|name| layout.table_role(name))
                    .transpose()?,
                index: field(index)
                    .map(|name| layout.index_role(name))
                    .transpose()?,
                scan: scan.map(str::to_owned),
                estimate: field(estimate).map(str::parse).transpose()?,
            })
        })
        .collect()
}

pub(super) fn differences(baseline: &[Node], target: &[Node]) -> Vec<Value> {
    (0..baseline.len().max(target.len()))
        .filter(|&i| baseline.get(i) != target.get(i))
        .map(|i| {
            json!({
                "position": i,
                "baseline": baseline.get(i),
                "target": target.get(i),
            })
        })
        .collect()
}
