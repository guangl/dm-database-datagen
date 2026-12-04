use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use tempfile::TempDir;
use toml::Spanned;

use super::{Action, Layout};
use crate::jdbc::{SourceConnection, private_directory};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CaptureConfig {
    sql: String,
    layout: Layout,
    params: Params,
    #[serde(default)]
    source: SourceConnection,
    output: Option<PathBuf>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Params {
    a: Spanned<toml::Value>,
    b: Spanned<toml::Value>,
}

fn json_param(value: Spanned<toml::Value>, text: &str) -> Result<String> {
    Ok(match value.get_ref() {
        toml::Value::String(s) => serde_json::to_string(s)?,
        toml::Value::Integer(i) => i.to_string(),
        // Keep the original decimal digits for JDBC BigDecimal binding.
        toml::Value::Float(f) if f.is_finite() => {
            text[value.span()].trim_start_matches('+').replace('_', "")
        }
        _ => bail!("params.a 和 params.b 须为字符串或有限数字"),
    })
}

pub(crate) struct Prepared {
    pub action: Action,
    pub output: PathBuf,
    pub directory: TempDir,
}

pub(crate) fn prepare(path: &Path, output: Option<PathBuf>) -> Result<Prepared> {
    let text =
        fs::read_to_string(path).with_context(|| format!("读取配置 {} 失败", path.display()))?;
    let config: CaptureConfig = toml::from_str(&text).map_err(|error| {
        // TOML diagnostics can quote the source line, including a password.
        let line = error.span().map_or(1, |s| {
            text.as_bytes()[..s.start]
                .iter()
                .filter(|&&b| b == b'\n')
                .count()
                + 1
        });
        anyhow::anyhow!(
            "{} 第 {line} 行配置无效，请核对 datagen init 示例的字段和类型",
            path.display()
        )
    })?;
    ensure!(!config.sql.trim().is_empty(), "配置中的 sql 为空");
    let output = output.unwrap_or_else(|| {
        path.parent()
            .unwrap_or(Path::new("."))
            .join(config.output.unwrap_or_else(|| "case.json".into()))
    });
    ensure!(
        !output.try_exists()? || !same_file::is_same_file(path, &output)?,
        "输出不能覆盖输入配置"
    );
    let directory = private_directory("datagen-config-")?;
    let sql_file = directory.path().join("query.sql");
    let layout = directory.path().join("layout.json");
    let params = directory.path().join("params.json");
    fs::write(&sql_file, config.sql)?;
    fs::write(&layout, serde_json::to_vec(&config.layout)?)?;
    let a = json_param(config.params.a, &text)?;
    let b = json_param(config.params.b, &text)?;
    fs::write(&params, format!(r#"{{"a":{a},"b":{b}}}"#))?;
    Ok(Prepared {
        directory,
        output,
        action: Action::Capture {
            sql_file,
            layout,
            params,
            source: config.source,
            incident_plan: None,
            runtime: None,
        },
    })
}
