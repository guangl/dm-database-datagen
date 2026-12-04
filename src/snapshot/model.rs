use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct TableName {
    pub schema: String,
    pub name: String,
}

pub fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

impl fmt::Display for TableName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", quote(&self.schema), quote(&self.name))
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Table {
    pub name: TableName,
    pub ddl: String,
    pub rows: Option<u64>,
    pub blocks: Option<u64>,
    pub columns: Vec<Column>,
    #[serde(default)]
    pub indexes: Vec<Index>,
    #[serde(default)]
    pub primary_key: Vec<String>,
    #[serde(default)]
    pub unique_keys: Vec<Vec<String>>,
    #[serde(default)]
    pub foreign_keys: Vec<ForeignKey>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Bucket {
    pub value: String,
    pub count: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Column {
    pub name: String,
    pub data_type: String,
    pub length: Option<u64>,
    pub precision: Option<u32>,
    pub scale: Option<i32>,
    pub nullable: bool,
    #[serde(default)]
    pub identity: bool,
    #[serde(default)]
    pub virtual_column: bool,
    pub sample_rows: Option<u64>,
    pub sample_nulls: Option<u64>,
    pub sample_distinct: Option<u64>,
    pub distinct: Option<u64>,
    pub nulls: Option<u64>,
    pub low: Option<String>,
    pub high: Option<String>,
    #[serde(default)]
    pub histogram: Vec<Bucket>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Index {
    pub name: String,
    pub unique: bool,
    pub columns: Vec<String>,
    pub descending: Vec<bool>,
    pub sample_rows: Option<u64>,
    pub sample_distinct: Option<u64>,
    pub distinct: Option<u64>,
    pub leaf_blocks: Option<u64>,
    pub blevel: Option<u64>,
    pub ddl: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForeignKey {
    pub columns: Vec<String>,
    pub parent: TableName,
    pub parent_columns: Vec<String>,
}
