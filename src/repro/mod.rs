//! Only counts, role numbers and approved plan fields cross the reproduction boundary.
//! Production and test sites supply their own names through a local layout.
mod plan;
mod sql;
mod stats;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    files::{extension, json as read, records},
    model::TableName,
    snapshot::{ExecutionPlan, Snapshot},
};

use plan::Node;
use stats::TableStats;

const CASE_VERSION: u32 = 2;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Layout {
    parent: TableName,
    child: TableName,
    parent_id: String,
    child_id: String,
    foreign_key: String,
    filter_a: String,
    filter_b: String,
    // Position in these lists is the portable identity of an access path.
    indexes: Vec<String>,
}

impl Layout {
    pub(crate) fn read(path: &Path) -> Result<Self> {
        let layout: Self = if extension(path, "toml") {
            #[derive(Deserialize)]
            struct LayoutFile {
                layout: Layout,
            }
            let file: LayoutFile = toml::from_str(&std::fs::read_to_string(path)?)
                .map_err(|_| anyhow::anyhow!("{} 中的 [layout] 配置无效", path.display()))?;
            file.layout
        } else {
            read(path)?
        };
        layout.validate()?;
        Ok(layout)
    }

    pub(crate) fn validate(&self) -> Result<()> {
        ensure!(
            self.parent.name != self.child.name
                && self.filter_a != self.filter_b
                && self.parent_id != self.filter_a
                && self.parent_id != self.filter_b
                && self.child_id != self.foreign_key,
            "布局中的角色需要不同的表和列"
        );
        ensure!(
            self.indexes
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                == self.indexes.len(),
            "重复索引角色"
        );
        Ok(())
    }

    fn stat_columns(&self) -> [(&TableName, Vec<&str>); 2] {
        [
            (
                &self.parent,
                vec![&self.parent_id, &self.filter_a, &self.filter_b],
            ),
            (&self.child, vec![&self.foreign_key]),
        ]
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
struct Group {
    #[serde(alias = "A")]
    a: u64,
    #[serde(alias = "B")]
    b: u64,
    #[serde(alias = "FANOUT")]
    fanout: u64,
    #[serde(alias = "PARENTS")]
    parents: u64,
}

fn validate_groups(mut rows: Vec<Group>) -> Result<Vec<Group>> {
    rows.sort_unstable();
    let mut parents = 0u64;
    let mut children = 0u64;
    for g in &rows {
        ensure!(
            g.a <= i64::MAX as u64 && g.b <= i64::MAX as u64 && g.parents > 0,
            "无效分组"
        );
        parents = parents.checked_add(g.parents).context("父表过大")?;
        children = children
            .checked_add(g.fanout.checked_mul(g.parents).context("明细数溢出")?)
            .context("明细表过大")?;
    }
    ensure!(
        parents <= i64::MAX as u64 && children <= i64::MAX as u64,
        "合成键超出 BIGINT 范围"
    );
    ensure!(
        rows.windows(2)
            .all(|w| (w[0].a, w[0].b, w[0].fanout) != (w[1].a, w[1].b, w[1].fanout)),
        "重复分组"
    );
    Ok(rows)
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Case {
    runtime: Option<Vec<RuntimeNode>>,
    version: u32,
    incident_plan: bool,
    groups: Vec<Group>,
    stats: Vec<TableStats>,
    plan: Vec<Node>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RuntimeNode {
    actual_rows: Option<u64>,
    elapsed_us: Option<u64>,
    spill_bytes: Option<u64>,
}

fn runtime(path: Option<&Path>, n: usize) -> Result<Option<Vec<RuntimeNode>>> {
    let Some(p) = path else { return Ok(None) };
    let rows: Vec<RuntimeNode> = records(p, &["actual_rows", "elapsed_us", "spill_bytes"])?;
    ensure!(rows.len() == n, "实测指标与计划节点数不同");
    Ok(Some(rows))
}

/// The same input set is used to capture a baseline and measure the target.
pub(crate) struct Sources {
    pub snapshot: PathBuf,
    pub groups: PathBuf,
    pub incident_plan: Option<PathBuf>,
    pub runtime: Option<PathBuf>,
}

impl Sources {
    pub(crate) fn paths(&self) -> impl Iterator<Item = &Path> {
        [self.snapshot.as_path(), self.groups.as_path()]
            .into_iter()
            .chain(self.incident_plan.as_deref())
            .chain(self.runtime.as_deref())
    }

    pub(crate) fn capture(&self, layout: &Layout) -> Result<Case> {
        let snapshot = Snapshot::from_file(&self.snapshot)?;
        let groups = records(&self.groups, &["a", "b", "fanout", "parents"])?;
        let incident = self
            .incident_plan
            .as_deref()
            .map(ExecutionPlan::read)
            .transpose()?;
        let plan = plan::nodes(incident.as_ref().unwrap_or(&snapshot.source_plan), layout)?;
        Ok(Case {
            runtime: runtime(self.runtime.as_deref(), plan.len())?,
            version: CASE_VERSION,
            incident_plan: incident.is_some(),
            groups: validate_groups(groups)?,
            stats: stats::collect(&snapshot, layout)?,
            plan,
        })
    }
}

impl Case {
    pub(crate) fn read(path: &Path) -> Result<Self> {
        let mut case: Self = read(path)?;
        ensure!(
            matches!(case.version, 1 | CASE_VERSION),
            "不支持的复现包版本"
        );
        case.groups = validate_groups(case.groups)?;
        Ok(case)
    }

    pub(crate) fn compare(mut self, target: &Self) -> Result<Value> {
        if self.version == 1 {
            stats::upgrade_v1(&mut self.stats)?;
        }
        Ok(json!({
            "incident_plan": self.incident_plan,
            "baseline_runtime": self.runtime,
            "target_runtime": target.runtime,
            "operator_differences": plan::differences(&self.plan, &target.plan),
            "compared_stats_equal": self.stats == target.stats,
            "baseline_stats": self.stats,
            "target_stats": target.stats,
            "groups_equal": self.groups == target.groups,
        }))
    }
}
