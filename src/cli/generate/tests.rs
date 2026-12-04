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
