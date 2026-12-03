use std::collections::BTreeSet;
use std::ops::ControlFlow;

use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;
use sqlparser::{
    ast::{
        BinaryOperator, Expr, Ident, InTarget, JoinConstraint, JoinOperator, ObjectNamePart, Query,
        Select, SetExpr, Statement, TableFactor, TableWithJoins, TypedString, UnaryOperator, Value,
        Visit, Visitor,
    },
    dialect::Dialect,
    parser::Parser,
    tokenizer::{Token, Tokenizer, Whitespace},
};

use crate::model::TableName;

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

#[derive(Debug)]
struct DmDialect;

impl Dialect for DmDialect {
    fn is_identifier_start(&self, ch: char) -> bool {
        ch.is_alphabetic() || ch == '_'
    }

    fn is_identifier_part(&self, ch: char) -> bool {
        self.is_identifier_start(ch) || ch.is_ascii_digit() || matches!(ch, '$' | '#')
    }

    fn is_delimited_identifier_start(&self, ch: char) -> bool {
        ch == '"'
    }

    fn supports_connect_by(&self) -> bool {
        true
    }
}

pub fn analyze(sql: &str, default_schema: &str) -> Result<Analysis> {
    let sql = sql.trim_start_matches('\u{feff}').trim();
    ensure!(!sql.contains('\0'), "SQL 包含空字符");
    let tokens = Tokenizer::new(&DmDialect, sql).tokenize_with_location()?;
    let mut end = sql.len();
    for token in &tokens {
        match &token.token {
            Token::Whitespace(Whitespace::MultiLineComment(s)) => {
                ensure!(
                    !s.contains("/*") && !s.starts_with('!'),
                    "不支持嵌套或可执行注释"
                );
            }
            Token::Whitespace(_) => (),
            _ if end != sql.len() => bail!("仅支持一条 SELECT 查询"),
            Token::SemiColon => {
                // Token spans count Unicode characters, whereas Rust slices count bytes.
                let start = token.span.start;
                let line_start = sql
                    .split_inclusive('\n')
                    .take(start.line as usize - 1)
                    .map(str::len)
                    .sum::<usize>();
                end = line_start
                    + sql[line_start..]
                        .char_indices()
                        .nth(start.column as usize - 1)
                        .context("无法定位 SQL 终结符")?
                        .0;
            }
            Token::DollarQuotedString(_) | Token::EscapedStringLiteral(_) => {
                bail!("不支持该方言的字符串语法，请使用单引号字符串");
            }
            _ => (),
        }
    }

    let statements = Parser::new(&DmDialect)
        .with_tokens_with_locations(tokens)
        .parse_statements()
        .context("无法解析 SQL")?;
    let [Statement::Query(query)] = statements.as_slice() else {
        bail!("仅支持一条只读 SELECT 或 WITH … SELECT 查询");
    };
    let mut visitor = Analyzer {
        default_schema,
        scopes: vec![],
        tables: BTreeSet::new(),
        equalities: BTreeSet::new(),
        literals: BTreeSet::new(),
    };
    if let ControlFlow::Break(err) = query.visit(&mut visitor) {
        return Err(err);
    }
    ensure!(!visitor.tables.is_empty(), "查询未引用可生成数据的基表");
    Ok(Analysis {
        sql: sql[..end].trim_end().to_owned(),
        tables: visitor.tables.into_iter().collect(),
        equalities: visitor.equalities.into_iter().collect(),
        literals: visitor.literals.into_iter().collect(),
    })
}

fn ident(id: &Ident) -> String {
    if id.quote_style.is_some() {
        id.value.clone()
    } else {
        id.value.to_uppercase()
    }
}

/// Direct CTE children are visited in declaration order, before the query body.
/// A definition sees its own name (DM allows recursion without RECURSIVE) and earlier CTEs.
struct Scope {
    visible: BTreeSet<String>,
    pending: std::vec::IntoIter<String>,
}

