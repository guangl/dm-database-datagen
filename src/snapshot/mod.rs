pub(crate) mod model;

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::BufReader,
    path::Path,
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::query::{self, Analysis};
use model::{Table, TableName};

pub const FORMAT_VERSION: u32 = 1;

pub(crate) async fn read_json<T: DeserializeOwned + Send + 'static>(path: &Path) -> Result<T> {
    let path = path.to_owned();
    tokio::task::spawn_blocking(move || {
        let file = File::open(&path).with_context(|| format!("打开 {} 失败", path.display()))?;
        serde_json::from_reader(BufReader::new(file))
            .with_context(|| format!("读取 JSON 文件 {} 失败", path.display()))
    })
    .await
    .context("读取 JSON 文件的任务中断")?
}

#[derive(Deserialize, Serialize)]
pub struct ExecutionPlan {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
}

#[derive(Deserialize)]
pub struct Snapshot {
    pub format_version: u32,
    pub source_db_id: String,
    pub default_schema: String,
    pub sql: String,
    pub roots: Vec<TableName>,
    pub tables: Vec<Table>,
    pub source_plan: ExecutionPlan,
}

impl Snapshot {
    pub async fn read(path: &Path) -> Result<Self> {
        let snapshot: Self = read_json(path).await.context("读取 JDBC 导出的快照失败")?;
        ensure!(
            snapshot.format_version == FORMAT_VERSION,
            "不支持快照版本 {}，需要版本 {FORMAT_VERSION}",
            snapshot.format_version
        );
        Ok(snapshot)
    }

    pub fn analyze(&self) -> Result<Analysis> {
        ensure!(
            !self.default_schema.is_empty() && !self.source_db_id.trim().is_empty(),
            "快照缺少源库标识或默认模式"
        );
        ensure!(
            !self.source_plan.columns.is_empty()
                && !self.source_plan.rows.is_empty()
                && self
                    .source_plan
                    .rows
                    .iter()
                    .all(|r| r.len() == self.source_plan.columns.len()),
            "快照中的源执行计划不完整"
        );
        let mut analysis = query::analyze(&self.sql, &self.default_schema)?;
        let roots: BTreeSet<_> = self.roots.iter().collect();
        // The exporter distinguishes a local table named DUAL from DM's public one-row relation.
        analysis
            .tables
            .retain(|t| t.schema != self.default_schema || t.name != "DUAL" || roots.contains(t));
        ensure!(
            !roots.is_empty()
                && roots.len() == self.roots.len()
                && roots == analysis.tables.iter().collect(),
            "快照的基表列表与 SQL 不一致"
        );
        let tables: BTreeMap<_, _> = self.tables.iter().map(|t| (&t.name, t)).collect();
        ensure!(tables.len() == self.tables.len(), "快照中存在重复的表");
        let mut pending = self.roots.iter().collect::<Vec<_>>();
        let mut seen = BTreeSet::new();
        while let Some(name) = pending.pop() {
            if seen.insert(name) {
                let table = tables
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
            seen.len() == tables.len(),
            "快照包含 SQL 或其外键未引用的表"
        );
        Ok(analysis)
    }
}
