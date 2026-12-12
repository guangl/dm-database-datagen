use crate::{
    model::Column,
    query::{Analysis, ColumnRef},
};

use super::{ColumnPlan, Generator};

impl ColumnPlan {
    pub(super) fn key(&self, value: &str) -> String {
        if self.protected {
            self.domain.comparison_key(value)
        } else {
            value.to_owned()
        }
    }

    fn insert_literal(&mut self, def: &Column, target: String) {
        let desired = self.key(&target);
        if self.literals.iter().any(|v| self.key(v) == desired) {
            return;
        }
        if self.protected
            && def
                .distinct
                .is_some_and(|n| n > 0 && n == def.histogram.len() as u64)
            && !def.histogram.iter().any(|b| {
                self.domain
                    .literal(def, &b.value)
                    .is_some_and(|v| self.key(&v) == desired)
            })
        {
            return;
        }
        let source = self.domain.value(self.literals.len(), self.card);
        let source_key = self.key(&source);
        let prior = self
            .substitutions
            .get(&source_key)
            .cloned()
            .unwrap_or(source);
        // A permutation, including targets already in the synthetic domain, preserves NDV.
        if prior != target {
            if self.key(&prior) != desired {
                let other = self
                    .substitutions
                    .iter()
                    .find(|(_, v)| self.key(v) == desired)
                    .map(|(k, _)| k.clone())
                    .unwrap_or(desired);
                self.substitutions.insert(other, prior);
            }
            self.substitutions.insert(source_key, target.clone());
        }
        self.literals.push(target);
    }
}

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

    fn hint(&mut self, (mut t, mut c): (usize, usize), s: &str, key_literal: bool) {
        loop {
            let p = &mut self.plans[t];
            let col = &mut p.columns[c];
            let tdef = &self.tables[t];
            let def = &tdef.columns[c];
            if col.literals.len() >= col.card || p.count == col.nulls {
                return;
            }
            let Some(target) = col.domain.literal(def, s) else {
                return;
            };
            if col.protected {
                if !key_literal {
                    return;
                }
                if let Some(fk) = &col.reference {
                    if fk.composite {
                        return;
                    }
                    (t, c) = (fk.table, fk.column);
                    continue;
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
            return col.insert_literal(def, target);
        }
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
                    anchors.push(col.domain.value(0, col.card));
                }
            }
            for v in anchors {
                self.hint(a, &v, false);
                self.hint(b, &v, false);
            }
        }
    }
}
