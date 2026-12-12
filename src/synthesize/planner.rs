//! Build column domains first, then link foreign keys in stable dependency order.
use super::{ColumnPlan, Dimension, Domain, TablePlan, ceil_cap};
use crate::snapshot::model::{ForeignKey, Table};
use anyhow::{Context, Result, ensure};
use std::{
    cmp::Reverse,
    collections::{BinaryHeap, HashMap, HashSet},
};

pub(super) fn indices(table: &Table, names: &[String]) -> Result<Vec<usize>> {
    let mut seen = HashSet::new();
    ensure!(
        names.iter().all(|name| seen.insert(name)),
        "{} 的键包含重复列 {names:?}",
        table.name
    );
    names
        .iter()
        .map(|name| {
            table
                .columns
                .iter()
                .position(|c| c.name == *name)
                .with_context(|| format!("{} 缺少列 {name}", table.name))
        })
        .collect()
}

fn mix(mut x: u64) -> u64 {
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d049bb133111eb);
    x ^ (x >> 31)
}

fn gcd(mut a: usize, mut b: usize) -> usize {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

fn permutation(n: usize, seed: u64) -> (usize, usize) {
    if n < 2 {
        return (1, 0);
    }
    let mut stride = (mix(seed) as usize % n).max(1);
    while gcd(n, stride) != 1 {
        stride -= 1;
    }
    (stride, mix(seed.wrapping_add(1)) as usize % n)
}

pub(super) fn build(
    tables: &[Table],
    scale: f64,
    max_rows: usize,
    fallback_rows: Option<usize>,
    seed: u64,
    warnings: &mut Vec<String>,
) -> Result<(Vec<TablePlan>, Vec<usize>)> {
    ensure!(scale.is_finite() && scale > 0.0, "scale 必须是正有限数");
    ensure!(max_rows > 0, "max_rows 必须大于零");
    let mut plans = tables
        .iter()
        .enumerate()
        .map(|(i, t)| {
            TablePlan::base(
                t,
                scale,
                max_rows,
                fallback_rows,
                seed.wrapping_add(i as u64),
                warnings,
            )
        })
        .collect::<Result<Vec<_>>>()?;

    let graph = Dependencies::resolve(tables)?;
    for &i in &graph.order {
        let table = &tables[i];
        for (fk, &parent) in table.foreign_keys.iter().zip(&graph.parents[i]) {
            link_reference(tables, &mut plans, i, fk, parent)?;
        }
        plans[i].add_columns(table);
        plans[i].add_keys(table, warnings)?;
    }
    Ok((plans, graph.order))
}

struct Dependencies {
    order: Vec<usize>,
    parents: Vec<Vec<usize>>,
}

impl Dependencies {
    fn resolve(tables: &[Table]) -> Result<Self> {
        let catalog: HashMap<_, _> = tables
            .iter()
            .enumerate()
            .map(|(i, t)| (&t.name, i))
            .collect();
        let mut parents = vec![vec![]; tables.len()];
        let mut children = vec![vec![]; tables.len()];
        let mut pending = Vec::with_capacity(tables.len());
        let mut ready = BinaryHeap::new();
        for (i, t) in tables.iter().enumerate() {
            for fk in &t.foreign_keys {
                let &parent = catalog
                    .get(&fk.parent)
                    .with_context(|| format!("{} 外键引用的表 {} 未采集", t.name, fk.parent))?;
                parents[i].push(parent);
                children[parent].push(i);
            }
            pending.push(parents[i].len());
            if parents[i].is_empty() {
                ready.push(Reverse((0usize, i)));
            }
        }
        // Preserve the ordering of repeated left-to-right scans of the snapshot.
        // A newly unblocked earlier table would be visited on the next pass.
        let mut order = Vec::with_capacity(tables.len());
        while let Some(Reverse((pass, parent))) = ready.pop() {
            order.push(parent);
            for &child in &children[parent] {
                pending[child] -= 1;
                if pending[child] == 0 {
                    ready.push(Reverse((pass + usize::from(child < parent), child)));
                }
            }
        }
        ensure!(
            order.len() == tables.len(),
            "外键存在循环或自引用，无法按父表先行生成数据"
        );
        Ok(Self { order, parents })
    }
}

impl TablePlan {
    fn base(
        t: &Table,
        scale: f64,
        max_rows: usize,
        fallback_rows: Option<usize>,
        seed: u64,
        warnings: &mut Vec<String>,
    ) -> Result<Self> {
        let source = t
            .rows
            .or(fallback_rows.map(|n| n as u64))
            .with_context(|| {
                format!(
                    "{} 缺少表行数统计，请通过 --fallback-rows 指定缩放前的估计行数",
                    t.name
                )
            })?;
        let count = if source == 0 {
            0
        } else {
            ((source as f64 * scale).round() as usize).clamp(1, max_rows)
        };
        if t.rows.is_none() {
            warnings.push(format!(
                "{} 缺少表行数统计，按指定的 {source} 行缩放",
                t.name
            ));
        }
        ensure!(!t.columns.is_empty(), "{} 未找到列定义", t.name);
        let missing: Vec<_> = t
            .columns
            .iter()
            .filter(|c| c.distinct.is_none() || (c.nullable && c.nulls.is_none()))
            .map(|c| c.name.as_str())
            .collect();
        if count > 0 && !missing.is_empty() {
            warnings.push(format!(
                "{} 的列 {} 缺少不同值或空值统计，生成时使用可用的索引统计、约束和类型默认值",
                t.name,
                missing.join(", ")
            ));
        }
        let (stride, offset) = permutation(count, seed);
        let mut columns = Vec::new();
        for (ci, c) in t.columns.iter().enumerate() {
            ensure!(!c.virtual_column, "{} 的虚拟列 {} 暂不支持", t.name, c.name);
            let (domain, skipped) =
                Domain::new(c, count).with_context(|| format!("{} 列 {}", t.name, c.name))?;
            if skipped {
                warnings.push(format!(
                    "{} 列 {} 的统计边界未能完整解码，已使用类型值域补足",
                    t.name, c.name
                ));
            }
            let nulls = if !c.nullable || t.primary_key.contains(&c.name) || source == 0 {
                0
            } else {
                ((c.nulls.unwrap_or(0).min(source) as u128 * count as u128 + source as u128 / 2)
                    / source as u128) as usize
            };
            let perm = permutation(count, mix(seed).wrapping_add(ci as u64 + 1));
            columns.push(ColumnPlan {
                domain,
                nulls,
                dimension: usize::MAX,
                permutation: perm,
                protected: false,
                parent: None,
                literals: vec![],
                substitutions: HashMap::new(),
                histogram: vec![],
            });
        }

        Ok(Self {
            count,
            columns,
            stride,
            offset,
            ..Default::default()
        })
    }

    fn add_columns(&mut self, t: &Table) {
        for (ci, c) in t.columns.iter().enumerate() {
            if self.columns[ci].dimension != usize::MAX {
                continue;
            }
            let capacity = self.columns[ci].domain.capacity().min(self.count).max(1);
            let ndv = c.distinct.or_else(|| {
                t.indexes
                    .iter()
                    .find(|x| x.columns.as_slice() == std::slice::from_ref(&c.name))
                    .and_then(|x| x.distinct)
            });
            let non_null = self.count - self.columns[ci].nulls;
            let card = ceil_cap(ndv.unwrap_or(non_null as u64))
                .min(non_null)
                .clamp(1, capacity);
            self.columns[ci].dimension = self.dims.len();
            self.dims.push(Dimension {
                columns: vec![ci],
                card,
                capacity,
                group: None,
            });
        }
    }
}

fn link_reference(
    tables: &[Table],
    plans: &mut [TablePlan],
    i: usize,
    fk: &ForeignKey,
    parent: usize,
) -> Result<()> {
    let t = &tables[i];
    let cols = indices(t, &fk.columns)?;
    let parent_cols = indices(&tables[parent], &fk.parent_columns)?;
    ensure!(
        !cols.is_empty() && cols.len() == parent_cols.len(),
        "{} 外键列对不完整",
        t.name
    );
    for &pc in &parent_cols {
        plans[parent].columns[pc].protected = true;
    }
    // Keys use the same ordinal for nulls. Every parent key selected in this
    // prefix is present, including nullable UNIQUE keys that an FK references.
    let available = parent_cols
        .iter()
        .map(|&c| plans[parent].count - plans[parent].columns[c].nulls)
        .min()
        .unwrap();
    let plan = &mut plans[i];
    ensure!(
        cols.iter()
            .all(|&c| plan.columns[c].dimension == usize::MAX),
        "{} 存在共享列的多个外键",
        t.name
    );
    if available == 0 && plan.count > 0 {
        ensure!(
            cols.iter()
                .all(|&c| t.columns[c].nullable && !t.primary_key.contains(&t.columns[c].name)),
            "{} 的外键引用 {}，但父表没有非空键值",
            t.name,
            fk.parent
        );
        for &c in &cols {
            plan.columns[c].nulls = plan.count;
        }
    }
    let observed = if cols.len() == 1 {
        t.columns[cols[0]].distinct
    } else {
        t.indexes
            .iter()
            .find(|x| x.columns == fk.columns)
            .and_then(|x| x.distinct)
    };
    let capacity = available.min(plan.count).max(1);
    for (&c, &pc) in cols.iter().zip(&parent_cols) {
        plan.columns[c].parent = Some((parent, pc));
        plan.columns[c].dimension = plan.dims.len();
        plan.columns[c].protected = true;
    }
    plan.dims.push(Dimension {
        columns: cols,
        card: ceil_cap(observed.unwrap_or(capacity as u64)).clamp(1, capacity),
        capacity,
        group: None,
    });

    Ok(())
}
