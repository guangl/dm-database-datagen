//! Resolve each SELECT independently. A binding can be visible to a predicate
//! without identifying a physical column (CTEs, derived tables, renamed columns).
use std::collections::BTreeSet;

use anyhow::{Result, bail, ensure};
use sqlparser::ast::{
    Expr, Ident, ObjectName, ObjectNamePart, Select, SetExpr, TableAlias, TableFactor,
    TableWithJoins,
};

use super::{ColumnRef, TableName, hints::Hints};

pub(super) fn ident(id: &Ident) -> String {
    if id.quote_style.is_some() {
        id.value.clone()
    } else {
        id.value.to_uppercase()
    }
}

pub(super) enum Binding {
    Table {
        table: TableName,
        alias: Option<String>,
    },
    Opaque(Option<String>),
}

impl Binding {
    fn qualifier(&self) -> Option<&str> {
        match self {
            Self::Table { table, alias } => Some(alias.as_deref().unwrap_or(&table.name)),
            Self::Opaque(name) => name.as_deref(),
        }
    }
}

pub(super) struct Resolver<'a> {
    pub(super) default_schema: &'a str,
    pub(super) ctes: BTreeSet<&'a str>,
    pub(super) tables: &'a mut BTreeSet<TableName>,
    pub(super) hints: &'a mut Hints,
}

impl Resolver<'_> {
    pub(super) fn body(&mut self, body: &SetExpr) -> Result<()> {
        match body {
            SetExpr::Select(select) => self.select(select),
            SetExpr::SetOperation { left, right, .. } => {
                self.body(left)?;
                self.body(right)
            }
            SetExpr::Query(_) => Ok(()), // The visitor enters the nested query in its own scope.
            _ => bail!("查询体只支持 SELECT 和集合运算"),
        }
    }

    fn select(&mut self, select: &Select) -> Result<()> {
        ensure!(select.into.is_none(), "不支持 SELECT INTO");
        ensure!(select.lateral_views.is_empty(), "不支持 LATERAL VIEW");
        let mut bindings = Vec::new();
        for from in &select.from {
            self.joined(from, &mut bindings)?;
        }
        if let Some(condition) = &select.selection {
            self.hints.predicate(condition, &bindings);
        }
        Ok(())
    }

    fn joined(&mut self, from: &TableWithJoins, bindings: &mut Vec<Binding>) -> Result<()> {
        // ON and USING see only the current join, not preceding comma-separated items.
        let start = bindings.len();
        self.bind(&from.relation, bindings)?;
        for join in &from.joins {
            let left_len = bindings.len() - start;
            self.bind(&join.relation, bindings)?;
            self.hints
                .join(&join.join_operator, &bindings[start..], left_len)?;
        }
        Ok(())
    }

    fn bind(&mut self, factor: &TableFactor, bindings: &mut Vec<Binding>) -> Result<()> {
        match factor {
            TableFactor::Table {
                name,
                alias,
                args,
                with_hints,
                version,
                with_ordinality,
                partitions,
                json_path,
                sample,
                index_directives,
                inheritance,
            } => {
                ensure!(
                    args.is_none()
                        && with_hints.is_empty()
                        && version.is_none()
                        && !with_ordinality
                        && partitions.is_empty()
                        && json_path.is_none()
                        && sample.is_none()
                        && index_directives.is_empty()
                        && inheritance.is_none(),
                    "只支持普通基表引用：{name}"
                );
                bindings.push(self.table(name, alias.as_ref())?);
            }
            TableFactor::Derived {
                alias,
                sample: None,
                ..
            } => {
                bindings.push(Binding::Opaque(alias.as_ref().map(|a| ident(&a.name))));
            }
            TableFactor::NestedJoin {
                table_with_joins,
                alias,
            } => {
                let start = bindings.len();
                self.joined(table_with_joins, bindings)?;
                if let Some(alias) = alias {
                    // The alias hides the original names but keeps the inner join hints.
                    bindings.truncate(start);
                    bindings.push(Binding::Opaque(Some(ident(&alias.name))));
                }
            }
            _ => bail!("不支持此 FROM 表达式，请使用基表、CTE 或派生表"),
        }
        Ok(())
    }

    fn table(&mut self, name: &ObjectName, alias: Option<&TableAlias>) -> Result<Binding> {
        let qualifier = alias.map(|a| ident(&a.name));
        let table = match name.0.as_slice() {
            [ObjectNamePart::Identifier(table)] => {
                let name = ident(table);
                if self.ctes.contains(name.as_str()) {
                    return Ok(Binding::Opaque(qualifier.or(Some(name))));
                }
                TableName {
                    schema: self.default_schema.to_owned(),
                    name,
                }
            }
            [
                ObjectNamePart::Identifier(schema),
                ObjectNamePart::Identifier(table),
            ] => TableName {
                schema: ident(schema),
                name: ident(table),
            },
            _ => bail!("只支持 表名 或 模式名.表名：{name}"),
        };
        self.tables.insert(table.clone());
        if alias.is_some_and(|a| !a.columns.is_empty()) {
            return Ok(Binding::Opaque(qualifier));
        }
        Ok(Binding::Table {
            table,
            alias: qualifier,
        })
    }
}

pub(super) fn column(expr: &Expr, bindings: &[Binding]) -> Option<ColumnRef> {
    let parts = match expr {
        Expr::Identifier(id) => std::slice::from_ref(id),
        Expr::CompoundIdentifier(parts) => parts,
        Expr::Nested(expr) => return column(expr, bindings),
        _ => return None,
    };
    resolve_column(parts, bindings)
}

pub(super) fn resolve_column(parts: &[Ident], bindings: &[Binding]) -> Option<ColumnRef> {
    let (name, qualifiers) = parts.split_last()?;
    let (schema, qualifier) = match qualifiers {
        [] => (None, None),
        [name] => (None, Some(ident(name))),
        [schema, name] => (Some(ident(schema)), Some(ident(name))),
        _ => return None,
    };
    let mut matches = bindings.iter().filter(|binding| {
        if qualifier.is_some() && binding.qualifier() != qualifier.as_deref() {
            return false;
        }
        match &schema {
            None => true,
            Some(schema) => {
                matches!(binding, Binding::Table { table, alias: None } if table.schema == *schema)
            }
        }
    });
    // An opaque match still makes another binding ambiguous.
    let Binding::Table { table, .. } = matches.next()? else {
        return None;
    };
    matches.next().is_none().then(|| ColumnRef {
        table: table.clone(),
        column: ident(name),
    })
}
