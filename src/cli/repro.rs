//! Restricted two-table reproduction workflow. Only typed counts and enumerated
//! plan fields cross the boundary. Names are supplied separately at each site.
pub(super) mod config;

use crate::{
    snapshot::model::{TableName, quote},
    snapshot::{ExecutionPlan, FORMAT_VERSION, Snapshot},
};
use anyhow::{Context, Result, ensure};
use clap::Subcommand;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    fs::File,
    io::{BufReader, Write},
    path::{Path, PathBuf},
};

#[derive(Subcommand)]
pub enum Action {
    /// 在生产域内通过源 JDBC 连接采集分布并输出复现包
    Capture {
        #[arg(skip)]
        source: crate::jdbc::SourceConnection,
        #[arg(long)]
        sql_file: PathBuf,
        #[arg(long)]
        layout: PathBuf,
        /// 包含故障过滤值 a 和 b 的私有 JSON 文件（数字或字符串）
        #[arg(long)]
        params: PathBuf,
        #[arg(long)]
        incident_plan: Option<PathBuf>,
        #[arg(long)]
        runtime: Option<PathBuf>,
    },
    #[command(flatten)]
    Offline(OfflineAction),
}

#[derive(Subcommand)]
pub enum OfflineAction {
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
fn read<T: DeserializeOwned>(p: &Path) -> Result<T> {
    let file = File::open(p).with_context(|| format!("打开 {} 失败", p.display()))?;
    serde_json::from_reader(BufReader::new(file))
        .with_context(|| format!("读取 {} 失败", p.display()))
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Layout {
    parent: TableName,
    child: TableName,
    parent_id: String,
    child_id: String,
    foreign_key: String,
    filter_a: String,
    filter_b: String,
    // Position in these lists is the portable identity of an access path.
    indexes: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
struct Group {
    #[serde(alias = "A")]
    a: u64,
    #[serde(alias = "B")]
    b: u64,
    #[serde(alias = "FANOUT")]
    fanout: u64,
    #[serde(alias = "PARENTS")]
    parents: u64,
}

fn groups(mut rows: Vec<Group>) -> Result<Vec<Group>> {
    rows.sort();
    let mut parents = 0u64;
    let mut children = 0u64;
    for g in &rows {
        ensure!(
            g.a <= i64::MAX as u64 && g.b <= i64::MAX as u64 && g.parents > 0,
            "无效分组"
        );
        parents = parents.checked_add(g.parents).context("父表过大")?;
        children = children
            .checked_add(g.fanout.checked_mul(g.parents).context("明细数溢出")?)
            .context("明细表过大")?;
    }
    ensure!(
        parents <= i64::MAX as u64 && children <= i64::MAX as u64,
        "合成键超出 BIGINT 范围"
    );
    ensure!(
        rows.windows(2)
            .all(|w| (w[0].a, w[0].b, w[0].fanout) != (w[1].a, w[1].b, w[1].fanout)),
        "重复分组"
    );
    Ok(rows)
}

impl Layout {
    fn read(path: &Path) -> Result<Self> {
        let l: Self = read(path)?;
        ensure!(
            l.parent.name != l.child.name
                && l.filter_a != l.filter_b
                && l.parent_id != l.filter_a
                && l.parent_id != l.filter_b
                && l.child_id != l.foreign_key,
            "布局中的角色需要不同的表和列"
        );
        ensure!(
            l.indexes
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                == l.indexes.len(),
            "重复索引角色"
        );
        Ok(l)
    }

    fn profile(&self, out: &mut dyn Write) -> Result<()> {
        let rank = |col: &str, bind: &str| {
            format!(
                include_str!("../../jdbc/src/main/resources/profile-rank.sql"),
                quote(col),
                bind
            )
        };
        let query = format!(
            include_str!("../../jdbc/src/main/resources/profile.sql"),
            rank(&self.filter_a, ":a"),
            rank(&self.filter_b, ":b"),
            self.parent,
            quote(&self.foreign_key),
            self.child,
            quote(&self.parent_id)
        );
        writeln!(out, "{};", query.trim_end())?;
        Ok(())
    }
    fn stat_columns(&self) -> [(&TableName, Vec<&String>); 2] {
        [
            (
                &self.parent,
                vec![&self.parent_id, &self.filter_a, &self.filter_b],
            ),
            (&self.child, vec![&self.foreign_key]),
        ]
    }

    fn gather(&self, stats: &[TableStats], out: &mut dyn Write) -> Result<()> {
        let literal = |name: &str| name.replace('\'', "''");
        ensure!(stats.len() == 2, "复现包缺少表统计");
        for ((table, columns), baseline) in self.stat_columns().into_iter().zip(stats) {
            writeln!(
                out,
                "CALL SP_TAB_STAT_INIT('{}','{}');",
                literal(&table.schema),
                literal(&table.name)
            )?;
            for index in &baseline.indexes {
                let name = self
                    .indexes
                    .get(index.role)
                    .context("测试布局缺少索引角色")?;
                writeln!(
                    out,
                    "CALL SP_INDEX_STAT_INIT('{}','{}');",
                    literal(&table.schema),
                    literal(name)
                )?;
            }
            for col in columns {
                writeln!(
                    out,
                    "CALL SP_COL_STAT_INIT('{}','{}','{}');",
                    literal(&table.schema),
                    literal(&table.name),
                    literal(col)
                )?;
            }
        }
        Ok(())
    }
    fn load(
        &self,
        rows: &[Group],
        stats: &[TableStats],
        stats_after: Option<u64>,
        out: &mut dyn Write,
    ) -> Result<()> {
        let total = rows.iter().map(|g| g.parents).sum();
        let gather_at = stats_after.unwrap_or(total);
        ensure!(gather_at <= total, "统计采集位置超出父表行数");
        let val = |v: u64| {
            if v == 0 {
                "NULL".to_owned()
            } else {
                v.to_string()
            }
        };
        let mut parent = 0u64;
        if gather_at == 0 {
            self.gather(stats, out)?;
        }
        let mut child = 0;
        for g in rows {
            for _ in 0..g.parents {
                parent += 1;
                writeln!(
                    out,
                    "INSERT INTO {} ({},{},{}) VALUES ({parent},{},{});",
                    self.parent,
                    quote(&self.parent_id),
                    quote(&self.filter_a),
                    quote(&self.filter_b),
                    val(g.a),
                    val(g.b)
                )?;
                for _ in 0..g.fanout {
                    child += 1i64;
                    writeln!(
                        out,
                        "INSERT INTO {} ({},{}) VALUES ({child},{parent});",
                        self.child,
                        quote(&self.child_id),
                        quote(&self.foreign_key)
                    )?;
                }
                if parent == gather_at {
                    self.gather(stats, out)?;
                }
            }
        }
        writeln!(out, "COMMIT;")?;
        Ok(())
    }
}

#[derive(Serialize, Deserialize, PartialEq, Debug)]
struct Node {
    level: u32,
    operation: String,
    table: Option<usize>,
    index: Option<usize>,
    scan: Option<String>,
    estimate: Option<u64>,
}

fn nodes(plan: &ExecutionPlan, l: &Layout) -> Result<Vec<Node>> {
    ensure!(!plan.rows.is_empty(), "执行计划为空");
    plan.rows
        .iter()
        .map(|row| {
            ensure!(row.len() == plan.columns.len(), "执行计划列数错误");
            let field = |key| -> Result<Option<&str>> {
                let i = plan
                    .columns
                    .iter()
                    .position(|v| v == key)
                    .context("缺少执行计划列")?;
                Ok(row[i].as_deref().filter(|s| !s.is_empty() && *s != "NULL"))
            };
            let op = field("OPERATION")?.context("缺少算子")?;
            // Fail closed: a vendor extension or free text requires explicit support.
            ensure!(
                matches!(
                    op,
                    "NSET2"
                        | "PRJT2"
                        | "BLKUP2"
                        | "SSEK2"
                        | "CSCN2"
                        | "SSCN"
                        | "SSEK"
                        | "HASH2"
                        | "HAGR2"
                        | "SORT3"
                        | "SLCT2"
                        | "NEST LOOP INNER JOIN2"
                        | "HASH2 INNER JOIN"
                        | "MERGE INNER JOIN3"
                        | "PARALLEL"
                        | "CSEK2"
                ),
                "未收录的算子，停止打包"
            );
            let table = field("TAB_NAME")?
                .map(|name| {
                    [&l.parent.name, &l.child.name]
                        .iter()
                        .position(|n| n.as_str() == name)
                        .context("计划表未映射")
                })
                .transpose()?;
            let index = field("IDX_NAME")?
                .map(|name| {
                    let name = name
                        .strip_suffix("[is_global(0)]")
                        .or_else(|| name.strip_suffix("[is_global(1)]"))
                        .unwrap_or(name);
                    l.indexes
                        .iter()
                        .position(|v| v == name)
                        .context("索引未映射")
                })
                .transpose()?;
            let scan = field("SCAN_TYPE")?;
            ensure!(
                matches!(scan, None | Some("ASC" | "DESC")),
                "未收录的扫描类型"
            );
            Ok(Node {
                level: field("LEVEL_ID")?.context("缺少层级")?.parse()?,
                operation: op.into(),
                table,
                index,
                scan: scan.map(str::to_owned),
                estimate: field("ROW_NUMS")?.map(str::parse).transpose()?,
            })
        })
        .collect()
}

#[derive(Serialize, Deserialize, PartialEq)]
struct TableStats {
    rows: Option<u64>,
    blocks: Option<u64>,
    columns: Vec<ColumnStats>,
    indexes: Vec<IndexStats>,
}
#[derive(Serialize, Deserialize, PartialEq)]
struct IndexStats {
    role: usize,
    distinct: Option<u64>,
    leaf_blocks: Option<u64>,
    blevel: Option<u64>,
}
#[derive(Serialize, Deserialize, PartialEq)]
struct ColumnStats {
    distinct: Option<u64>,
    nulls: Option<u64>,
    bucket_counts: Vec<u64>,
}
#[derive(Serialize, Deserialize)]
struct Case {
    runtime: Option<Vec<RuntimeNode>>,
    version: u32,
    incident_plan: bool,
    groups: Vec<Group>,
    stats: Vec<TableStats>,
    plan: Vec<Node>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RuntimeNode {
    actual_rows: Option<u64>,
    elapsed_us: Option<u64>,
    spill_bytes: Option<u64>,
}

fn runtime(path: Option<PathBuf>, n: usize) -> Result<Option<Vec<RuntimeNode>>> {
    let Some(p) = path else { return Ok(None) };
    let rows: Vec<RuntimeNode> = read(&p)?;
    ensure!(rows.len() == n, "实测指标与计划节点数不同");
    Ok(Some(rows))
}

fn stats(s: &Snapshot, l: &Layout) -> Result<Vec<TableStats>> {
    ensure!(s.format_version == FORMAT_VERSION, "快照版本不支持");
    l.stat_columns()
        .into_iter()
        .map(|(name, cols)| {
            let t = s
                .tables
                .iter()
                .find(|t| &t.name == name)
                .context("快照缺少布局中的表")?;
            let columns = cols
                .iter()
                .map(|name| {
                    let c = t
                        .columns
                        .iter()
                        .find(|c| &c.name == *name)
                        .context("快照缺少布局中的列")?;
                    let mut bucket_counts: Vec<_> = c.histogram.iter().map(|b| b.count).collect();
                    bucket_counts.sort_unstable();
                    Ok(ColumnStats {
                        distinct: c.distinct,
                        nulls: c.nulls,
                        bucket_counts,
                    })
                })
                .collect::<Result<_>>()?;
            Ok(TableStats {
                indexes: l
                    .indexes
                    .iter()
                    .enumerate()
                    .filter_map(|(role, n)| {
                        t.indexes.iter().find(|i| &i.name == n).map(|i| IndexStats {
                            role,
                            distinct: i.distinct,
                            leaf_blocks: i.leaf_blocks,
                            blevel: i.blevel,
                        })
                    })
                    .collect(),
                rows: t.rows,
                blocks: t.blocks,
                columns,
            })
        })
        .collect()
}

#[derive(Deserialize)]
struct CaptureData {
    snapshot: Snapshot,
    groups: Vec<Group>,
}

fn pack(
    data: CaptureData,
    layout: &Layout,
    incident_plan: Option<PathBuf>,
    metrics: Option<PathBuf>,
) -> Result<Case> {
    let historical = incident_plan.is_some();
    let plan = incident_plan.map(|p| read(&p)).transpose()?;
    let plan = nodes(plan.as_ref().unwrap_or(&data.snapshot.source_plan), layout)?;
    Ok(Case {
        runtime: runtime(metrics, plan.len())?,
        version: 2,
        incident_plan: historical,
        groups: groups(data.groups)?,
        stats: stats(&data.snapshot, layout)?,
        plan,
    })
}

impl Action {
    pub async fn write(self, file: Option<File>) -> Result<()> {
        match self {
            Self::Offline(action) => super::write_buffered(file, move |out| action.run(out)).await,
            Self::Capture {
                source,
                sql_file,
                layout,
                params,
                incident_plan,
                runtime,
            } => {
                let roles = Layout::read(&layout)?;
                let mut bridge = crate::jdbc::Bridge::new().await?;
                bridge.source = source;
                let captured = bridge.capture(&sql_file, &roles, &params).await?;
                let data = crate::snapshot::read_json(&captured).await?;
                let case = pack(data, &roles, incident_plan, runtime)?;
                super::write_buffered(file, move |out| {
                    Ok(serde_json::to_writer_pretty(out, &case)?)
                })
                .await
            }
        }
    }
    pub fn check_output(&self, path: &Path) -> Result<()> {
        if !path.try_exists()? {
            return Ok(());
        }
        let files: Vec<_> = match self {
            Self::Capture {
                sql_file,
                layout,
                params,
                incident_plan,
                runtime,
                ..
            } => [sql_file, layout, params]
                .into_iter()
                .chain(incident_plan)
                .chain(runtime)
                .collect(),
            Self::Offline(action) => action.inputs(),
        };
        for f in files {
            ensure!(!same_file::is_same_file(f, path)?, "输出不能覆盖输入")
        }
        Ok(())
    }
}

impl OfflineAction {
    fn inputs(&self) -> Vec<&PathBuf> {
        match self {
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
        }
    }

    fn run(self, out: &mut dyn Write) -> Result<()> {
        match self {
            Self::Profile { layout } => Layout::read(&layout)?.profile(out)?,
            Self::Pack {
                snapshot,
                layout,
                groups: input,
                incident_plan,
                runtime: metrics,
            } => {
                let data = CaptureData {
                    snapshot: read(&snapshot)?,
                    groups: read(&input)?,
                };
                let case = pack(data, &Layout::read(&layout)?, incident_plan, metrics)?;
                serde_json::to_writer_pretty(out, &case)?;
            }
            Self::Sql {
                case,
                layout,
                stats_after,
            } => {
                let c: Case = read(&case)?;
                ensure!(matches!(c.version, 1 | 2), "不支持的复现包版本");
                Layout::read(&layout)?.load(&groups(c.groups)?, &c.stats, stats_after, out)?;
            }
            Self::Compare {
                case,
                snapshot,
                layout,
                groups: input,
                runtime: metrics,
            } => {
                let mut c: Case = read(&case)?;
                if c.version == 1 {
                    let child = c.stats.get_mut(1).context("旧版复现包缺少明细表统计")?;
                    ensure!(child.columns.len() == 2, "旧版明细表列统计格式错误");
                    child.columns.remove(0);
                }
                ensure!(matches!(c.version, 1 | 2), "不支持的复现包版本");
                let l = Layout::read(&layout)?;
                let s: Snapshot = read(&snapshot)?;
                let target = nodes(&s.source_plan, &l)?;
                let target_runtime = runtime(metrics, target.len())?;
                let differences:Vec<_>=(0..target.len().max(c.plan.len())).filter(|&i|c.plan.get(i)!=target.get(i)).map(|i|serde_json::json!({"position":i,"baseline":c.plan.get(i),"target":target.get(i)})).collect();
                let measured = stats(&s, &l)?;
                serde_json::to_writer_pretty(
                    out,
                    &serde_json::json!({"incident_plan":c.incident_plan,"baseline_runtime":c.runtime,"target_runtime":target_runtime,"operator_differences":differences,"compared_stats_equal":measured==c.stats,"baseline_stats":c.stats,"target_stats":measured,"groups_equal":groups(read(&input)?)?==groups(c.groups)?}),
                )?;
            }
        }
        Ok(())
    }
}
