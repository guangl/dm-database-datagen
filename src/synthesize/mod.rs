//! Build plans once, then generate any row by ordinal without buffering parent rows.
mod domain;
mod histogram;
mod permutation;
mod plan;
mod workload;

#[cfg(test)]
mod tests;

use std::collections::HashMap;

use anyhow::{Context, Result, ensure};

use crate::{model::Table, query::Analysis};
use domain::Domain;
use permutation::Permutation;

/// Ordinals of all columns in a composite key must advance together.
#[derive(Clone, Copy)]
enum Rank {
    Independent,
    SingleIndex,
    First {
        target: usize,
    },
    Following {
        target: usize,
        fastest: usize,
        divisor: usize,
    },
}

impl Rank {
    fn at(self, ordinal: usize, card: usize) -> usize {
        match self {
            Self::Independent | Self::SingleIndex => ordinal % card,
            Self::First { target } => ordinal % target % card,
            Self::Following {
                target,
                fastest,
                divisor,
            } => {
                let key = ordinal % target;
                // Rotate each slower mixed-radix digit by the first digit, preserving
                // unique tuples while exposing marginal values in a short prefix.
                ((key / divisor) as u128 + (key % fastest) as u128).rem_euclid(card as u128)
                    as usize
            }
        }
    }
}

struct Reference {
    table: usize,
    column: usize,
    composite: bool,
}

struct ColumnPlan {
    domain: Domain,
    nulls: usize,
    permutation: Permutation,
    card: usize,
    rank: Rank,
    reference: Option<Reference>,
    // Keys and references share a non-null prefix in table ordinal space.
    protected: bool,
    literals: Vec<String>,
    substitutions: HashMap<String, String>,
    histogram: Vec<(usize, String)>,
}

struct TablePlan {
    count: usize,
    permutation: Permutation,
    columns: Vec<ColumnPlan>,
}

pub struct Generator<'a> {
    tables: &'a [Table],
    plans: Vec<TablePlan>,
    order: Vec<usize>,
    warnings: Vec<String>,
}

impl<'a> Generator<'a> {
    pub fn new(
        tables: &'a [Table],
        scale: f64,
        max_rows: usize,
        fallback_rows: Option<usize>,
        seed: u64,
        analysis: &Analysis,
    ) -> Result<Self> {
        let mut generator = plan::build(tables, scale, max_rows, fallback_rows, seed)?;
        generator.apply_workload(analysis);
        generator.prepare_histograms();
        generator.check_references()?;
        Ok(generator)
    }

    // Check one cycle after workload substitutions. Following a parent reference
    // uses the parent's ordinal, not its shuffled output row number.
    fn check_references(&self) -> Result<()> {
        for &t in &self.order {
            let plan = &self.plans[t];
            for (i, col) in plan.columns.iter().enumerate() {
                let Some(parent) = &col.reference else {
                    continue;
                };
                let source = &self.plans[parent.table].columns[parent.column].domain;
                if col.domain.covers_storage_of(source) {
                    continue;
                }
                let period = match col.rank {
                    Rank::First { target } | Rank::Following { target, .. } => target,
                    _ => col.card,
                };
                for ordinal in 0..period.min(plan.count - col.nulls) {
                    let value = self
                        .value(t, ordinal, i)
                        .context("非空外键缺少对应的父键值")?;
                    col.domain.check_reference(source, &value).map_err(|err| {
                        anyhow::anyhow!(
                            "{} 外键列 {} 引用 {} 列 {} 时，{err}",
                            self.tables[t].name,
                            self.tables[t].columns[i].name,
                            self.tables[parent.table].name,
                            self.tables[parent.table].columns[parent.column].name
                        )
                    })?;
                }
            }
        }
        Ok(())
    }

    pub fn order(&self) -> &[usize] {
        &self.order
    }

    pub fn row_count(&self, table: usize) -> usize {
        self.plans[table].count
    }

    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    pub fn row(&self, table: usize, row: usize) -> Result<Vec<Option<String>>> {
        let plan = self.plans.get(table).context("表编号越界")?;
        ensure!(row < plan.count, "行编号越界");
        let ordinal = plan.permutation.apply(row, plan.count);
        Ok((0..plan.columns.len())
            .map(|column| self.value(table, ordinal, column))
            .collect())
    }

    fn value(&self, mut table: usize, mut ordinal: usize, mut column: usize) -> Option<String> {
        // Dependencies are acyclic. Follow them without consuming a stack frame per table.
        loop {
            let plan = &self.plans[table];
            let col = &plan.columns[column];
            if matches!(col.rank, Rank::Independent) && !col.protected {
                ordinal = col.permutation.apply(ordinal, plan.count);
            }
            if ordinal >= plan.count - col.nulls {
                return None;
            }
            if !col.histogram.is_empty() {
                let i = col.histogram.partition_point(|(end, _)| *end <= ordinal);
                return Some(col.histogram[i].1.clone());
            }
            let rank = col.rank.at(ordinal, col.card);
            if let Some(parent) = &col.reference {
                table = parent.table;
                column = parent.column;
                ordinal = rank;
                continue;
            }
            let value = col.domain.value(rank, col.card);
            if col.substitutions.is_empty() {
                return Some(value);
            }
            let key = col.key(&value);
            return Some(col.substitutions.get(&key).cloned().unwrap_or(value));
        }
    }
}
