use super::*;

// Exercise the destination checks and the final rename with the same writer.
// Simulate the destination becoming a directory while the writer is running.
async fn publish(path: Option<&Path>, create_directory: bool) -> Result<()> {
    write_to(path, |file| async move {
        if let Some(mut file) = file {
            file.write_all(b"report")?;
            if create_directory {
                fs::create_dir(path.unwrap())?;
            }
        } else {
            assert!(path.is_none());
        }
        Ok(())
    })
    .await
}

#[tokio::test]
async fn invalid_destinations_are_reported_before_publication() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let missing = dir.path().join("missing").join("report");
    for (path, message) in [
        (Path::new("invalid\0path"), "检查输出路径"),
        (dir.path(), "普通文件"),
        (missing.as_path(), "创建输出文件"),
    ] {
        let err = publish(Some(path), false).await.unwrap_err();
        assert!(err.to_string().contains(message), "{err}");
    }
    assert_eq!(fs::read_dir(dir.path())?.count(), 0);
    Ok(())
}

#[tokio::test]
async fn failed_publish_keeps_a_concurrently_created_directory() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("report");
    let err = publish(Some(&path), true).await.unwrap_err();
    assert!(err.to_string().contains("保存输出文件"));
    // tempfile keeps the staged path alive in its error until the caller drops it.
    drop(err);
    assert!(path.is_dir());
    assert_eq!(fs::read_dir(dir.path())?.count(), 1);
    Ok(())
}

#[tokio::test]
async fn successful_publish_replaces_existing_files_and_supports_stdout() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("report");
    fs::write(&path, b"previous")?;
    publish(Some(&path), false).await?;
    assert_eq!(fs::read(&path)?, b"report");
    publish(None, false).await
}
