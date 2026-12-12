mod domain;
mod histogram;

use crate::query::{Analysis, ColumnRef};
use crate::snapshot::model::Table;
use anyhow::{Context, Result, bail, ensure};
use domain::Domain;
use std::collections::HashMap;

struct ColumnPlan {
    domain: Domain,
    nulls: usize,
    dimension: usize,
    permutation: (usize, usize),
    // Composite keys, references and their nullable prefixes share one table ordinal.
    protected: bool,
    literals: Vec<String>,
    substitutions: HashMap<String, String>,
    histogram: Vec<(usize, String)>,
}

struct Reference {
    parent: usize,
    // (child column, parent column), in constraint order.
    pairs: Vec<(usize, usize)>,
}

struct Dimension {
    columns: Vec<usize>,
    reference: Option<Reference>,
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

fn indices(table: &Table, names: &[String]) -> Result<Vec<usize>> {
    names
        .iter()
        .enumerate()
        .map(|(pos, name)| {
            ensure!(
                !names[..pos].contains(name),
                "{} 键或索引中列 {name} 重复",
                table.name
            );
            table
                .columns
                .iter()
                .position(|c| c.name == *name)
                .with_context(|| format!("{} 缺少列 {name}", table.name))
        })
        .collect()
}

fn ceil_cap(n: u64) -> usize {
    n.min(usize::MAX as u64) as usize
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

impl TablePlan {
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
        // A superset of an already unique key is unique as well.
        if unique
            && self
                .groups
                .iter()
                .any(|g| g.target == self.count && g.members.iter().all(|d| members.contains(d)))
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

    fn rank(&self, dim: usize, ordinal: usize) -> usize {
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

impl<'a> Generator<'a> {
    pub fn new(
        tables: &'a [Table],
        scale: f64,
        max_rows: usize,
        fallback_rows: Option<usize>,
        seed: u64,
        analysis: &Analysis,
    ) -> Result<Self> {
        ensure!(scale.is_finite() && scale > 0.0, "scale 必须是正有限数");
        ensure!(max_rows > 0, "max_rows 必须大于零");
        let mut plans = Vec::with_capacity(tables.len());
        let mut warnings = Vec::new();
        for (i, t) in tables.iter().enumerate() {
            let source = t.rows.map(ceil_cap).or(fallback_rows).with_context(|| {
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
            let (stride, offset) = permutation(count, seed.wrapping_add(i as u64));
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
                    ((ceil_cap(c.nulls.unwrap_or(0)).min(source) as u128 * count as u128
                        + source as u128 / 2)
                        / source as u128) as usize
                };
                let perm = permutation(
                    count,
                    mix(seed.wrapping_add(i as u64)).wrapping_add(ci as u64 + 1),
                );
                columns.push(ColumnPlan {
                    domain,
                    nulls,
                    dimension: usize::MAX,
                    permutation: perm,
                    protected: false,
                    literals: vec![],
                    substitutions: HashMap::new(),
                    histogram: vec![],
                });
            }
            plans.push(TablePlan {
                count,
                columns,
                stride,
                offset,
                ..Default::default()
            });
        }
        let mut order = Vec::new();
        while order.len() < tables.len() {
            let prev = order.len();
            for (i, t) in tables.iter().enumerate() {
                if order.contains(&i) {
                    continue;
                }
                let mut ready = true;
                for fk in &t.foreign_keys {
                    let p = tables
                        .iter()
                        .position(|p| p.name == fk.parent)
                        .with_context(|| format!("{} 外键引用的表 {} 未采集", t.name, fk.parent))?;
                    ready &= order.contains(&p);
                }
                if ready {
                    order.push(i);
                }
            }
            ensure!(
                order.len() > prev,
                "外键存在循环或自引用，无法按父表先行生成数据"
            );
        }
        for &i in &order {
            let t = &tables[i];
            for fk in &t.foreign_keys {
                let parent = tables.iter().position(|p| p.name == fk.parent).unwrap();
                let cols = indices(t, &fk.columns)?;
                let parent_cols = indices(&tables[parent], &fk.parent_columns)?;
                for &pc in &parent_cols {
                    plans[parent].columns[pc].protected = true;
                }
                ensure!(
                    !cols.is_empty() && cols.len() == parent_cols.len(),
                    "{} 外键列对不完整",
                    t.name
                );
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
                        cols.iter().all(|&c| t.columns[c].nullable
                            && !t.primary_key.contains(&t.columns[c].name)),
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
                for &c in &cols {
                    plan.columns[c].dimension = plan.dims.len();
                    plan.columns[c].protected = true;
                }
                let pairs = cols.iter().copied().zip(parent_cols).collect();
                plan.dims.push(Dimension {
                    columns: cols,
                    reference: Some(Reference { parent, pairs }),
                    card: ceil_cap(observed.unwrap_or(capacity as u64)).clamp(1, capacity),
                    capacity,
                    group: None,
                });
            }
            let plan = &mut plans[i];
            for (ci, c) in t.columns.iter().enumerate() {
                if plan.columns[ci].dimension != usize::MAX {
                    continue;
                }
                let capacity = plan.columns[ci].domain.capacity().min(plan.count).max(1);
                let ndv = c.distinct.or_else(|| {
                    t.indexes
                        .iter()
                        .find(|x| x.columns.as_slice() == std::slice::from_ref(&c.name))
                        .and_then(|x| x.distinct)
                });
                let non_null = plan.count - plan.columns[ci].nulls;
                let card = ceil_cap(ndv.unwrap_or(non_null as u64))
                    .min(non_null)
                    .clamp(1, capacity);
                plan.columns[ci].dimension = plan.dims.len();
                plan.dims.push(Dimension {
                    columns: vec![ci],
                    reference: None,
                    card,
                    capacity,
                    group: None,
                });
            }
            let mut keys = Vec::new();
            if !t.primary_key.is_empty() {
                keys.push(&t.primary_key);
            }
            keys.extend(&t.unique_keys);
            keys.extend(
                t.indexes
                    .iter()
                    .filter(|ix| ix.unique)
                    .map(|ix| &ix.columns),
            );
            keys.sort_by_key(|k| k.len());
            let mut applied: Vec<&Vec<String>> = vec![];
            for key in keys {
                if applied
                    .iter()
                    .any(|old| old.iter().all(|c| key.contains(c)))
                {
                    continue;
                }
                plan.add_group(t, key, true, None, &mut warnings)?;
                applied.push(key);
            }
            let mut indexes: Vec<_> = t
                .indexes
                .iter()
                .filter(|x| !x.unique && x.distinct.is_some())
                .collect();
            indexes.sort_by_key(|x| std::cmp::Reverse(x.columns.len()));
            for ix in indexes {
                plan.add_group(t, &ix.columns, false, ix.distinct, &mut warnings)?;
            }
        }
        let mut generator = Self {
            tables,
            plans,
            order,
            warnings,
        };
        generator.apply_workload(analysis);
        generator.prepare_histograms();
        generator.check_references()?;
        Ok(generator)
    }

    // Check selected keys after predicate substitutions, before emitting any rows.
    // Parents are checked first, including when a parent key is itself an FK.
    fn check_references(&self) -> Result<()> {
        for &t in &self.order {
            let plan = &self.plans[t];
            for dim in &plan.dims {
                let Some(reference) = &dim.reference else {
                    continue;
                };
                let parent = reference.parent;
                for &(child_col, parent_col) in &reference.pairs {
                    let column = &plan.columns[child_col];
                    let source = &self.plans[parent].columns[parent_col].domain;
                    if column.domain.covers_storage_of(source) {
                        continue;
                    }
                    // Ranks repeat after one group cycle. Nulls occupy the suffix.
                    let period = dim.group.map_or(dim.card, |(g, _)| plan.groups[g].target);
                    for ordinal in 0..period.min(plan.count - column.nulls) {
                        if let Some(value) = self.value(t, ordinal, child_col) {
                            column
                                .domain
                                .check_reference(source, &value)
                                .map_err(|err| {
                                    anyhow::anyhow!(
                                        "{} 外键列 {} 引用 {} 列 {} 时，{err}",
                                        self.tables[t].name,
                                        self.tables[t].columns[child_col].name,
                                        self.tables[parent].name,
                                        self.tables[parent].columns[parent_col].name
                                    )
                                })?;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn locate(&self, r: &ColumnRef) -> Option<(usize, usize)> {
        let t = self.tables.iter().position(|t| t.name == r.table)?;
        Some((
            t,
            self.tables[t]
                .columns
                .iter()
                .position(|c| c.name == r.column)?,
        ))
    }

    fn prepare_histograms(&mut self) {
        for (t, p) in self.tables.iter().zip(&mut self.plans) {
            for (c, plan) in t.columns.iter().zip(&mut p.columns) {
                let dim = &p.dims[plan.dimension];
                if c.histogram.is_empty()
                    || plan.protected
                    || dim
                        .group
                        .is_some_and(|(i, _)| p.groups[i].members.len() > 1)
                {
                    continue;
                }
                let mut weights = Vec::new();
                for bucket in &c.histogram {
                    // Server collation may differ, but text must still fit the column.
                    let valid = match &plan.domain {
                        Domain::Text { length, .. } => bucket.value.len() <= *length,
                        domain => domain.accepts(c, &bucket.value),
                    };
                    if !valid || bucket.count == 0 {
                        break;
                    }
                    weights.push((plan.domain.normalize(&bucket.value), bucket.count));
                }
                if weights.len() != c.histogram.len() {
                    self.warnings.push(format!(
                        "{} 列 {} 的直方图包含无法转换的值，已回退到列基数和边界",
                        t.name, c.name
                    ));
                    continue;
                }
                if histogram::merge_equal(&mut weights).is_none() {
                    self.warnings.push(format!(
                        "{} 列 {} 的直方图重复值计数溢出，已回退到列基数和边界",
                        t.name, c.name
                    ));
                    continue;
                }
                if dim.card > weights.len() {
                    self.warnings.push(format!(
                        "{} 列 {} 样本直方图仅包含 {} 种值，小于目标基数 {}，已按目标基数生成",
                        t.name,
                        c.name,
                        weights.len(),
                        dim.card
                    ));
                    continue;
                }
                plan.histogram =
                    histogram::apportion(weights, p.count - plan.nulls, dim.card, &plan.literals);
            }
        }
    }

    fn hint(&mut self, (t, c): (usize, usize), s: &str, key_literal: bool) {
        let p = &mut self.plans[t];
        let col = &mut p.columns[c];
        let tdef = &self.tables[t];
        let def = &tdef.columns[c];
        let dim = &p.dims[col.dimension];
        let card = dim.card;
        if col.literals.len() >= card || p.count == col.nulls || !col.domain.accepts(def, s) {
            return;
        }
        if col.protected {
            if !key_literal {
                return;
            }
            if let Some(fk) = &dim.reference {
                if let [(_, pc)] = fk.pairs.as_slice() {
                    let parent = (fk.parent, *pc);
                    self.hint(parent, s, true);
                }
                return;
            }
            let name = std::slice::from_ref(&def.name);
            let single_unique = tdef.primary_key == name
                || tdef.unique_keys.iter().any(|k| k == name)
                || tdef
                    .indexes
                    .iter()
                    .any(|ix| ix.unique && ix.columns == name);
            if !single_unique {
                return;
            }
        }
        let target = col.domain.normalize(s);
        let key = |v: &str| {
            if col.protected {
                col.domain.comparison_key(v)
            } else {
                v.to_owned()
            }
        };
        let desired = key(&target);
        if col.literals.iter().any(|v| key(v) == desired) {
            return;
        }
        if col.protected
            && def
                .distinct
                .is_some_and(|n| n > 0 && n == def.histogram.len() as u64)
            && !def.histogram.iter().any(|b| {
                col.domain.accepts(def, &b.value) && key(&col.domain.normalize(&b.value)) == desired
            })
        {
            return;
        }
        let source = col.domain.value(col.literals.len(), card);
        let source_key = key(&source);
        let prior = col
            .substitutions
            .get(&source_key)
            .cloned()
            .unwrap_or_else(|| source.clone());
        // A permutation, including targets already in the synthetic domain, preserves NDV.
        if prior != target {
            if key(&prior) != desired {
                let other = col
                    .substitutions
                    .iter()
                    .find(|(_, v)| key(v) == desired)
                    .map(|(k, _)| k.clone())
                    .unwrap_or(desired);
                col.substitutions.insert(other, prior);
            }
            col.substitutions.insert(source_key, target.clone());
        }
        col.literals.push(target);
    }

    fn apply_workload(&mut self, analysis: &Analysis) {
        for (col, value) in &analysis.literals {
            if let Some(key) = self.locate(col) {
                self.hint(key, value, true);
            }
        }
        for (left, right) in &analysis.equalities {
            let (Some(a), Some(b)) = (self.locate(left), self.locate(right)) else {
                continue;
            };
            // Literal anchors take priority. A protected key supplies a real generated
            // member for an ordinary join column, even when there is no declared FK.
            let mut anchors = vec![];
            for (t, c) in [a, b] {
                let col = &self.plans[t].columns[c];
                anchors.extend(col.literals.iter().cloned());
            }
            let (t, c) = if self.plans[b.0].columns[b.1].protected {
                b
            } else {
                a
            };
            let p = &self.plans[t];
            let col = &p.columns[c];
            if p.count > col.nulls {
                if col.protected {
                    if let Some(v) = self.value(t, 0, c) {
                        anchors.push(v);
                    }
                } else {
                    anchors.push(col.domain.value(0, p.dims[col.dimension].card));
                }
            }
            for v in anchors {
                self.hint(a, &v, false);
                self.hint(b, &v, false);
            }
        }
    }

    fn value(&self, t: usize, ordinal: usize, c: usize) -> Option<String> {
        let p = &self.plans[t];
        let col = &p.columns[c];
        let dim = &p.dims[col.dimension];
        let ordinal = if dim.group.is_none() && !col.protected {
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
        if let Some(r) = &dim.reference {
            let parent_col = r.pairs.iter().find(|(child, _)| *child == c).unwrap().1;
            return self.value(r.parent, rank, parent_col);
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
        Some(col.substitutions.get(&key).cloned().unwrap_or(value))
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
