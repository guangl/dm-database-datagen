use std::{
    fs::File,
    io::{BufReader, Read},
    path::Path,
};

use anyhow::{Context, Result, ensure};
use serde::de::DeserializeOwned;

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

pub(crate) fn csv_reader(input: impl Read) -> csv::Reader<impl Read> {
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
