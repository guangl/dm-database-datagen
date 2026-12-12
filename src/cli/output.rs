//! Shared output policy for commands that stream to stdout or replace a file.
use std::{
    fs,
    io::{self, BufWriter, Write},
    path::Path,
};

use anyhow::{Context, Result, ensure};
use tempfile::NamedTempFile;
use tokio::io::{AsyncWrite, AsyncWriteExt};

#[derive(Default)]
pub(super) struct Output<'a>(Option<&'a Path>);

impl<'a> Output<'a> {
    pub(super) fn new<'i>(
        path: Option<&'a Path>,
        inputs: impl IntoIterator<Item = &'i Path>,
    ) -> Result<Self> {
        if let Some(path) = path
            && path.try_exists()?
        {
            for input in inputs {
                if input.try_exists()? {
                    ensure!(
                        !same_file::is_same_file(input, path).context("核对输入与输出文件失败")?,
                        "输出不能覆盖输入文件"
                    );
                }
            }
        }
        Ok(Self(path))
    }

    // Serde, clap and the reproduction scripts write synchronously.
    pub(super) async fn buffered(
        self,
        write: impl FnOnce(&mut dyn Write) -> Result<()> + Send + 'static,
    ) -> Result<()> {
        self.write_to(|file| async move {
            tokio::task::spawn_blocking(move || {
                let sink: Box<dyn Write> = match file {
                    Some(file) => Box::new(file),
                    None => Box::new(io::stdout().lock()),
                };
                let mut output = BufWriter::new(sink);
                write(&mut output)?;
                Ok(output.flush()?)
            })
            .await
            .context("输出任务中断")?
        })
        .await
    }

    pub(super) async fn stream(
        self,
        write: impl AsyncFnOnce(&mut (dyn AsyncWrite + Unpin)) -> Result<()>,
    ) -> Result<()> {
        self.write_to(|file| async move {
            let mut out: Box<dyn AsyncWrite + Unpin> = match file {
                Some(file) => Box::new(tokio::fs::File::from_std(file)),
                None => Box::new(tokio::io::stdout()),
            };
            write(&mut *out).await?;
            Ok(out.flush().await?)
        })
        .await
    }

    // Keep the temporary path alive until the writer has successfully flushed.
    async fn write_to<F: Future<Output = Result<()>>>(
        self,
        write: impl FnOnce(Option<fs::File>) -> F,
    ) -> Result<()> {
        let Some(path) = self.0 else {
            return write(None).await;
        };
        match fs::symlink_metadata(path) {
            Ok(metadata) => ensure!(
                metadata.is_file(),
                "输出路径须为普通文件：{}",
                path.display()
            ),
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => {
                return Err(error).with_context(|| format!("检查输出路径 {} 失败", path.display()));
            }
        }
        let parent = path
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let (file, staged) = NamedTempFile::new_in(parent)
            .with_context(|| format!("无法在 {} 中创建输出文件", parent.display()))?
            .into_parts();
        write(Some(file)).await?;
        staged
            .persist(path)
            .with_context(|| format!("保存输出文件 {} 失败", path.display()))?;
        Ok(())
    }
}
