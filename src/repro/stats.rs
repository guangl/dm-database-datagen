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
            .filter_map(|(role, name)| {
                let index = table.indexes.iter().find(|i| &i.name == name)?;
                Some(IndexStats {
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
