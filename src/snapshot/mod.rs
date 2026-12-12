//! Normalize file formats on input. Reproduction needs only statistics and plans,
//! while row generation also requires a consistent SQL and foreign-key graph.
mod files;

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use crate::{
    model::{Table, TableName},
    query::{self, Analysis},
};

#[derive(Deserialize, Serialize)]
pub(crate) struct ExecutionPlan {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
}

pub(crate) struct Snapshot {
    source_db_id: String,
    default_schema: String,
    query: SourceQuery,
    pub tables: Vec<Table>,
    pub source_plan: ExecutionPlan,
}

// TOML derives its roots from SQL. JSON exports carry an independent root list
// and do not require parsing SQL for the narrower reproduction workflow.
enum SourceQuery {
    Parsed(Analysis),
    Exported { sql: String, roots: Vec<TableName> },
}

pub(crate) struct AnalyzedSnapshot {
    pub query: Analysis,
    pub tables: Vec<Table>,
    pub source_plan: ExecutionPlan,
}

impl Snapshot {
    pub(crate) fn analyze(self) -> Result<AnalyzedSnapshot> {
        ensure!(
            !self.default_schema.is_empty() && !self.source_db_id.trim().is_empty(),
            "快照缺少源库标识或默认模式"
        );
        let plan = self.source_plan;
        ensure!(
            !plan.columns.is_empty()
                && !plan.rows.is_empty()
                && plan.rows.iter().all(|r| r.len() == plan.columns.len()),
            "快照中的源执行计划不完整"
        );

        let query = match self.query {
            SourceQuery::Parsed(query) => query,
            SourceQuery::Exported { sql, roots } => {
                let mut query = query::analyze(&sql, &self.default_schema)?;
                let declared: BTreeSet<_> = roots.iter().collect();
                resolve_dual(&mut query, &self.default_schema, |name| {
                    declared.contains(name)
                });
                ensure!(
                    declared.len() == roots.len() && declared == query.tables.iter().collect(),
                    "快照的基表列表与 SQL 不一致"
                );
                query
            }
        };
        ensure!(!query.tables.is_empty(), "快照的基表列表与 SQL 不一致");
        validate_tables(&self.tables, &query.tables)?;
        Ok(AnalyzedSnapshot {
            query,
            tables: self.tables,
            source_plan: plan,
        })
    }
}

// A local DUAL shadows DM's public one-row relation.
fn resolve_dual(query: &mut Analysis, schema: &str, is_local: impl Fn(&TableName) -> bool) {
    query
        .tables
        .retain(|t| t.schema != schema || t.name != "DUAL" || is_local(t));
}

fn validate_tables(tables: &[Table], roots: &[TableName]) -> Result<()> {
    let by_name: BTreeMap<_, _> = tables.iter().map(|t| (&t.name, t)).collect();
    ensure!(by_name.len() == tables.len(), "快照中存在重复的表");
    let mut pending = roots.iter().collect::<Vec<_>>();
    let mut seen = BTreeSet::new();
    while let Some(name) = pending.pop() {
        if seen.insert(name) {
            let table = by_name
                .get(name)
                .with_context(|| format!("快照缺少表 {name} 的定义"))?;
            ensure!(!table.ddl.trim().is_empty(), "快照缺少 {name} 的 DDL");
            let columns: BTreeSet<_> = table.columns.iter().map(|c| &c.name).collect();
            ensure!(
                !columns.is_empty() && columns.len() == table.columns.len(),
                "快照中表 {name} 的列为空或重复"
            );
            pending.extend(table.foreign_keys.iter().map(|f| &f.parent));
        }
    }
    ensure!(
        seen.len() == by_name.len(),
        "快照包含 SQL 或其外键未引用的表"
    );

    Ok(())
}
