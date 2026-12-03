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

pub async fn write_sql(
    mut output: impl AsyncWrite + Unpin,
    table: &str,
    rows: u64,
) -> io::Result<()> {
    log::info!("开始生成 SQL，表 {table}，共 {rows} 行");
    let mut batch = Vec::with_capacity(BATCH_BYTES);
    let mut last_progress = Instant::now();
    for id in 1..=rows {
        writeln!(
            batch,
            "INSERT INTO {table} (ID, NAME) VALUES ({id}, 'row_{id}');"
        )?;
        if batch.len() >= BATCH_BYTES || id == rows {
            output.write_all(&batch).await?;
            batch.clear();
            if last_progress.elapsed() >= Duration::from_secs(1) {
                log::debug!("SQL 生成进度 {id}/{rows} 行");
                last_progress = Instant::now();
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_normalized_schema_and_table() {
        assert_eq!(table_name("app.order"), Ok("\"APP\".\"ORDER\"".into()));
        assert!(table_name(&"a".repeat(128)).is_ok());
        assert!(table_name(&"a".repeat(129)).is_err());
    }

    #[test]
    fn rejects_invalid_names_before_generation() {
        for name in ["", ".", "s.", ".t", "a.b.c", "2b", "a b", "\"T\"", "t;DROP"] {
            assert!(table_name(name).is_err(), "{name:?}");
        }
    }

    #[tokio::test]
    async fn streams_all_batches_in_order_to_a_slow_reader() -> io::Result<()> {
        use tokio::io::AsyncReadExt;

        let (writer, mut reader) = tokio::io::duplex(256);
        let rows = 2_000;
        let mut bytes = Vec::new();
        let (generated, read) = tokio::join!(
            write_sql(writer, "\"T\"", rows),
            reader.read_to_end(&mut bytes),
        );
        generated?;
        read?;
        let expected: String = (1..=rows)
            .map(|id| format!("INSERT INTO \"T\" (ID, NAME) VALUES ({id}, 'row_{id}');\n"))
            .collect();
        assert_eq!(bytes, expected.as_bytes());
        Ok(())
    }
}
