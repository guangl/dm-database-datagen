mod domain;
mod histogram;
mod keys;
mod planner;
mod workload;

use crate::query::Analysis;
use crate::snapshot::model::Table;
use anyhow::{Context, Result, ensure};
use domain::Domain;
use std::collections::HashMap;

struct ColumnPlan {
    domain: Domain,
    nulls: usize,
    dimension: usize,
    permutation: (usize, usize),
    // Composite keys, references and their nullable prefixes share one table ordinal.
    protected: bool,
    // Direct (parent table, parent column) lookup for this foreign-key component.
    parent: Option<(usize, usize)>,
    literals: Vec<String>,
    substitutions: HashMap<String, String>,
    histogram: Vec<(usize, String)>,
}

struct Dimension {
    columns: Vec<usize>,
    card: usize,
    capacity: usize,
    group: Option<(usize, usize)>,
}

struct Group {
    members: Vec<usize>,
    target: usize,
}

#[derive(Default)]
struct TablePlan {
    count: usize,
    stride: usize,
    offset: usize,
    columns: Vec<ColumnPlan>,
    dims: Vec<Dimension>,
    groups: Vec<Group>,
}

/// Random-access generation lets a child reproduce a parent key without buffering parent rows.
pub struct Generator<'a> {
    tables: &'a [Table],
    plans: Vec<TablePlan>,
    order: Vec<usize>,
    warnings: Vec<String>,
}

#[cfg(test)]
mod tests;

fn ceil_cap(n: u64) -> usize {
    n.min(usize::MAX as u64) as usize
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
        let mut warnings = Vec::new();
        let (plans, order) =
            planner::build(tables, scale, max_rows, fallback_rows, seed, &mut warnings)?;
        let mut generator = Self {
            tables,
            plans,
            order,
            warnings,
        };
        generator.apply_workload(analysis);
        generator.prepare_histograms();
        Ok(generator)
    }

    fn value(&self, mut t: usize, mut ordinal: usize, mut c: usize) -> Option<String> {
        // Follow the already checked acyclic reference chain without recursive calls.
        loop {
            let p = &self.plans[t];
            let col = &p.columns[c];
            let dim = &p.dims[col.dimension];
            ordinal = if dim.group.is_none() && !col.protected {
                let (stride, offset) = col.permutation;
                ((ordinal as u128 * stride as u128 + offset as u128) % p.count as u128) as usize
            } else {
                ordinal
            };
            if ordinal >= p.count - col.nulls {
                return None;
            }
            if !col.histogram.is_empty() {
                let i = col.histogram.partition_point(|(end, _)| *end <= ordinal);
                return Some(col.histogram[i].1.clone());
            }
            let rank = p.rank(col.dimension, ordinal);
            if let Some(parent) = col.parent {
                (t, c) = parent;
                ordinal = rank;
                continue;
            }
            let value = col.domain.value(rank, dim.card);
            if col.substitutions.is_empty() {
                return Some(value);
            }
            let key = if col.protected {
                col.domain.comparison_key(&value)
            } else {
                value.clone()
            };
            return Some(col.substitutions.get(&key).cloned().unwrap_or(value));
        }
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
        let p = self.plans.get(table).context("表编号越界")?;
        ensure!(row < p.count, "行编号越界");
        let ordinal =
            ((row as u128 * p.stride as u128 + p.offset as u128) % p.count as u128) as usize;
        Ok((0..p.columns.len())
            .map(|c| self.value(table, ordinal, c))
            .collect())
    }
}
