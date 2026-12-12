use std::io::Write;

use anyhow::{Context, Result, ensure};

use super::{Case, Group, Layout, TableStats};
use crate::model::quote;

impl Case {
    pub(crate) fn write_sql(
        &self,
        layout: &Layout,
        stats_after: Option<u64>,
        out: &mut dyn Write,
    ) -> Result<()> {
        layout.load(&self.groups, &self.stats, stats_after, out)
    }
}

impl Layout {
    pub(crate) fn profile(&self, out: &mut dyn Write) -> Result<()> {
        let rank =
            |col: &str, bind: &str| format!(include_str!("profile-rank.sql"), quote(col), bind);
        let query = format!(
            include_str!("profile.sql"),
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
        let mut child = 0u64;

        let parent_insert = format!(
            "INSERT INTO {} ({},{},{}) VALUES",
            self.parent,
            quote(&self.parent_id),
            quote(&self.filter_a),
            quote(&self.filter_b)
        );
        let child_insert = format!(
            "INSERT INTO {} ({},{}) VALUES",
            self.child,
            quote(&self.child_id),
            quote(&self.foreign_key)
        );
        for group in rows {
            let (a, b) = (val(group.a), val(group.b));
            for _ in 0..group.parents {
                parent += 1;
                writeln!(out, "{parent_insert} ({parent},{a},{b});")?;
                for _ in 0..group.fanout {
                    child += 1;
                    writeln!(out, "{child_insert} ({child},{parent});")?;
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
