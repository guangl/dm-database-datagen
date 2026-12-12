//! Collect only predicates that can be mapped to physical columns. Ordered
//! sets keep JSON output deterministic regardless of predicate order.
use std::collections::BTreeSet;

use anyhow::{Result, bail};
use sqlparser::ast::{
    BinaryOperator, Expr, InTarget, JoinConstraint, JoinOperator, ObjectNamePart, TypedString,
    UnaryOperator, Value,
};

use super::{
    ColumnRef,
    bindings::{Binding, column, resolve_column},
};

#[derive(Default)]
pub(super) struct Hints {
    pub(super) equalities: BTreeSet<(ColumnRef, ColumnRef)>,
    pub(super) literals: BTreeSet<(ColumnRef, String)>,
}

impl Hints {
    pub(super) fn join(
        &mut self,
        operator: &JoinOperator,
        bindings: &[Binding],
        left_len: usize,
    ) -> Result<()> {
        let condition = match operator {
            JoinOperator::Join(c)
            | JoinOperator::Inner(c)
            | JoinOperator::Left(c)
            | JoinOperator::LeftOuter(c)
            | JoinOperator::Right(c)
            | JoinOperator::RightOuter(c)
            | JoinOperator::FullOuter(c) => c,
            JoinOperator::CrossJoin(JoinConstraint::None) => return Ok(()),
            _ => bail!("不支持此 JOIN 类型"),
        };
        match condition {
            JoinConstraint::On(condition) => self.predicate(condition, bindings),
            JoinConstraint::Using(keys) => {
                // Either side can contain multiple relations. Only use unambiguous hints.
                let (left, right) = bindings.split_at(left_len);
                for key in keys {
                    let [ObjectNamePart::Identifier(id)] = key.0.as_slice() else {
                        bail!("USING 仅支持列名：{key}");
                    };
                    let parts = std::slice::from_ref(id);
                    if let (Some(a), Some(b)) =
                        (resolve_column(parts, left), resolve_column(parts, right))
                    {
                        self.join_hint(a, b);
                    }
                }
            }
            JoinConstraint::UsingAlias(..) => bail!("不支持带别名的 USING 子句"),
            JoinConstraint::Natural | JoinConstraint::None => (),
        }

        Ok(())
    }

    pub(super) fn predicate(&mut self, expr: &Expr, bindings: &[Binding]) {
        match expr {
            Expr::Nested(inner) => self.predicate(inner, bindings),
            Expr::BinaryOp {
                left,
                op: BinaryOperator::And | BinaryOperator::Or,
                right,
            } => {
                self.predicate(left, bindings);
                self.predicate(right, bindings);
            }
            Expr::BinaryOp {
                left,
                op: BinaryOperator::Eq,
                right,
            } => match (column(left, bindings), column(right, bindings)) {
                (Some(a), Some(b)) => self.join_hint(a, b),
                (Some(c), None) => self.add_literal(c, right),
                (None, Some(c)) => self.add_literal(c, left),
                _ => (),
            },
            Expr::In {
                expr,
                target: InTarget::List(list),
                negated: false,
                global: false,
            } => {
                if let Some(c) = column(expr, bindings) {
                    for item in list {
                        self.add_literal(c.clone(), item);
                    }
                }
            }
            _ => (),
        }
    }

    fn join_hint(&mut self, a: ColumnRef, b: ColumnRef) {
        if a != b {
            self.equalities.insert(if a < b { (a, b) } else { (b, a) });
        }
    }

    fn add_literal(&mut self, column: ColumnRef, expr: &Expr) {
        let value = match unnest(expr) {
            Expr::Value(v) | Expr::TypedString(TypedString { value: v, .. }) => match &v.value {
                Value::SingleQuotedString(s)
                | Value::NationalStringLiteral(s)
                | Value::Number(s, _) => s.clone(),
                _ => return,
            },
            Expr::UnaryOp {
                op: sign @ (UnaryOperator::Minus | UnaryOperator::Plus),
                expr,
            } => {
                let Expr::Value(v) = unnest(expr) else {
                    return;
                };
                let Value::Number(n, _) = &v.value else {
                    return;
                };
                format!("{sign}{n}")
            }
            _ => return,
        };
        self.literals.insert((column, value));
    }
}

fn unnest(mut expr: &Expr) -> &Expr {
    while let Expr::Nested(inner) = expr {
        expr = inner;
    }
    expr
}
