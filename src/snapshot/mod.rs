pub(crate) mod files;
pub(crate) mod model;

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use crate::query::{self, Analysis};
use model::{Table, TableName};

const FORMAT_VERSION: u32 = 1;

#[derive(Deserialize, Serialize)]
pub struct ExecutionPlan {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
}

impl ExecutionPlan {
    fn validate(&self) -> Result<()> {
        ensure!(
            !self.columns.is_empty()
                && !self.rows.is_empty()
                && self.rows.iter().all(|row| row.len() == self.columns.len()),
            "源执行计划不完整，需有表头、数据行且列数一致"
        );
        let mut names = BTreeSet::new();
        ensure!(
            self.columns.iter().all(|name| {
                !name.trim().is_empty() && names.insert(name.trim().to_ascii_uppercase())
            }),
            "执行计划表头为空或重复"
        );
        Ok(())
    }
}

/// Both on-disk formats produce a checked snapshot with a single parsed query.
pub struct Snapshot {
    pub query: Analysis,
    pub tables: Vec<Table>,
    pub source_plan: ExecutionPlan,
}

impl Snapshot {
    fn new(
        source: &str,
        schema: &str,
        sql: &str,
        roots: Option<&[TableName]>,
        tables: Vec<Table>,
        source_plan: ExecutionPlan,
    ) -> Result<Self> {
        ensure!(
            !schema.trim().is_empty() && !source.trim().is_empty(),
            "快照缺少源库标识或默认模式"
        );
        source_plan.validate()?;
        let mut query = query::analyze(sql, schema)?;
        let catalog: BTreeMap<_, _> = tables.iter().map(|t| (&t.name, t)).collect();
        ensure!(catalog.len() == tables.len(), "快照中存在重复的表");
        // The JSON exporter records whether DUAL is a local table. In TOML its
        // definition disambiguates it from DM's public one-row relation.
        query.tables.retain(|t| {
            t.schema != schema
                || t.name != "DUAL"
                || roots.map_or_else(|| catalog.contains_key(t), |names| names.contains(t))
        });
        ensure!(!query.tables.is_empty(), "快照未引用可生成数据的基表");
        if let Some(roots) = roots {
            let names: BTreeSet<_> = roots.iter().collect();
            ensure!(
                names.len() == roots.len() && names.iter().copied().eq(query.tables.iter()),
                "快照的基表列表与 SQL 不一致"
            );
        }
        let mut pending = query.tables.iter().collect::<Vec<_>>();
        let mut seen = BTreeSet::new();
        while let Some(name) = pending.pop() {
            if !seen.insert(name) {
                continue;
            }
            let table = catalog
                .get(name)
                .with_context(|| format!("快照缺少表 {name} 的定义"))?;
            ensure!(!table.ddl.trim().is_empty(), "快照缺少 {name} 的 DDL");
            let mut columns = BTreeSet::new();
            ensure!(
                !table.columns.is_empty()
                    && table
                        .columns
                        .iter()
                        .all(|c| { !c.name.trim().is_empty() && columns.insert(&c.name) }),
                "快照中表 {name} 的列为空或重复"
            );
            pending.extend(table.foreign_keys.iter().map(|f| &f.parent));
        }
        ensure!(
            seen.len() == tables.len(),
            "快照包含 SQL 或其外键未引用的表"
        );
        Ok(Self {
            query,
            tables,
            source_plan,
        })
    }
}
