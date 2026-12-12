//! Choose cardinalities for unique keys and indexes, then map an ordinal to a tuple.
use super::{Group, TablePlan, ceil_cap, planner::indices};
use crate::snapshot::model::Table;
use anyhow::{Result, bail, ensure};

impl TablePlan {
    pub(super) fn add_keys(&mut self, t: &Table, warnings: &mut Vec<String>) -> Result<()> {
        let mut keys = Vec::new();
        if !t.primary_key.is_empty() {
            keys.push(&t.primary_key);
        }
        ensure!(
            t.unique_keys.iter().all(|key| !key.is_empty()),
            "{} 的唯一键没有列",
            t.name
        );
        keys.extend(&t.unique_keys);
        keys.extend(
            t.indexes
                .iter()
                .filter(|ix| ix.unique && !ix.columns.is_empty())
                .map(|ix| &ix.columns),
        );
        keys.sort_by_key(|k| k.len());
        for key in keys {
            self.add_group(t, key, true, None, warnings)?;
        }
        let mut indexes: Vec<_> = t
            .indexes
            .iter()
            .filter(|x| !x.unique && x.distinct.is_some())
            .collect();
        indexes.sort_by_key(|x| std::cmp::Reverse(x.columns.len()));
        for ix in indexes {
            self.add_group(t, &ix.columns, false, ix.distinct, warnings)?;
        }

        Ok(())
    }

    fn add_group(
        &mut self,
        table: &Table,
        names: &[String],
        unique: bool,
        statistic: Option<u64>,
        warnings: &mut Vec<String>,
    ) -> Result<()> {
        if names.is_empty() {
            return Ok(());
        }
        let cols = indices(table, names)?;
        let mut members: Vec<usize> = cols.iter().map(|&c| self.columns[c].dimension).collect();
        members.sort_unstable();
        members.dedup();
        // All unique keys are planned before ordinary indexes. Check the actual
        // columns here, since a composite FK shares a single dimension.
        if unique
            && self.groups.iter().any(|g| {
                g.members
                    .iter()
                    .all(|&d| self.dims[d].columns.iter().all(|c| cols.contains(c)))
            })
        {
            return Ok(());
        }
        let partial = members
            .iter()
            .any(|&d| self.dims[d].columns.iter().any(|c| !cols.contains(c)));
        let overlap = members.iter().any(|&d| self.dims[d].group.is_some());
        if partial || overlap {
            if unique {
                bail!(
                    "{} 唯一键 {names:?} 与其他键部分重叠，无法独立生成唯一组合",
                    table.name
                );
            }
            if cols.len() > 1 {
                warnings.push(format!(
                    "{} 索引 {names:?} 与其他键重叠，未单独拟合其组合基数",
                    table.name
                ));
            }
            return Ok(());
        }
        let non_null = cols
            .iter()
            .map(|&c| self.count - self.columns[c].nulls)
            .min()
            .unwrap();
        let target = if unique {
            if cols.len() == 1 {
                non_null
            } else {
                self.count
            }
        } else {
            ceil_cap(statistic.unwrap_or(0)).min(self.count)
        };
        let target = target.max(1);
        let mut product = 1usize;
        for &d in &members {
            self.dims[d].card = self.dims[d].card.min(target);
            product = product.saturating_mul(self.dims[d].card);
        }
        if product < target {
            // A key or index can carry NDV information even when the columns have no stats.
            for &d in &members {
                let old = self.dims[d].card;
                let expanded = old
                    .saturating_mul(target.div_ceil(product))
                    .min(self.dims[d].capacity);
                if expanded > old {
                    self.dims[d].card = expanded;
                    product = (product / old).saturating_mul(expanded);
                }
                if product >= target {
                    break;
                }
            }
        }
        if unique {
            ensure!(
                product >= target,
                "{} 唯一键 {names:?} 需要 {target} 种组合，可用值域只有 {product} 种",
                table.name
            );
        }
        if product < target {
            warnings.push(format!(
                "{} 索引 {names:?} 的可用值域仅能生成 {product} 种组合，目标为 {target}",
                table.name
            ));
        }
        members.sort_by_key(|&d| std::cmp::Reverse(self.dims[d].card));
        for (position, &d) in members.iter().enumerate() {
            self.dims[d].group = Some((self.groups.len(), position));
            if unique {
                for &c in &self.dims[d].columns {
                    self.columns[c].protected = true;
                }
            }
        }
        self.groups.push(Group {
            members,
            target: target.min(product),
        });
        Ok(())
    }

    pub(super) fn rank(&self, dim: usize, ordinal: usize) -> usize {
        let d = &self.dims[dim];
        let Some((group, pos)) = d.group else {
            return ordinal % d.card;
        };
        let g = &self.groups[group];
        let key = ordinal % g.target;
        let fastest = key % self.dims[g.members[0]].card;
        if pos == 0 {
            return fastest;
        }
        // Mixed radix preserves tuple uniqueness. Rotating each slower digit by the
        // first digit also exposes its marginal values in a short scaled prefix.
        let divisor = g.members[..pos]
            .iter()
            .fold(1usize, |p, &i| p.saturating_mul(self.dims[i].card));
        ((key / divisor) as u128 + fastest as u128).rem_euclid(d.card as u128) as usize
    }
}
