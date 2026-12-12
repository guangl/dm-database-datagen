use super::*;
use std::fs;

// Exercise the destination checks and the final rename with the same writer.
// Simulate the destination becoming a directory while the writer is running.
fn publish(path: Option<&Path>, create_directory: bool) -> Result<()> {
    output::write(path, [], |file| {
        if let Some(path) = path {
            file.write_all(b"report")?;
            if create_directory {
                fs::create_dir(path)?;
            }
        } else {
            assert!(path.is_none());
        }
        Ok(())
    })
}

#[test]
fn invalid_destinations_are_reported_before_publication() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let missing = dir.path().join("missing").join("report");
    for (path, message) in [
        (Path::new("invalid\0path"), "检查输出路径"),
        (dir.path(), "普通文件"),
        (missing.as_path(), "创建输出文件"),
    ] {
        let err = publish(Some(path), false).unwrap_err();
        assert!(err.to_string().contains(message), "{err}");
    }
    assert_eq!(fs::read_dir(dir.path())?.count(), 0);
    Ok(())
}

#[test]
fn failed_publish_keeps_a_concurrently_created_directory() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("report");
    let err = publish(Some(&path), true).unwrap_err();
    assert!(err.to_string().contains("保存输出文件"));
    // tempfile keeps the staged path alive in its error until the caller drops it.
    drop(err);
    assert!(path.is_dir());
    assert_eq!(fs::read_dir(dir.path())?.count(), 1);
    Ok(())
}

#[test]
fn successful_publish_replaces_existing_files_and_supports_stdout() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("report");
    fs::write(&path, b"previous")?;
    let input = dir.path().join("input");
    fs::write(&input, b"data")?;
    output::write(
        Some(&path),
        [dir.path().join("absent").as_path(), input.as_path()],
        |out| {
            out.write_all(&fs::read(&input)?)?;
            Ok(())
        },
    )?;
    assert_eq!(fs::read(&path)?, b"data");
    publish(Some(&path), false)?;
    assert_eq!(fs::read(&path)?, b"report");
    publish(None, false)
}

#[test]
fn invalid_input_path_preserves_output() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("report");
    fs::write(&path, b"original")?;
    let err = output::write(Some(&path), [path.as_path()], |_| panic!("same file")).unwrap_err();
    assert!(err.to_string().contains("输出不能覆盖输入文件"));
    let invalid = Path::new("broken\0name");
    assert!(output::write(Some(&path), [invalid], |_| panic!("invalid input")).is_err());
    assert_eq!(fs::read(path)?, b"original");
    Ok(())
}
