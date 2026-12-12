mod from_sql;
mod generate;
mod plugin;
mod repro;

use std::fs;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use anyhow::{Context, Result, ensure};
use clap::{CommandFactory, Parser, Subcommand};
use clap_complete::Shell;
use tempfile::NamedTempFile;
use tokio::io::{AsyncWrite, AsyncWriteExt};

#[derive(Parser)]
#[command(name = "datagen", bin_name = "datagen", version, about)]
struct Cli {
    /// 标准错误日志级别（off、error、warn、info、debug、trace）
    #[arg(
        long,
        global = true,
        env = "DATAGEN_LOG_LEVEL",
        default_value = "info",
        value_name = "LEVEL"
    )]
    log_level: log::LevelFilter,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// 生成可直接运行的配置、TOML 快照和分组 CSV 样例
    Init,
    /// 按 datagen.toml 将输入文件打包为双表复现包
    Capture {
        /// 文件配置路径，默认读取当前目录的 datagen.toml
        #[arg(short, long)]
        config: Option<PathBuf>,
        /// 输出复现包路径
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// 双表等值查询的分布采集、脱敏打包、合成与基线比较
    Repro {
        #[command(subcommand)]
        action: repro::Action,
        #[arg(short, long, global = true)]
        output: Option<PathBuf>,
    },
    /// 从 SQL 文件分析查询，或从快照文件预览行数和生成测试行
    FromSql {
        #[command(flatten)]
        options: from_sql::Options,
        /// 将 UTF-8 JSON 保存为文件，默认写入标准输出
        #[arg(short, long, value_name = "FILE")]
        output: Option<PathBuf>,
    },
    /// 逐行输出 SQL INSERT 语句
    Generate {
        /// 表名，可使用 SCHEMA.TABLE
        #[arg(long, default_value = "DM_DATAGEN", value_parser = generate::table_name)]
        table: String,
        /// 生成的行数，ID 从 1 开始
        #[arg(long, default_value_t = 10)]
        rows: u64,
        /// 将 UTF-8 SQL 保存为文件，默认写入标准输出
        #[arg(short, long, value_name = "FILE")]
        output: Option<PathBuf>,
    },
    /// 输出指定 Shell 的补全脚本
    Completions { shell: Shell },
    #[command(long_flag = "dameng-plugin-info", hide = true)]
    PluginInfo,
}

// serde and clap write synchronously. Stream through a buffered writer on the blocking pool.
async fn write_buffered(
    file: Option<fs::File>,
    write: impl FnOnce(&mut dyn Write) -> Result<()> + Send + 'static,
) -> Result<()> {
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
}

async fn write_command(command: Command, file: Option<fs::File>) -> Result<()> {
    match command {
        Command::Init => {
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
        Command::Capture { config, output } => {
            repro::config::run(
                config.as_deref().unwrap_or(Path::new("datagen.toml")),
                output,
            )
            .await
        }
        Command::Repro { action, .. } => write_buffered(file, move |out| action.run(out)).await,
        Command::FromSql { options, .. } => from_sql::run(options, file).await,
        Command::Generate { table, rows, .. } => {
            let mut out: Box<dyn AsyncWrite + Unpin> = match file {
                Some(file) => Box::new(tokio::fs::File::from_std(file)),
                None => Box::new(tokio::io::stdout()),
            };
            generate::write_sql(&mut out, &table, rows).await?;
            Ok(out.flush().await?)
        }
        Command::Completions { shell } => {
            write_buffered(file, move |out| {
                let mut script = Vec::new();
                clap_complete::generate(shell, &mut Cli::command(), "datagen", &mut script);
                Ok(out.write_all(&script)?)
            })
            .await
        }
        Command::PluginInfo => write_buffered(file, |out| Ok(plugin::write_info(out)?)).await,
    }
}

async fn run(command: Command) -> Result<()> {
    let path = match &command {
        Command::Repro { output, .. }
        | Command::FromSql { output, .. }
        | Command::Generate { output, .. } => output.clone(),
        _ => None,
    };
    if let Some(path) = &path {
        if let Command::FromSql { options, .. } = &command {
            options.check_output(path)?;
        }
        if let Command::Repro { action, .. } = &command {
            action.check_output(path)?;
        }
    }
    write_to(path.as_deref(), |file| write_command(command, file)).await
}

async fn write_to<F: Future<Output = Result<()>>>(
    path: Option<&Path>,
    write: impl FnOnce(Option<fs::File>) -> F,
) -> Result<()> {
    let Some(path) = path else {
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

pub(crate) async fn execute() -> ExitCode {
    let cli = Cli::parse();
    env_logger::Builder::new()
        .filter_level(log::LevelFilter::Off)
        .filter_module(env!("CARGO_CRATE_NAME"), cli.log_level)
        .format_target(false)
        .format_timestamp_millis()
        .init();
    let start = Instant::now();
    let log_completion = matches!(
        cli.command,
        Command::Generate { .. } | Command::FromSql { .. }
    );
    match run(cli.command).await {
        Ok(()) => {
            if log_completion {
                log::info!("输出完成，耗时 {:.2} 秒", start.elapsed().as_secs_f64());
            }
            ExitCode::SUCCESS
        }
        Err(error)
            if error
                .downcast_ref::<io::Error>()
                .is_some_and(|e| e.kind() == io::ErrorKind::BrokenPipe) =>
        {
            ExitCode::SUCCESS
        }
        Err(error) => {
            if log::log_enabled!(log::Level::Error) {
                log::error!("datagen: {error:#}");
            } else {
                eprintln!("datagen: {error:#}");
            }
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests;
