use std::{fs::File, io::Read, path::Path};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;

use super::{ExecutionPlan, Snapshot, SourceQuery, resolve_dual};
use crate::{
    files::{csv_reader, extension, json},
    model::{Table, TableName},
    query,
};

const FORMAT_VERSION: u32 = 1;

impl ExecutionPlan {
    fn csv(input: impl Read) -> Result<Self> {
        let mut reader = csv_reader(input);
        let columns: Vec<_> = reader
            .headers()?
            .iter()
            .map(str::to_ascii_uppercase)
            .collect();
        ensure!(
            !columns.is_empty()
                && columns.iter().all(|c| !c.is_empty())
                && columns
                    .iter()
                    .collect::<std::collections::BTreeSet<_>>()
                    .len()
                    == columns.len(),
            "执行计划 CSV 表头为空或重复"
        );
        let mut rows = Vec::new();
        for record in reader.records() {
            rows.push(
                record?
                    .iter()
                    .map(|cell| (!cell.is_empty()).then(|| cell.to_owned()))
                    .collect(),
            );
        }
        ensure!(!rows.is_empty(), "执行计划为空");
        Ok(Self { columns, rows })
    }

    pub(crate) fn read(path: &Path) -> Result<Self> {
        if !extension(path, "csv") {
            return json(path);
        }
        File::open(path)
            .map_err(anyhow::Error::from)
            .and_then(Self::csv)
            .with_context(|| format!("读取执行计划 {} 失败", path.display()))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TomlSnapshot {
    source: String,
    schema: String,
    sql: String,
    plan: String,
    tables: Vec<Table>,
}

#[derive(Deserialize)]
struct JsonSnapshot {
    format_version: u32,
    source_db_id: String,
    default_schema: String,
    sql: String,
    roots: Vec<TableName>,
    tables: Vec<Table>,
    source_plan: ExecutionPlan,
}

impl Snapshot {
    pub(crate) fn from_file(path: &Path) -> Result<Self> {
        if extension(path, "toml") {
            return Self::from_toml(path)
                .with_context(|| format!("读取 TOML 快照 {} 失败", path.display()));
        }
        let input: JsonSnapshot = json(path)?;
        ensure!(
            input.format_version == FORMAT_VERSION,
            "不支持快照版本 {}，需要版本 {FORMAT_VERSION}",
            input.format_version
        );
        Ok(Self {
            source_db_id: input.source_db_id,
            default_schema: input.default_schema,
            query: SourceQuery::Exported {
                sql: input.sql,
                roots: input.roots,
            },
            tables: input.tables,
            source_plan: input.source_plan,
        })
    }

    fn from_toml(path: &Path) -> Result<Self> {
        let input: TomlSnapshot = toml::from_str(&std::fs::read_to_string(path)?)?;
        let mut query = query::analyze(&input.sql, &input.schema)?;
        resolve_dual(&mut query, &input.schema, |name| {
            input.tables.iter().any(|table| &table.name == name)
        });
        Ok(Self {
            source_db_id: input.source,
            default_schema: input.schema,
            query: SourceQuery::Parsed(query),
            tables: input.tables,
            source_plan: ExecutionPlan::csv(input.plan.as_bytes())?,
        })
    }
}
