use std::{
    fs::File,
    io::{BufReader, Read},
    path::Path,
};

use anyhow::{Context, Result, ensure};
use serde::de::DeserializeOwned;

use super::{ExecutionPlan, FORMAT_VERSION, Snapshot, model::Table};

pub(crate) fn extension(path: &Path, value: &str) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case(value))
}

pub(crate) fn json<T: DeserializeOwned>(path: &Path) -> Result<T> {
    let file = File::open(path).with_context(|| format!("打开 {} 失败", path.display()))?;
    serde_json::from_reader(BufReader::new(file))
        .with_context(|| format!("读取 {} 失败", path.display()))
}

fn csv_reader(input: impl Read) -> csv::Reader<impl Read> {
    csv::ReaderBuilder::new()
        .trim(csv::Trim::All)
        .from_reader(input)
}

pub(crate) fn records<T: DeserializeOwned>(path: &Path, fields: &[&str]) -> Result<Vec<T>> {
    if !extension(path, "csv") {
        return json(path);
    }
    let result = || -> Result<Vec<T>> {
        let mut reader = csv_reader(File::open(path)?);
        let names = reader
            .headers()?
            .iter()
            .map(str::to_ascii_lowercase)
            .collect::<csv::StringRecord>();
        ensure!(
            names.len() == fields.len()
                && fields
                    .iter()
                    .all(|key| names.iter().any(|name| name == *key)),
            "CSV 表头需要 {}",
            fields.join(",")
        );
        reader.set_headers(names);
        Ok(reader.deserialize().collect::<Result<_, _>>()?)
    };
    result().with_context(|| format!("读取 {} 失败", path.display()))
}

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

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct TomlSnapshot {
    source: String,
    schema: String,
    sql: String,
    plan: String,
    tables: Vec<Table>,
}

impl Snapshot {
    pub(crate) fn from_file(path: &Path) -> Result<Self> {
        if !extension(path, "toml") {
            return json(path);
        }
        let load = || -> Result<Self> {
            let input: TomlSnapshot = toml::from_str(&std::fs::read_to_string(path)?)?;
            let mut roots = crate::query::analyze(&input.sql, &input.schema)?.tables;
            roots.retain(|t| {
                t.name != "DUAL"
                    || t.schema != input.schema
                    || input.tables.iter().any(|table| table.name == *t)
            });
            Ok(Snapshot {
                format_version: FORMAT_VERSION,
                source_db_id: input.source,
                default_schema: input.schema,
                sql: input.sql,
                roots,
                tables: input.tables,
                source_plan: ExecutionPlan::csv(input.plan.as_bytes())?,
            })
        };
        load().with_context(|| format!("读取 TOML 快照 {} 失败", path.display()))
    }
}
