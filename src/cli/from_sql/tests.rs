use super::*;

#[test]
fn inline_file_and_stdin_must_be_exclusive_and_preserve_sql() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("input.sql");
    let sql = "SELECT '中文' FROM t";
    let bytes = sql.as_bytes();
    fs_err(&file, bytes, "读取 SQL 文件");
    std::fs::write(&file, [0xff])?;
    fs_err(&file, bytes, "解码 SQL 文件");
    std::fs::write(&file, bytes)?;
    for (inline, path) in [
        (Some(sql.to_owned()), None),
        (None, Some(file.clone())),
        (None, Some("-".into())),
    ] {
        assert_eq!(read_sql(inline.as_deref(), path.as_deref(), bytes)?, sql);
    }
    for (inline, path) in [(None, None), (Some(sql.to_owned()), Some(file))] {
        let error = read_sql(inline.as_deref(), path.as_deref(), bytes).unwrap_err();
        assert!(error.to_string().contains("需要 --sql"));
    }
    Ok(())
}

fn fs_err(path: &Path, stdin: &[u8], reason: &str) {
    let err = read_sql(None, Some(path), stdin).unwrap_err();
    assert!(err.to_string().contains(reason));
}
