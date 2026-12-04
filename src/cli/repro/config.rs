use super::{CaptureData, Layout, pack, read_groups};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    layout: Layout,
    snapshot: PathBuf,
    groups: PathBuf,
    output: Option<PathBuf>,
    incident_plan: Option<PathBuf>,
    runtime: Option<PathBuf>,
}

impl Config {
    fn read(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path).with_context(|| {
            format!(
                "读取 {} 失败，可用 datagen init 生成文件配置",
                path.display()
            )
        })?;
        // Old configs can contain credentials. Do not echo their contents on errors.
        toml::from_str(&text).map_err(|_| {
            anyhow::anyhow!(
                "{} 配置无效，请参照 datagen init 生成的文件输入配置",
                path.display()
            )
        })
    }
}

pub(crate) async fn run(path: &Path, output: Option<PathBuf>) -> Result<()> {
    let config = Config::read(path)?;
    config.layout.validate()?;
    let base = path.parent().unwrap_or(Path::new("."));
    let output =
        output.unwrap_or_else(|| base.join(config.output.unwrap_or_else(|| "case.json".into())));
    let snapshot = base.join(config.snapshot);
    let groups = base.join(config.groups);
    let plan = config.incident_plan.map(|p| base.join(p));
    let runtime = config.runtime.map(|p| base.join(p));
    if output.try_exists()? {
        for input in [path, &snapshot, &groups]
            .into_iter()
            .chain(plan.as_deref())
            .chain(runtime.as_deref())
        {
            ensure!(
                !same_file::is_same_file(input, &output)?,
                "输出不能覆盖输入"
            );
        }
    }
    crate::cli::write_to(Some(&output), |file| {
        crate::cli::write_buffered(file, move |out| {
            let data = CaptureData {
                snapshot: crate::snapshot::Snapshot::from_file(&snapshot)?,
                groups: read_groups(&groups)?,
            };
            Ok(serde_json::to_writer_pretty(
                out,
                &pack(data, &config.layout, plan, runtime)?,
            )?)
        })
    })
    .await
}
