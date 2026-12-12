use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use tempfile::NamedTempFile;

use super::repro;
use crate::repro::{Layout, Sources};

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

pub(super) fn init() -> Result<()> {
    ensure!(
        !Path::new("datagen.toml").try_exists()?,
        "datagen.toml 已存在"
    );
    // Install the config last so an interrupted init can be retried.
    for (path, contents) in [
        (
            "snapshot.toml",
            include_str!("../../examples/snapshot.toml"),
        ),
        ("groups.csv", include_str!("../../examples/groups.csv")),
        ("datagen.toml", include_str!("../../examples/datagen.toml")),
    ] {
        let mut file = NamedTempFile::new_in(".")?;
        file.write_all(contents.as_bytes())?;
        if let Err(error) = file.persist_noclobber(path) {
            if path != "datagen.toml"
                && error.error.kind() == io::ErrorKind::AlreadyExists
                && Path::new(path).is_file()
            {
                continue;
            }
            return Err(error).with_context(|| format!("无法新建 {path}"));
        }
    }
    Ok(())
}

pub(super) async fn capture(path: &Path, output: Option<PathBuf>) -> Result<()> {
    let config = Config::read(path)?;
    config.layout.validate()?;
    let base = path.parent().unwrap_or(Path::new("."));
    let output =
        output.unwrap_or_else(|| base.join(config.output.unwrap_or_else(|| "case.json".into())));
    let sources = Sources {
        snapshot: base.join(config.snapshot),
        groups: base.join(config.groups),
        incident_plan: config.incident_plan.map(|p| base.join(p)),
        runtime: config.runtime.map(|p| base.join(p)),
    };
    repro::pack(sources, config.layout, path, Some(&output)).await
}
