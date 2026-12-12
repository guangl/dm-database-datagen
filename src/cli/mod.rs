mod config;
mod from_sql;
mod generate;
mod output;
mod plugin;
mod repro;

use std::{
    io,
    path::{Path, PathBuf},
    process::ExitCode,
    time::Instant,
};

use anyhow::Result;
use clap::{CommandFactory, Parser, Subcommand};
use clap_complete::Shell;

use output::Output;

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

impl Command {
    async fn run(self) -> Result<()> {
        match self {
            Self::Init => config::init(),
            Self::Capture { config, output } => {
                config::capture(
                    config.as_deref().unwrap_or(Path::new("datagen.toml")),
                    output,
                )
                .await
            }
            Self::Repro { action, output } => action.run(output.as_deref()).await,
            Self::FromSql { options, output } => options.run(output.as_deref()).await,
            Self::Generate {
                table,
                rows,
                output,
            } => {
                Output::new(output.as_deref(), [])?
                    .stream(async |out| Ok(generate::write_sql(out, &table, rows).await?))
                    .await
            }
            Self::Completions { shell } => {
                Output::default()
                    .buffered(move |out| {
                        let mut script = Vec::new();
                        clap_complete::generate(shell, &mut Cli::command(), "datagen", &mut script);
                        Ok(out.write_all(&script)?)
                    })
                    .await
            }
            Self::PluginInfo => {
                Output::default()
                    .buffered(|out| Ok(plugin::write_info(out)?))
                    .await
            }
        }
    }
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
    match cli.command.run().await {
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
