use super::Layout;
use crate::snapshot::Snapshot;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, PartialEq)]
pub(super) struct TableStats {
    rows: Option<u64>,
    blocks: Option<u64>,
    pub(super) columns: Vec<ColumnStats>,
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
pub(super) struct ColumnStats {
    distinct: Option<u64>,
    nulls: Option<u64>,
    bucket_counts: Vec<u64>,
}
pub(super) fn stats(s: &Snapshot, l: &Layout) -> Result<Vec<TableStats>> {
    let tables = l
        .stat_columns()
        .into_iter()
        .map(|(name, cols)| {
            let t = s
                .tables
                .iter()
                .find(|t| &t.name == name)
                .context("快照缺少布局中的表")?;
            if name == &l.child {
                ensure!(
                    t.columns.iter().any(|c| c.name == l.child_id),
                    "快照缺少布局中的明细主键列 {}",
                    l.child_id
                );
            }
            let columns = cols
                .iter()
                .map(|name| {
                    let c = t
                        .columns
                        .iter()
                        .find(|c| &c.name == *name)
                        .context("快照缺少布局中的列")?;
                    let mut bucket_counts: Vec<_> = c.histogram.iter().map(|b| b.count).collect();
                    bucket_counts.sort_unstable();
                    Ok(ColumnStats {
                        distinct: c.distinct,
                        nulls: c.nulls,
                        bucket_counts,
                    })
                })
                .collect::<Result<_>>()?;
            Ok(TableStats {
                indexes: l
                    .indexes
                    .iter()
                    .enumerate()
                    .flat_map(|(role, n)| {
                        t.indexes
                            .iter()
                            .filter(move |i| &i.name == n)
                            .map(move |i| IndexStats {
                                role,
                                distinct: i.distinct,
                                leaf_blocks: i.leaf_blocks,
                                blevel: i.blevel,
                            })
                    })
                    .collect(),
                rows: t.rows,
                blocks: t.blocks,
                columns,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    validate_stats(&tables, l)?;
    Ok(tables)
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
