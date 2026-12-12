use std::io::{self, Write};
use std::time::{Duration, Instant};

use tokio::io::{AsyncWrite, AsyncWriteExt};

const BATCH_BYTES: usize = 64 * 1024;

/// Accept ordinary ASCII identifiers and quote each component for SQL.
pub fn table_name(input: &str) -> Result<String, &'static str> {
    let mut names = input.split('.');
    let first = identifier(names.next().unwrap_or_default())?;
    match (names.next(), names.next()) {
        (None, _) => Ok(first),
        (Some(table), None) => Ok(format!("{first}.{}", identifier(table)?)),
        _ => Err("表名格式应为 TABLE 或 SCHEMA.TABLE"),
    }
}

fn identifier(name: &str) -> Result<String, &'static str> {
    let mut bytes = name.bytes();
    if name.len() > 128
        || !bytes
            .next()
            .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        || !bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return Err("名称须为 1 至 128 个 ASCII 字母、数字或下划线，且不能以数字开头");
    }
    Ok(format!("\"{}\"", name.to_ascii_uppercase()))
}

fn write_insert(batch: &mut impl Write, table: &str, id: u64) -> io::Result<()> {
    writeln!(
        batch,
        "INSERT INTO {table} (ID, NAME) VALUES ({id}, 'row_{id}');"
    )
}

fn report_progress(last: &mut Instant, now: Instant, id: u64, rows: u64) {
    if now.duration_since(*last) >= Duration::from_secs(1) {
        log::debug!("SQL 生成进度 {id}/{rows} 行");
        *last = now;
    }
}

pub async fn write_sql(
    mut output: impl AsyncWrite + Unpin,
    table: &str,
    rows: u64,
) -> io::Result<()> {
    log::info!("开始生成 SQL，表 {table}，共 {rows} 行");
    let mut batch = Vec::with_capacity(BATCH_BYTES);
    let mut last_progress = Instant::now();
    for id in 1..=rows {
        write_insert(&mut batch, table, id)?;
        if batch.len() >= BATCH_BYTES || id == rows {
            output.write_all(&batch).await?;
            batch.clear();
            report_progress(&mut last_progress, Instant::now(), id, rows);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
