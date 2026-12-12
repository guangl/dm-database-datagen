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

#[test]
fn streams_in_order_even_with_short_writes() -> io::Result<()> {
    struct SlowWriter(Vec<u8>);
    impl Write for SlowWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.write(&buf[..buf.len().min(7)])
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let rows = 2_000;
    let mut writer = SlowWriter(Vec::new());
    write_sql(&mut writer, "\"T\"", rows)?;
    let expected: String = (1..=rows)
        .map(|id| format!("INSERT INTO \"T\" (ID, NAME) VALUES ({id}, 'row_{id}');\n"))
        .collect();
    assert_eq!(writer.0, expected.as_bytes());
    Ok(())
}

#[test]
fn progress_is_throttled_across_batches() {
    let start = Instant::now();
    let mut last = start;
    for (ms, expected) in [(999, 0), (1000, 1000), (1500, 1000), (2100, 2100)] {
        report_progress(&mut last, start + Duration::from_millis(ms), ms, 2100);
        assert_eq!(last, start + Duration::from_millis(expected));
    }
}

#[test]
fn insert_propagates_full_buffer_errors() {
    let mut bytes = [0u8; 6];
    let err = write_insert(&mut bytes.as_mut_slice(), "T", 1).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::WriteZero);
    assert_eq!(&bytes, b"INSERT");
}
