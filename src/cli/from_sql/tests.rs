use super::*;

#[tokio::test]
async fn inline_file_and_stdin_must_be_exclusive_and_preserve_sql() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("input.sql");
    let sql = "SELECT '中文' FROM t";
    let bytes = sql.as_bytes();
    fs_err(&file, bytes, "读取 SQL 文件").await;
    tokio::fs::write(&file, [0xff]).await?;
    fs_err(&file, bytes, "解码 SQL 文件").await;
    tokio::fs::write(&file, bytes).await?;
    for (inline, path) in [
        (Some(sql.to_owned()), None),
        (None, Some(file.clone())),
        (None, Some("-".into())),
    ] {
        assert_eq!(read_sql(inline, path, bytes).await?, sql);
    }
    for (inline, path) in [(None, None), (Some(sql.to_owned()), Some(file))] {
        let error = read_sql(inline, path, bytes).await.unwrap_err();
        assert!(error.to_string().contains("需要 --sql"));
    }
    Ok(())
}

async fn fs_err(path: &Path, stdin: &[u8], reason: &str) {
    let err = read_sql(None, Some(path.to_owned()), stdin)
        .await
        .unwrap_err();
    assert!(err.to_string().contains(reason));
}
