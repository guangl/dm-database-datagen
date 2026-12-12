use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::Subcommand;

use super::output;
use crate::repro::{Case, Layout, Sources};

#[derive(Subcommand)]
pub(super) enum Action {
    /// 生成生产域内执行的分组计数查询，绑定 :a 和 :b
    Profile {
        #[arg(long)]
        layout: PathBuf,
    },
    /// 把私有快照与分组计数转换为可审查的复现包
    Pack {
        #[arg(long)]
        snapshot: PathBuf,
        #[arg(long)]
        layout: PathBuf,
        #[arg(long)]
        groups: PathBuf,
        #[arg(long)]
        incident_plan: Option<PathBuf>,
        /// 故障执行已有的逐节点实测指标，节点顺序须与计划相同
        #[arg(long)]
        runtime: Option<PathBuf>,
    },
    /// 为预建的空测试表生成合成 INSERT 和统计收集脚本
    Sql {
        /// 在插入指定数量的父记录及其明细后收集统计；默认在全部装载后收集
        #[arg(long)]
        stats_after: Option<u64>,
        #[arg(long)]
        case: PathBuf,
        #[arg(long)]
        layout: PathBuf,
    },
    /// 比较测试侧快照、实际分布与包内基线
    Compare {
        /// 测试执行的逐节点实测指标
        #[arg(long)]
        runtime: Option<PathBuf>,
        #[arg(long)]
        case: PathBuf,
        #[arg(long)]
        snapshot: PathBuf,
        #[arg(long)]
        layout: PathBuf,
        #[arg(long)]
        groups: PathBuf,
    },
}

pub(super) fn pack(
    sources: Sources,
    layout: Layout,
    layout_path: &Path,
    output: Option<&Path>,
) -> Result<()> {
    output::write(output, sources.paths().chain([layout_path]), |out| {
        let case = sources.capture(&layout)?;
        serde_json::to_writer_pretty(out, &case).context("写入复现包失败")
    })
}

impl Action {
    pub(super) fn run(self, output: Option<&Path>) -> Result<()> {
        match self {
            Self::Profile { layout } => output::write(output, [layout.as_path()], |out| {
                Layout::read(&layout)?.profile(out)
            }),
            Self::Pack {
                snapshot,
                layout,
                groups,
                incident_plan,
                runtime,
            } => {
                let sources = Sources {
                    snapshot,
                    groups,
                    incident_plan,
                    runtime,
                };
                pack(sources, Layout::read(&layout)?, &layout, output)
            }
            Self::Sql {
                case,
                layout,
                stats_after,
            } => output::write(output, [case.as_path(), layout.as_path()], |out| {
                let layout = Layout::read(&layout)?;
                Case::read(&case, &layout)?.write_sql(&layout, stats_after, out)
            }),
            Self::Compare {
                case,
                snapshot,
                layout,
                groups,
                runtime,
            } => {
                let sources = Sources {
                    snapshot,
                    groups,
                    incident_plan: None,
                    runtime,
                };
                output::write(
                    output,
                    sources.paths().chain([case.as_path(), layout.as_path()]),
                    |out| {
                        let layout = Layout::read(&layout)?;
                        let baseline = Case::read(&case, &layout)?;
                        let target = sources.capture(&layout)?;
                        Ok(serde_json::to_writer_pretty(
                            out,
                            &baseline.compare(target),
                        )?)
                    },
                )
            }
        }
    }
}
