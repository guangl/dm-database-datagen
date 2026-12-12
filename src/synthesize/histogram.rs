use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, hash_map::Entry};

/// Keep the first position for ties after normalization (e.g. 1, 1.0 and 1E0).
/// Each input bucket has a positive frequency. Zero marks a merged bucket.
pub(super) fn merge_equal(weights: &mut Vec<(String, u64)>) -> Option<()> {
    let mut first = HashMap::new();
    for (value, count) in weights.iter_mut() {
        match first.entry(value.as_str()) {
            Entry::Vacant(slot) => {
                slot.insert(count);
            }
            Entry::Occupied(slot) => {
                let total = slot.into_mut();
                **total = total.checked_add(*count)?;
                *count = 0;
            }
        }
    }
    weights.retain(|(_, count)| *count != 0);
    Some(())
}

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
