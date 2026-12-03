use std::io::{self, Write};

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

pub fn write_sql(mut output: impl Write, table: &str, rows: u64) -> io::Result<()> {
    for id in 1..=rows {
        writeln!(
            output,
            "INSERT INTO {table} (ID, NAME) VALUES ({id}, 'row_{id}');"
        )?;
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
}
