mod from_sql;
mod generate;
mod jdbc;
mod model;
mod plugin;
mod query;
mod snapshot;
mod sql_input;
mod synthesize;

use std::fs;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, ensure};
use clap::{CommandFactory, Parser, Subcommand};
use clap_complete::Shell;
use tempfile::NamedTempFile;

#[derive(Parser)]
#[command(name = "datagen", bin_name = "datagen", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// 导出可独立运行的达梦 JDBC JAR
    JdbcJar {
        #[arg(short, long, value_name = "FILE")]
        output: PathBuf,
    },
    /// 从源库采集查询涉及的定义、统计和执行计划，可写入独立测试库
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

fn write_command(command: Command, sink: impl Write) -> Result<()> {
    let mut output = BufWriter::new(sink);
    match command {
        Command::JdbcJar { .. } => output.write_all(jdbc::JAR)?,
        Command::FromSql { options, .. } => from_sql::run(options, &mut output)?,
        Command::Generate { table, rows, .. } => generate::write_sql(&mut output, &table, rows)?,
        Command::Completions { shell } => {
            let mut script = Vec::new();
            clap_complete::generate(shell, &mut Cli::command(), "datagen", &mut script);
            output.write_all(&script)?;
        }
        Command::PluginInfo => plugin::write_info(&mut output)?,
    }
    Ok(output.flush()?)
}

fn run(command: Command) -> Result<()> {
    let path = match &command {
        Command::JdbcJar { output } => Some(output.clone()),
        Command::FromSql { output, .. } | Command::Generate { output, .. } => output.clone(),
        _ => None,
    };
    let Some(path) = path else {
        return write_command(command, io::stdout().lock());
    };
    if let Command::FromSql { options, .. } = &command {
        options.check_output(&path)?;
    }
    match fs::symlink_metadata(&path) {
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
    let mut staged = NamedTempFile::new_in(parent)
        .with_context(|| format!("无法在 {} 中创建输出文件", parent.display()))?;
    write_command(command, staged.as_file_mut())?;
    staged
        .persist(&path)
        .with_context(|| format!("保存输出文件 {} 失败", path.display()))?;
    Ok(())
}

fn main() -> ExitCode {
    let command = Cli::parse().command;
    match run(command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error)
            if error
                .downcast_ref::<io::Error>()
                .is_some_and(|e| e.kind() == io::ErrorKind::BrokenPipe) =>
        {
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("datagen: {error:#}");
            ExitCode::FAILURE
        }
    }
}
