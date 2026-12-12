//! Fit frequency histograms and resolved SQL literals without changing protected keys.
use super::{Domain, Generator, histogram};
use crate::query::{Analysis, ColumnRef};

impl Generator<'_> {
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

    pub(super) fn prepare_histograms(&mut self) {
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
                if dim.card > c.histogram.len() {
                    self.warnings.push(format!(
                        "{} 列 {} 样本直方图仅包含 {} 种值，小于目标基数 {}，已按目标基数生成",
                        t.name,
                        c.name,
                        c.histogram.len(),
                        dim.card
                    ));
                    continue;
                }
                let mut weights = Vec::new();
                for bucket in &c.histogram {
                    // Text endpoints can use a different collation or length semantics
                    // on the server. Histogram labels are already values of this column.
                    let valid = matches!(&plan.domain, Domain::Text { .. })
                        || plan.domain.accepts(c, &bucket.value);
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
                let distinct: std::collections::HashSet<_> =
                    weights.iter().map(|(value, _)| value).collect();
                if distinct.len() != weights.len() {
                    self.warnings.push(format!(
                        "{} 列 {} 的直方图包含重复值，已回退到列基数和边界",
                        t.name, c.name
                    ));
                    continue;
                }
                plan.histogram =
                    histogram::apportion(weights, p.count - plan.nulls, dim.card, &plan.literals);
            }
        }
    }

    // Walk single-column foreign keys iteratively, checking each intermediate
    // domain. Composite keys must retain their shared tuple ordinal.
    fn hint_target(
        &self,
        mut pos: (usize, usize),
        s: &str,
        key_literal: bool,
    ) -> Option<(usize, usize)> {
        loop {
            let (t, c) = pos;
            let plan = &self.plans[t];
            let col = &plan.columns[c];
            let table = &self.tables[t];
            let def = &table.columns[c];
            let dim = &plan.dims[col.dimension];
            if col.literals.len() >= dim.card
                || plan.count == col.nulls
                || !col.domain.accepts(def, s)
            {
                return None;
            }
            if !col.protected {
                return Some(pos);
            }
            if !key_literal {
                return None;
            }
            if let Some(parent) = col.parent {
                if dim.columns.len() != 1 {
                    return None;
                }
                pos = parent;
                continue;
            }
            let name = std::slice::from_ref(&def.name);
            let single_unique = table.primary_key == name
                || table.unique_keys.iter().any(|k| k == name)
                || table
                    .indexes
                    .iter()
                    .any(|ix| ix.unique && ix.columns == name);
            return single_unique.then_some(pos);
        }
    }

    fn hint(&mut self, pos: (usize, usize), s: &str, key_literal: bool) {
        let Some((t, c)) = self.hint_target(pos, s, key_literal) else {
            return;
        };
        let p = &mut self.plans[t];
        let col = &mut p.columns[c];
        let def = &self.tables[t].columns[c];
        let card = p.dims[col.dimension].card;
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

    pub(super) fn apply_workload(&mut self, analysis: &Analysis) {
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
}
