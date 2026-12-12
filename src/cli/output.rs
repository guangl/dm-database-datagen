//! All streaming commands share the same buffer and commit only complete files.
use std::{
    fs,
    io::{self, BufWriter, Write},
    path::Path,
};

use anyhow::{Context, Result, ensure};
use tempfile::NamedTempFile;

const BUFFER_SIZE: usize = 64 * 1024;

pub(super) fn write<'a>(
    path: Option<&Path>,
    inputs: impl IntoIterator<Item = &'a Path>,
    render: impl FnOnce(&mut dyn Write) -> Result<()>,
) -> Result<()> {
    let Some(path) = path else {
        return buffered(io::stdout().lock(), render);
    };
    let mut staged = stage(path, &mut inputs.into_iter())?;
    buffered(&mut staged, render)?;
    commit(staged, path)
}

fn commit(staged: NamedTempFile, path: &Path) -> Result<()> {
    if let Err(error) = staged.persist(path) {
        return Err(error).context(format!("保存输出文件 {} 失败", path.display()));
    }
    Ok(())
}

fn stage(path: &Path, inputs: &mut dyn Iterator<Item = &Path>) -> Result<NamedTempFile> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            ensure!(
                metadata.is_file(),
                "输出路径须为普通文件：{}",
                path.display()
            );
            for input in inputs {
                if input.try_exists()? {
                    ensure!(
                        !same_file::is_same_file(input, path).context("核对输入与输出文件失败")?,
                        "输出不能覆盖输入文件：{}",
                        input.display()
                    );
                }
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(error) => {
            return Err(error).context(format!("检查输出路径 {} 失败", path.display()));
        }
    }
    let parent = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    match NamedTempFile::new_in(parent) {
        Ok(file) => Ok(file),
        Err(error) => Err(error).context(format!("无法在 {} 中创建输出文件", parent.display())),
    }
}

fn buffered(sink: impl Write, render: impl FnOnce(&mut dyn Write) -> Result<()>) -> Result<()> {
    let mut out = BufWriter::with_capacity(BUFFER_SIZE, sink);
    render(&mut out)?;
    Ok(out.flush()?)
}
