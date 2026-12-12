use crate::repro::{Case, Layout};
use anyhow::Result;
use clap::Subcommand;
use std::{
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Subcommand)]
pub enum Action {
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

impl Action {
    pub(super) fn inputs(&self) -> Vec<&Path> {
        let paths = match self {
            Self::Profile { layout } => vec![layout],
            Self::Pack {
                snapshot,
                layout,
                groups,
                incident_plan,
                runtime,
            } => [snapshot, layout, groups]
                .into_iter()
                .chain(incident_plan.iter())
                .chain(runtime.iter())
                .collect(),
            Self::Sql { case, layout, .. } => vec![case, layout],
            Self::Compare {
                case,
                snapshot,
                layout,
                groups,
                runtime,
            } => [case, snapshot, layout, groups]
                .into_iter()
                .chain(runtime.iter())
                .collect(),
        };
        paths.into_iter().map(PathBuf::as_path).collect()
    }

    pub(super) fn run(&self, out: &mut dyn Write) -> Result<()> {
        match self {
            Self::Profile { layout } => Layout::read(layout)?.profile(out),
            Self::Pack {
                snapshot,
                layout,
                groups,
                incident_plan,
                runtime,
            } => {
                let case = Case::pack(
                    &Layout::read(layout)?,
                    snapshot,
                    groups,
                    incident_plan.as_deref(),
                    runtime.as_deref(),
                )?;
                Ok(serde_json::to_writer_pretty(out, &case)?)
            }
            Self::Sql {
                case,
                layout,
                stats_after,
            } => {
                let layout = Layout::read(layout)?;
                let case = Case::read(case, &layout)?;
                layout.load(&case, *stats_after, out)
            }
            Self::Compare {
                case,
                snapshot,
                layout,
                groups,
                runtime,
            } => {
                let layout = Layout::read(layout)?;
                let case = Case::read(case, &layout)?;
                let report = case.compare(&layout, snapshot, groups, runtime.as_deref())?;
                Ok(serde_json::to_writer_pretty(out, &report)?)
            }
        }
    }
}
