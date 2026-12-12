//! Offline two-table reproduction. Only counts and mapped plan fields leave the source site.
mod plan;
mod sql;
mod stats;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::path::Path;

use crate::snapshot::{
    ExecutionPlan, Snapshot,
    files::{extension, json as read, records},
    model::TableName,
};
use plan::{Node, RuntimeNode, nodes, runtime};
use stats::{TableStats, stats, validate_stats};

#[derive(Deserialize, Serialize)]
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
        let l = self;
        let names = [
            &l.parent.schema,
            &l.parent.name,
            &l.child.schema,
            &l.child.name,
            &l.parent_id,
            &l.child_id,
            &l.foreign_key,
            &l.filter_a,
            &l.filter_b,
        ];
        ensure!(
            names
                .into_iter()
                .chain(&l.indexes)
                .all(|s| !s.trim().is_empty() && !s.contains(char::is_control)),
            "布局中的表、列、模式和索引名称不能为空或包含控制字符"
        );
        ensure!(
            l.parent.name != l.child.name
                && l.filter_a != l.filter_b
                && l.parent_id != l.filter_a
                && l.parent_id != l.filter_b
                && l.child_id != l.foreign_key,
            "布局中的角色需要不同的表和列"
        );
        ensure!(
            l.indexes
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                == l.indexes.len(),
            "重复索引角色"
        );
        Ok(())
    }

    fn stat_columns(&self) -> [(&TableName, Vec<&String>); 2] {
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

fn read_groups(path: &Path) -> Result<Vec<Group>> {
    groups(records(path, &["a", "b", "fanout", "parents"])?)
}

fn groups(mut rows: Vec<Group>) -> Result<Vec<Group>> {
    rows.sort();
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

impl Case {
    pub(crate) fn pack(
        layout: &Layout,
        snapshot: &Path,
        groups: &Path,
        incident_plan: Option<&Path>,
        metrics: Option<&Path>,
    ) -> Result<Self> {
        let snapshot = Snapshot::read(snapshot)?;
        let historical = incident_plan.map(ExecutionPlan::read).transpose()?;
        let plan = nodes(historical.as_ref().unwrap_or(&snapshot.source_plan), layout)?;
        Ok(Self {
            version: 2,
            incident_plan: historical.is_some(),
            groups: read_groups(groups)?,
            stats: stats(&snapshot, layout)?,
            runtime: runtime(metrics, plan.len())?,
            plan,
        })
    }

    /// Upgrade the legacy child statistics once, then validate the whole case
    /// before either comparison or the first byte of a load script.
    pub(crate) fn read(path: &Path, layout: &Layout) -> Result<Self> {
        let mut case: Self = read(path)?;
        ensure!(matches!(case.version, 1 | 2), "不支持的复现包版本");
        if case.version == 1 {
            let child = case.stats.get_mut(1).context("旧版复现包缺少明细表统计")?;
            ensure!(child.columns.len() == 2, "旧版明细表列统计格式错误");
            child.columns.remove(0);
            case.version = 2;
        }
        case.groups = groups(case.groups)?;
        validate_stats(&case.stats, layout)?;
        ensure!(!case.plan.is_empty(), "复现包中的执行计划为空");
        for node in &case.plan {
            node.validate(layout)?;
        }
        ensure!(
            case.runtime
                .as_ref()
                .is_none_or(|rows| rows.len() == case.plan.len()),
            "实测指标与计划节点数不同"
        );
        Ok(case)
    }

    pub(crate) fn compare(
        self,
        layout: &Layout,
        snapshot: &Path,
        groups: &Path,
        metrics: Option<&Path>,
    ) -> Result<Comparison> {
        let snapshot = Snapshot::read(snapshot)?;
        let target = nodes(&snapshot.source_plan, layout)?;
        let target_runtime = runtime(metrics, target.len())?;
        let target_stats = stats(&snapshot, layout)?;
        Ok(Comparison {
            incident_plan: self.incident_plan,
            baseline_runtime: self.runtime,
            target_runtime,
            operator_differences: plan::differences(self.plan, target),
            compared_stats_equal: self.stats == target_stats,
            baseline_stats: self.stats,
            target_stats,
            groups_equal: self.groups == read_groups(groups)?,
        })
    }
}

#[derive(Serialize)]
pub(crate) struct Comparison {
    baseline_runtime: Option<Vec<RuntimeNode>>,
    baseline_stats: Vec<TableStats>,
    compared_stats_equal: bool,
    groups_equal: bool,
    incident_plan: bool,
    operator_differences: Vec<plan::Difference>,
    target_runtime: Option<Vec<RuntimeNode>>,
    target_stats: Vec<TableStats>,
}
