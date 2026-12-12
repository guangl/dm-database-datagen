use super::{Generator, Rank};
use std::cmp::Reverse;
use std::collections::BinaryHeap;

/// The DM frequency histogram counts sampled non-null values. Round their quotas
/// jointly so the target has the requested row count and keeps each selected NDV.
pub(super) fn apportion(
    mut weights: Vec<(String, u64)>,
    rows: usize,
    ndv: usize,
    hints: &[String],
) -> Vec<(usize, String)> {
    if rows == 0 || ndv == 0 || weights.is_empty() {
        return vec![];
    }
    weights.sort_by_key(|(value, w)| (!hints.contains(value), Reverse(*w)));
    weights.truncate(rows.min(ndv));
    let total: u128 = weights.iter().map(|(_, w)| *w as u128).sum();
    let scaled: Vec<_> = weights
        .iter()
        .map(|(_, w)| *w as u128 * rows as u128)
        .collect();
    let mut counts: Vec<_> = scaled.iter().map(|&n| (n / total) as usize).collect();
    let mut order: Vec<_> = (0..weights.len()).collect();
    order.sort_by_key(|&i| Reverse(scaled[i] % total));
    let remaining = rows - counts.iter().sum::<usize>();
    for &i in &order[..remaining] {
        counts[i] += 1;
    }
    let mut donors: BinaryHeap<_> = counts
        .iter()
        .enumerate()
        .filter(|&(_, n)| *n > 1)
        .map(|(i, &n)| (n, Reverse(i)))
        .collect();
    for i in 0..counts.len() {
        if counts[i] == 0 {
            let (n, Reverse(donor)) = donors.pop().expect("rows >= selected NDV");
            counts[i] = 1;
            counts[donor] -= 1;
            if n > 2 {
                donors.push((n - 1, Reverse(donor)));
            }
        }
    }
    let mut end = 0;
    weights
        .into_iter()
        .zip(counts)
        .map(|((value, _), n)| {
            end += n;
            (end, value)
        })
        .collect()
}

impl Generator<'_> {
    pub(super) fn prepare_histograms(&mut self) {
        for (t, p) in self.tables.iter().zip(&mut self.plans) {
            for (c, plan) in t.columns.iter().zip(&mut p.columns) {
                if c.histogram.is_empty()
                    || plan.protected
                    || matches!(plan.rank, Rank::First { .. } | Rank::Following { .. })
                {
                    continue;
                }
                if plan.card > c.histogram.len() {
                    self.warnings.push(format!(
                        "{} 列 {} 样本直方图仅包含 {} 种值，小于目标基数 {}，已按目标基数生成",
                        t.name,
                        c.name,
                        c.histogram.len(),
                        plan.card
                    ));
                    continue;
                }
                let mut weights = Vec::new();
                for bucket in &c.histogram {
                    let Some(value) = plan.domain.bucket(c, &bucket.value) else {
                        break;
                    };
                    if bucket.count == 0 {
                        break;
                    }
                    weights.push((value, bucket.count));
                }
                if weights.len() != c.histogram.len() {
                    self.warnings.push(format!(
                        "{} 列 {} 的直方图包含无法转换的值，已回退到列基数和边界",
                        t.name, c.name
                    ));
                    continue;
                }
                let distinct: std::collections::HashSet<_> =
                    weights.iter().map(|(value, _)| value).collect();
                if distinct.len() != weights.len() {
                    self.warnings.push(format!(
                        "{} 列 {} 的直方图包含重复值，已回退到列基数和边界",
                        t.name, c.name
                    ));
                    continue;
                }
                plan.histogram =
                    apportion(weights, p.count - plan.nulls, plan.card, &plan.literals);
            }
        }
    }
}