struct Analyzer<'a> {
    default_schema: &'a str,
    scopes: Vec<Scope>,
    tables: BTreeSet<TableName>,
    equalities: BTreeSet<(ColumnRef, ColumnRef)>,
    literals: BTreeSet<(ColumnRef, String)>,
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

struct Binding {
    qualifier: Option<String>,
    table: Option<TableName>,
    aliased: bool,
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
        let inherited = if let Some(parent) = self.scopes.last_mut() {
            parent.visible.extend(parent.pending.next());
            parent.visible.clone()
        } else {
            BTreeSet::new()
        };
        let aliases: Vec<_> = query
            .with
            .iter()
            .flat_map(|w| &w.cte_tables)
            .map(|cte| ident(&cte.alias.name))
            .collect();
        let mut visible = inherited.clone();
        visible.extend(aliases.iter().cloned());
        self.body(&query.body, &visible)?;
        self.scopes.push(Scope {
            visible: inherited,
            pending: aliases.into_iter(),
        });
        Ok(())
    }

    fn body(&mut self, body: &SetExpr, ctes: &BTreeSet<String>) -> Result<()> {
        match body {
            SetExpr::Select(select) => self.select(select, ctes),
            SetExpr::SetOperation { left, right, .. } => {
                self.body(left, ctes)?;
                self.body(right, ctes)
            }
            SetExpr::Query(_) => Ok(()), // The visitor enters the nested query in its own scope.
            _ => bail!("查询体只支持 SELECT 和集合运算"),
        }
    }

    fn select(&mut self, select: &Select, ctes: &BTreeSet<String>) -> Result<()> {
        ensure!(select.into.is_none(), "不支持 SELECT INTO");
        ensure!(select.lateral_views.is_empty(), "不支持 LATERAL VIEW");
        let mut bindings = Vec::new();
        for from in &select.from {
            bindings.extend(self.joined(from, ctes)?);
        }
        if let Some(condition) = &select.selection {
            self.hints(condition, &bindings);
        }
        Ok(())
    }

    fn joined(&mut self, from: &TableWithJoins, ctes: &BTreeSet<String>) -> Result<Vec<Binding>> {
        let mut bindings = self.bind(&from.relation, ctes)?;
        for join in &from.joins {
            let left_len = bindings.len();
            bindings.extend(self.bind(&join.relation, ctes)?);
            let condition = match &join.join_operator {
                JoinOperator::Join(c)
                | JoinOperator::Inner(c)
                | JoinOperator::Left(c)
                | JoinOperator::LeftOuter(c)
                | JoinOperator::Right(c)
                | JoinOperator::RightOuter(c)
                | JoinOperator::FullOuter(c) => c,
                JoinOperator::CrossJoin(JoinConstraint::None) => continue,
                _ => bail!("不支持此 JOIN 类型"),
            };
            match condition {
                JoinConstraint::On(condition) => self.hints(condition, &bindings),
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
        }
        Ok(bindings)
    }

    fn bind(&mut self, factor: &TableFactor, ctes: &BTreeSet<String>) -> Result<Vec<Binding>> {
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
                let (schema, name, is_cte) = match name.0.as_slice() {
                    [ObjectNamePart::Identifier(table)] => {
                        let name = ident(table);
                        let is_cte = ctes.contains(&name);
                        (self.default_schema.to_owned(), name, is_cte)
                    }
                    [
                        ObjectNamePart::Identifier(schema),
                        ObjectNamePart::Identifier(table),
                    ] => (ident(schema), ident(table), false),
                    _ => bail!("只支持 表名 或 模式名.表名：{name}"),
                };
                let qualifier = Some(
                    alias
                        .as_ref()
                        .map_or_else(|| name.clone(), |a| ident(&a.name)),
                );
                let mut table = None;
                if !is_cte {
                    let physical = TableName { schema, name };
                    self.tables.insert(physical.clone());
                    if alias.as_ref().is_none_or(|a| a.columns.is_empty()) {
                        table = Some(physical);
                    }
                }
                Ok(vec![Binding {
                    qualifier,
                    table,
                    aliased: alias.is_some(),
                }])
            }
            TableFactor::Derived {
                alias,
                sample: None,
                ..
            }
            | TableFactor::NestedJoin { alias, .. } => {
                if let TableFactor::NestedJoin {
                    table_with_joins, ..
                } = factor
                {
                    let children = self.joined(table_with_joins, ctes)?;
                    if alias.is_none() {
                        return Ok(children);
                    }
                }
                Ok(vec![Binding {
                    qualifier: alias.as_ref().map(|a| ident(&a.name)),
                    table: None,
                    aliased: true,
                }])
            }
            _ => bail!("不支持此 FROM 表达式，请使用基表、CTE 或派生表"),
        }
    }

    fn hints(&mut self, expr: &Expr, bindings: &[Binding]) {
        match expr {
            Expr::Nested(inner) => self.hints(inner, bindings),
            Expr::BinaryOp {
                left,
                op: BinaryOperator::And | BinaryOperator::Or,
                right,
            } => {
                self.hints(left, bindings);
                self.hints(right, bindings);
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
        let value = match expr {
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
                let Expr::Value(v) = expr.as_ref() else {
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

fn column(expr: &Expr, bindings: &[Binding]) -> Option<ColumnRef> {
    let parts = match expr {
        Expr::Identifier(id) => std::slice::from_ref(id),
        Expr::CompoundIdentifier(parts) => parts,
        Expr::Nested(expr) => return column(expr, bindings),
        _ => return None,
    };
    resolve_column(parts, bindings)
}

fn resolve_column(parts: &[Ident], bindings: &[Binding]) -> Option<ColumnRef> {
    let (name, qualifiers) = parts.split_last()?;
    let mut matches = bindings.iter().filter(|binding| match qualifiers {
        [] => true,
        [q] => binding.qualifier.as_ref() == Some(&ident(q)),
        [s, t] => {
            !binding.aliased
                && binding
                    .table
                    .as_ref()
                    .is_some_and(|table| table.schema == ident(s) && table.name == ident(t))
        }
        _ => false,
    });
    let table = matches.next()?.table.as_ref()?;
    matches.next().is_none().then(|| ColumnRef {
        table: table.clone(),
        column: ident(name),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(analysis: &Analysis) -> Vec<String> {
        analysis
            .tables
            .iter()
            .map(|t| format!("{}.{}", t.schema, t.name))
            .collect()
    }

    #[test]
    fn nested_ctes_and_quoted_names() {
        let a = analyze(
            r#"
            WITH q AS (SELECT * FROM archive."Orders"),
                 later AS (SELECT * FROM q JOIN items i ON q.id=i.id)
            SELECT * FROM later WHERE EXISTS (
                WITH items AS (SELECT * FROM inventory) SELECT 1 FROM items
            ) UNION ALL SELECT * FROM "Other"."q" "#,
            "Sales",
        )
        .unwrap();
        assert_eq!(
            names(&a),
            [
                "ARCHIVE.Orders",
                "Other.q",
                "Sales.INVENTORY",
                "Sales.ITEMS"
            ]
        );
    }

    #[test]
    fn recursive_cte_is_not_a_table_and_earlier_siblings_keep_scope() {
        let a = analyze(
            "WITH a AS (SELECT * FROM b), b(n) AS
            (SELECT x FROM t UNION ALL SELECT n+1 FROM b WHERE n<5)
            SELECT * FROM a JOIN b ON a.x=b.n",
            "S",
        )
        .unwrap();
        assert_eq!(names(&a), ["S.B", "S.T"]);
    }

    #[test]
    fn projection_order_by_and_from_subqueries_are_visited() {
        let a = analyze(
            "SELECT (SELECT max(x) FROM a) FROM (SELECT * FROM b) v
            WHERE EXISTS (SELECT 1 FROM c) ORDER BY (SELECT min(x) FROM d)",
            "S",
        )
        .unwrap();
        assert_eq!(names(&a), ["S.A", "S.B", "S.C", "S.D"]);
    }

    #[test]
    fn extracts_only_resolved_filter_values_and_equijoins() {
        let a = analyze(
            "SELECT 1 FROM sales s JOIN detail d ON s.id=d.order_id
            WHERE s.label IN ('O''Brien','ok') AND -2=d.amount AND ambiguous=17
            AND NOT (s.label='gone')",
            "S",
        )
        .unwrap();
        assert_eq!(a.equalities.len(), 1);
        let (a_col, b_col) = &a.equalities[0];
        assert_eq!(
            (a_col.table.name.as_str(), a_col.column.as_str()),
            ("DETAIL", "ORDER_ID")
        );
        assert_eq!(
            (b_col.table.name.as_str(), b_col.column.as_str()),
            ("SALES", "ID")
        );
        let hints: Vec<_> = a
            .literals
            .iter()
            .map(|(c, v)| (c.column.as_str(), v.as_str()))
            .collect();
        assert_eq!(
            hints,
            [("AMOUNT", "-2"), ("LABEL", "O'Brien"), ("LABEL", "ok")]
        );
    }

    #[test]
    fn locates_relations_and_using_keys_inside_a_parenthesized_join() {
        let a = analyze(
            "SELECT * FROM (a JOIN b USING (id, seq)) v JOIN c ON v.id=c.id",
            "S",
        )
        .unwrap();
        assert_eq!(names(&a), ["S.A", "S.B", "S.C"]);
        assert_eq!(a.equalities.len(), 2);
        for (left, right) in a.equalities {
            assert_eq!(left.table.name, "A");
            assert_eq!(right.table.name, "B");
            assert_eq!(left.column, right.column);
        }
    }

    #[test]
    fn outer_join_shorthand_preserves_quoted_keys_and_typed_literals() {
        for join in ["LEFT JOIN", "RIGHT JOIN"] {
            let sql = format!(
                r#"SELECT * FROM a {join} b USING ("itemId")
                   WHERE a.created = DATE '2024-01-02'"#
            );
            let analysis = analyze(&sql, "S").unwrap();
            let [(left, right)] = analysis.equalities.as_slice() else {
                panic!("expected one equality for {join}");
            };
            assert_eq!(left.column, "itemId");
            assert_eq!(right.column, "itemId");
            let [(col, value)] = analysis.literals.as_slice() else {
                panic!("expected one date literal for {join}");
            };
            assert_eq!(col.column, "CREATED");
            assert_eq!(value, "2024-01-02");
        }
    }

    #[test]
    fn preserves_hints_and_unicode_sql_without_terminator() {
        let sql = "SELECT /*+ INDEX(客户 IX客户) */ 'x;y'\r\n FROM 客户";
        let a = analyze(&format!("{sql}; -- 尾注 ;"), "S").unwrap();
        assert_eq!(a.sql, sql);
    }

    #[test]
    fn rejects_non_queries_and_unsupported_inputs_before_explain() {
        for sql in [
            "SELECT * FROM t; DELETE FROM t",
            "DELETE FROM t",
            "SELECT * INTO copy FROM t",
            "SELECT * FROM (SELECT * INTO copy FROM t) v",
            "SELECT * FROM t FOR UPDATE",
            "SELECT * FROM t WHERE EXISTS (SELECT 1 FROM q FOR UPDATE)",
            "SELECT * FROM t WHERE id=?",
            "SELECT * FROM t@other",
            "SELECT * FROM t()",
            "SELECT * FROM a JOIN b USING (a.id)",
            "SELECT * FROM a JOIN b USING (id) AS keys",
            "SELECT * FROM s.x.t",
            "SELECT 1",
            "WITH a AS (SELECT * FROM t) DELETE FROM t",
        ] {
            assert!(analyze(sql, "S").is_err(), "accepted {sql}");
        }
    }
}
