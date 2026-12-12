//! Fit key cardinalities and compile each mixed-radix digit into its columns.
use std::cmp::Reverse;

use anyhow::{Result, bail, ensure};

use crate::model::Table;

use super::{
    Rank, TablePlan, ceil_cap,
    dimensions::{Dimension, indices},
};

pub(super) fn apply(
    table: &Table,
    plan: &mut TablePlan,
    dimensions: Vec<Dimension>,
    warnings: &mut Vec<String>,
) -> Result<()> {
    // Each column belongs to exactly one dimension after linking references.
    let mut by_column = vec![0; plan.columns.len()];
    for (dimension, dim) in dimensions.iter().enumerate() {
        for &column in &dim.columns {
            by_column[column] = dimension;
        }
    }
    Keys {
        table,
        plan,
        dimensions,
        by_column,
        full_keys: Vec::new(),
        warnings,
    }
    .fit()
}

enum Goal {
    Unique,
    Distinct(u64),
}

struct Keys<'a> {
    table: &'a Table,
    plan: &'a mut TablePlan,
    dimensions: Vec<Dimension>,
    by_column: Vec<usize>,
    full_keys: Vec<Vec<usize>>,
    warnings: &'a mut Vec<String>,
}

impl Keys<'_> {
    fn fit(mut self) -> Result<()> {
        let table = self.table;
        let mut keys = Vec::new();
        if !table.primary_key.is_empty() {
            keys.push(&table.primary_key);
        }
        keys.extend(&table.unique_keys);
        keys.extend(
            table
                .indexes
                .iter()
                .filter(|ix| ix.unique)
                .map(|ix| &ix.columns),
        );
        keys.sort_by_key(|k| k.len());
        let mut applied: Vec<&Vec<String>> = Vec::new();
        for key in keys {
            if applied
                .iter()
                .any(|old| old.iter().all(|c| key.contains(c)))
            {
                continue;
            }
            self.add_group(key, Goal::Unique)?;
            applied.push(key);
        }
        let mut indexes: Vec<_> = table
            .indexes
            .iter()
            .filter(|ix| !ix.unique)
            .filter_map(|ix| Some((&ix.columns, ix.distinct?)))
            .collect();
        indexes.sort_by_key(|(columns, _)| Reverse(columns.len()));
        for (columns, distinct) in indexes {
            self.add_group(columns, Goal::Distinct(distinct))?;
        }
        Ok(())
    }

    fn add_group(&mut self, names: &[String], goal: Goal) -> Result<()> {
        if names.is_empty() {
            return Ok(());
        }
        let columns = indices(self.table, names)?;
        let mut members: Vec<_> = columns.iter().map(|&c| self.by_column[c]).collect();
        members.sort_unstable();
        members.dedup();
        let unique = matches!(goal, Goal::Unique);
        // A superset of an already unique key is unique as well.
        if unique
            && self
                .full_keys
                .iter()
                .any(|key| key.iter().all(|d| members.contains(d)))
        {
            return Ok(());
        }
        let partial = members.iter().any(|&d| {
            self.dimensions[d]
                .columns
                .iter()
                .any(|c| !columns.contains(c))
        });
        let overlap = columns
            .iter()
            .any(|&c| !matches!(self.plan.columns[c].rank, Rank::Independent));
        if partial || overlap {
            if unique {
                bail!(
                    "{} 唯一键 {names:?} 与其他键部分重叠，无法独立生成唯一组合",
                    self.table.name
                );
            }
            if columns.len() > 1 {
                self.warnings.push(format!(
                    "{} 索引 {names:?} 与其他键重叠，未单独拟合其组合基数",
                    self.table.name
                ));
            }
            return Ok(());
        }
        let target = match goal {
            Goal::Unique if columns.len() == 1 => {
                self.plan.count - self.plan.columns[columns[0]].nulls
            }
            Goal::Unique => self.plan.count,
            Goal::Distinct(n) => ceil_cap(n).min(self.plan.count),
        }
        .max(1);
        let product = self.expand(&members, target);
        if product < target {
            ensure!(
                !unique,
                "{} 唯一键 {names:?} 需要 {target} 种组合，可用值域只有 {product} 种",
                self.table.name
            );
            self.warnings.push(format!(
                "{} 索引 {names:?} 的可用值域仅能生成 {product} 种组合，目标为 {target}",
                self.table.name
            ));
        }
        members.sort_by_key(|&d| Reverse(self.dimensions[d].card));
        self.assign(&members, target.min(product), unique);
        if unique && target == self.plan.count {
            self.full_keys.push(members);
        }
        Ok(())
    }

    // A key or index may carry NDV information missing from column statistics.
    fn expand(&mut self, members: &[usize], target: usize) -> usize {
        let mut product = 1usize;
        for &d in members {
            let dim = &mut self.dimensions[d];
            dim.card = dim.card.min(target);
            product = product.saturating_mul(dim.card);
        }
        for &d in members {
            if product >= target {
                break;
            }
            let dim = &mut self.dimensions[d];
            let expanded = dim
                .card
                .saturating_mul(target.div_ceil(product))
                .min(dim.capacity);
            product = (product / dim.card).saturating_mul(expanded);
            dim.card = expanded;
        }
        product
    }

    fn assign(&mut self, members: &[usize], target: usize, unique: bool) {
        let fastest = self.dimensions[members[0]].card;
        let mut divisor = 1usize;
        for (position, &index) in members.iter().enumerate() {
            let dim = &self.dimensions[index];
            let rank = if members.len() == 1 {
                Rank::SingleIndex
            } else if position == 0 {
                Rank::First { target }
            } else {
                Rank::Following {
                    target,
                    fastest,
                    divisor,
                }
            };
            for &column in &dim.columns {
                let col = &mut self.plan.columns[column];
                col.rank = rank;
                col.card = dim.card;
                col.protected |= unique;
            }
            divisor = divisor.saturating_mul(dim.card);
        }
    }
}
