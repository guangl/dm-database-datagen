use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use super::Layout;
use crate::{
    model::{Column, Table},
    snapshot::Snapshot,
};

#[derive(Serialize, Deserialize, PartialEq)]
pub(super) struct TableStats {
    rows: Option<u64>,
    blocks: Option<u64>,
    columns: Vec<ColumnStats>,
    pub(super) indexes: Vec<IndexStats>,
}

#[derive(Serialize, Deserialize, PartialEq)]
pub(super) struct IndexStats {
    pub(super) role: usize,
    distinct: Option<u64>,
    leaf_blocks: Option<u64>,
    blevel: Option<u64>,
}

#[derive(Serialize, Deserialize, PartialEq)]
struct ColumnStats {
    distinct: Option<u64>,
    nulls: Option<u64>,
    bucket_counts: Vec<u64>,
}

impl From<&Column> for ColumnStats {
    fn from(column: &Column) -> Self {
        // Bucket labels may contain private values. Export only sorted frequencies.
        let mut bucket_counts: Vec<_> = column.histogram.iter().map(|b| b.count).collect();
        bucket_counts.sort_unstable();
        Self {
            distinct: column.distinct,
            nulls: column.nulls,
            bucket_counts,
        }
    }
}

impl TableStats {
    fn collect(table: &Table, columns: &[&str], indexes: &[String]) -> Result<Self> {
        let columns = columns
            .iter()
            .map(|&name| {
                table
                    .columns
                    .iter()
                    .find(|c| c.name == name)
                    .map(ColumnStats::from)
                    .context("快照缺少布局中的列")
            })
            .collect::<Result<_>>()?;
        let indexes = indexes
            .iter()
            .enumerate()
            .flat_map(|(role, name)| {
                table
                    .indexes
                    .iter()
                    .filter(move |i| &i.name == name)
                    .map(move |index| IndexStats {
                        role,
                        distinct: index.distinct,
                        leaf_blocks: index.leaf_blocks,
                        blevel: index.blevel,
                    })
            })
            .collect();
        Ok(Self {
            rows: table.rows,
            blocks: table.blocks,
            columns,
            indexes,
        })
    }
}

pub(super) fn collect(snapshot: &Snapshot, layout: &Layout) -> Result<Vec<TableStats>> {
    layout
        .stat_columns()
        .into_iter()
        .map(|(name, columns)| {
            let table = snapshot
                .tables
                .iter()
                .find(|t| &t.name == name)
                .context("快照缺少布局中的表")?;
            if name == &layout.child {
                ensure!(
                    table.columns.iter().any(|c| c.name == layout.child_id),
                    "快照缺少布局中的明细主键列 {}",
                    layout.child_id
                );
            }
            TableStats::collect(table, &columns, &layout.indexes)
        })
        .collect()
}

// v1 included the child ID before the foreign key. It isn't a comparison role.
pub(super) fn upgrade_v1(stats: &mut [TableStats]) -> Result<()> {
    let child = stats.get_mut(1).context("旧版复现包缺少明细表统计")?;
    ensure!(child.columns.len() == 2, "旧版明细表列统计格式错误");
    child.columns.remove(0);
    Ok(())
}

pub(super) fn validate_stats(stats: &[TableStats], layout: &Layout) -> Result<()> {
    let [parent, child] = stats else {
        anyhow::bail!("复现包缺少表统计或表数量错误");
    };
    ensure!(
        parent.columns.len() == 3 && child.columns.len() == 1,
        "复现包列统计数量错误"
    );
    let mut seen = vec![false; layout.indexes.len()];
    for index in stats.iter().flat_map(|t| &t.indexes) {
        let slot = seen.get_mut(index.role).context("测试布局缺少索引角色")?;
        ensure!(!*slot, "索引角色 {} 重复映射", index.role);
        *slot = true;
    }
    for (mapped, name) in seen.iter().zip(&layout.indexes) {
        ensure!(*mapped, "缺少布局索引 {name} 的统计映射");
    }
    Ok(())
}
