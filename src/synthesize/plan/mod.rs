//! Resolve table dependencies before applying key and index constraints.
mod dimensions;
mod keys;

use anyhow::{Context, Result, ensure};

use super::{ColumnPlan, Domain, Generator, Permutation, Rank, TablePlan, permutation::mix};
use crate::model::{Column, Table};

pub(super) fn build(
    tables: &[Table],
    scale: f64,
    max_rows: usize,
    fallback_rows: Option<usize>,
    seed: u64,
) -> Result<Generator<'_>> {
    ensure!(scale.is_finite() && scale > 0.0, "scale 必须是正有限数");
    ensure!(max_rows > 0, "max_rows 必须大于零");
    let mut warnings = Vec::new();
    let mut plans = Vec::with_capacity(tables.len());
    for (index, table) in tables.iter().enumerate() {
        let size = Size::new(table, scale, max_rows, fallback_rows, &mut warnings)?;
        plans.push(size.plan(table, seed.wrapping_add(index as u64), &mut warnings)?);
    }

    let parents = tables
        .iter()
        .map(|table| {
            table
                .foreign_keys
                .iter()
                .map(|fk| {
                    tables
                        .iter()
                        .position(|p| p.name == fk.parent)
                        .with_context(|| {
                            format!("{} 外键引用的表 {} 未采集", table.name, fk.parent)
                        })
                })
                .collect::<Result<Vec<_>>>()
        })
        .collect::<Result<Vec<_>>>()?;
    let order = dependency_order(&parents)?;
    for &index in &order {
        let dimensions = dimensions::resolve(index, &parents[index], tables, &mut plans)?;
        keys::apply(&tables[index], &mut plans[index], dimensions, &mut warnings)?;
    }
    Ok(Generator {
        tables,
        plans,
        order,
        warnings,
    })
}

// Preserve the original scan order, including newly ready tables later in the same pass.
fn dependency_order(parents: &[Vec<usize>]) -> Result<Vec<usize>> {
    let mut ready = vec![false; parents.len()];
    let mut order = Vec::with_capacity(parents.len());
    while order.len() < parents.len() {
        let previous = order.len();
        for (index, dependencies) in parents.iter().enumerate() {
            if !ready[index] && dependencies.iter().all(|&p| ready[p]) {
                ready[index] = true;
                order.push(index);
            }
        }
        ensure!(
            order.len() > previous,
            "外键存在循环或自引用，无法按父表先行生成数据"
        );
    }
    Ok(order)
}

fn ceil_cap(n: u64) -> usize {
    n.min(usize::MAX as u64) as usize
}

struct Size {
    source: usize,
    count: usize,
}

impl Size {
    fn new(
        table: &Table,
        scale: f64,
        max_rows: usize,
        fallback: Option<usize>,
        warnings: &mut Vec<String>,
    ) -> Result<Self> {
        let source = table.rows.map(ceil_cap).or(fallback).with_context(|| {
            format!(
                "{} 缺少表行数统计，请通过 --fallback-rows 指定缩放前的估计行数",
                table.name
            )
        })?;
        let count = if source == 0 {
            0
        } else {
            ((source as f64 * scale).round() as usize).clamp(1, max_rows)
        };
        if table.rows.is_none() {
            warnings.push(format!(
                "{} 缺少表行数统计，按指定的 {source} 行缩放",
                table.name
            ));
        }
        Ok(Self { source, count })
    }

    fn nulls(&self, column: &Column, table: &Table) -> usize {
        if !column.nullable || table.primary_key.contains(&column.name) || self.source == 0 {
            return 0;
        }
        let nulls = ceil_cap(column.nulls.unwrap_or(0)).min(self.source);
        ((nulls as u128 * self.count as u128 + self.source as u128 / 2) / self.source as u128)
            as usize
    }

    fn plan(&self, table: &Table, seed: u64, warnings: &mut Vec<String>) -> Result<TablePlan> {
        ensure!(!table.columns.is_empty(), "{} 未找到列定义", table.name);
        let missing: Vec<_> = table
            .columns
            .iter()
            .filter(|c| c.distinct.is_none() || (c.nullable && c.nulls.is_none()))
            .map(|c| c.name.as_str())
            .collect();
        if self.count > 0 && !missing.is_empty() {
            warnings.push(format!(
                "{} 的列 {} 缺少不同值或空值统计，生成时使用可用的索引统计、约束和类型默认值",
                table.name,
                missing.join(", ")
            ));
        }
        let columns = table
            .columns
            .iter()
            .enumerate()
            .map(|(index, column)| {
                self.column_plan(
                    table,
                    column,
                    mix(seed).wrapping_add(index as u64 + 1),
                    warnings,
                )
            })
            .collect::<Result<_>>()?;
        Ok(TablePlan {
            count: self.count,
            columns,
            permutation: Permutation::new(self.count, seed),
        })
    }

    fn column_plan(
        &self,
        table: &Table,
        column: &Column,
        seed: u64,
        warnings: &mut Vec<String>,
    ) -> Result<ColumnPlan> {
        ensure!(
            !column.virtual_column,
            "{} 的虚拟列 {} 暂不支持",
            table.name,
            column.name
        );
        let (domain, skipped) = Domain::new(column, self.count)
            .with_context(|| format!("{} 列 {}", table.name, column.name))?;
        if skipped {
            warnings.push(format!(
                "{} 列 {} 的统计边界未能完整解码，已使用类型值域补足",
                table.name, column.name
            ));
        }
        let nulls = self.nulls(column, table);
        let non_null = self.count - nulls;
        let distinct = column.distinct.or_else(|| {
            table
                .indexes
                .iter()
                .find(|x| x.columns.as_slice() == std::slice::from_ref(&column.name))
                .and_then(|x| x.distinct)
        });
        let capacity = domain.capacity().min(self.count).max(1);
        let card = distinct
            .map_or(non_null, ceil_cap)
            .min(non_null)
            .clamp(1, capacity);
        Ok(ColumnPlan {
            domain,
            nulls,
            card,
            permutation: Permutation::new(self.count, seed),
            protected: false,
            reference: None,
            rank: Rank::Independent,
            literals: Vec::new(),
            substitutions: Default::default(),
            histogram: Vec::new(),
        })
    }
}
