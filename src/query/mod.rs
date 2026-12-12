//! Read-only SQL analysis for direct CLI input and snapshots.
mod bindings;
mod hints;
pub(crate) mod input;
mod parse;

use std::collections::BTreeSet;
use std::ops::ControlFlow;

use anyhow::{Result, ensure};
use serde::Serialize;
use sqlparser::ast::{Expr, Query, Value, Visit, Visitor};

use crate::model::TableName;
use bindings::{Resolver, ident};
use hints::Hints;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct ColumnRef {
    pub table: TableName,
    pub column: String,
}

#[derive(Debug, Serialize)]
pub struct Analysis {
    pub sql: String,
    pub tables: Vec<TableName>,
    pub equalities: Vec<(ColumnRef, ColumnRef)>,
    pub literals: Vec<(ColumnRef, String)>,
}

pub fn analyze(sql: &str, default_schema: &str) -> Result<Analysis> {
    let (sql, query) = parse::parse(sql)?;
    let mut visitor = Analyzer {
        default_schema,
        scopes: vec![],
        tables: BTreeSet::new(),
        hints: Hints::default(),
    };
    if let ControlFlow::Break(err) = query.visit(&mut visitor) {
        return Err(err);
    }
    ensure!(!visitor.tables.is_empty(), "查询未引用可生成数据的基表");
    Ok(Analysis {
        sql: sql.to_owned(),
        tables: visitor.tables.into_iter().collect(),
        equalities: visitor.hints.equalities.into_iter().collect(),
        literals: visitor.hints.literals.into_iter().collect(),
    })
}

struct Analyzer<'a> {
    default_schema: &'a str,
    scopes: Vec<Scope>,
    tables: BTreeSet<TableName>,
    hints: Hints,
}

impl Visitor for Analyzer<'_> {
    type Break = anyhow::Error;

    fn pre_visit_query(&mut self, query: &Query) -> ControlFlow<Self::Break> {
        match self.enter(query) {
            Ok(()) => ControlFlow::Continue(()),
            Err(err) => ControlFlow::Break(err),
        }
    }

    fn post_visit_query(&mut self, _: &Query) -> ControlFlow<Self::Break> {
        self.scopes.pop();
        ControlFlow::Continue(())
    }

    fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<Self::Break> {
        if matches!(expr, Expr::Value(v) if matches!(v.value, Value::Placeholder(_))) {
            return ControlFlow::Break(anyhow::anyhow!("请先用实际值替换 SQL 绑定参数"));
        }
        ControlFlow::Continue(())
    }
}

/// sqlparser visits CTE definitions in declaration order before other children.
/// A definition can see itself (even without RECURSIVE) and earlier siblings.
struct Scope {
    aliases: Vec<String>,
    entered: usize,
}

impl Scope {
    fn enter(query: &Query, ancestors: &mut [Scope]) -> Self {
        if let Some(parent) = ancestors.last_mut() {
            parent.entered = (parent.entered + 1).min(parent.aliases.len());
        }
        let aliases = query
            .with
            .iter()
            .flat_map(|w| &w.cte_tables)
            .map(|cte| ident(&cte.alias.name))
            .collect();
        Self {
            aliases,
            entered: 0,
        }
    }

    fn visible<'a>(&'a self, ancestors: &'a [Scope]) -> BTreeSet<&'a str> {
        // The body sees every local CTE but only those visible at the point
        // where this query occurs in the outer scopes.
        ancestors
            .iter()
            .flat_map(|scope| &scope.aliases[..scope.entered])
            .chain(&self.aliases)
            .map(String::as_str)
            .collect()
    }
}

impl Analyzer<'_> {
    fn enter(&mut self, query: &Query) -> Result<()> {
        ensure!(
            query.locks.is_empty() && query.for_clause.is_none(),
            "不支持带 FOR 子句的查询"
        );
        ensure!(
            query.settings.is_none() && query.format_clause.is_none(),
            "不支持此查询选项"
        );
        let scope = Scope::enter(query, &mut self.scopes);
        Resolver {
            default_schema: self.default_schema,
            ctes: scope.visible(&self.scopes),
            tables: &mut self.tables,
            hints: &mut self.hints,
        }
        .body(&query.body)?;
        self.scopes.push(scope);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
