use anyhow::{Result, ensure};

use super::{Domain, interpolate};
use crate::model::Column;

pub struct Text {
    pub(super) length: usize,
    range: Option<TextRange>,
}

enum TextRange {
    Constant(String),
    Pair(String, String),
    Ranked {
        alphabet: &'static [u8],
        width: usize,
        low: u128,
        high: u128,
    },
}

const BASE36: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
const LOWER36: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";

fn text_code(s: &str, alphabet: &[u8]) -> Option<u128> {
    s.bytes().try_fold(0_u128, |n, c| {
        n.checked_mul(alphabet.len() as u128)?
            .checked_add(alphabet.iter().position(|&a| a == c)? as u128)
    })
}

fn text_range(low: &str, high: &str, len: usize) -> Option<TextRange> {
    if low.len() > len || high.len() > len || low > high {
        return None;
    }
    if low.len() != high.len() {
        return None;
    }
    for &alphabet in &[
        &b"0123456789"[..],
        &b"ABCDEFGHIJKLMNOPQRSTUVWXYZ"[..],
        &b"abcdefghijklmnopqrstuvwxyz"[..],
        BASE36,
        LOWER36,
    ] {
        if let (Some(low_num), Some(high_num)) =
            (text_code(low, alphabet), text_code(high, alphabet))
        {
            return Some(TextRange::Ranked {
                alphabet,
                width: low.len(),
                low: low_num,
                high: high_num,
            });
        }
    }
    None
}

fn encode(mut n: u128, alphabet: &[u8], width: usize) -> String {
    let mut bytes = vec![alphabet[0]; width];
    for ch in bytes.iter_mut().rev() {
        *ch = alphabet[(n % alphabet.len() as u128) as usize];
        n /= alphabet.len() as u128;
    }
    String::from_utf8(bytes).expect("ASCII alphabet")
}

impl Text {
    pub(super) fn build(col: &Column, length: usize) -> Result<(Domain, bool)> {
        let low = col.low.as_deref();
        let high = col.high.as_deref();
        ensure!(length > 0, "字符宽度为零");
        // With NDV=2 the two observed endpoints are the complete domain, for
        // any character set or collation. They came from this very column.
        let range = low.zip(high).and_then(|(l, h)| {
            if l.len() > length || h.len() > length {
                None
            } else if l == h {
                Some(TextRange::Constant(l.into()))
            } else if col.distinct == Some(2) {
                Some(TextRange::Pair(l.into(), h.into()))
            } else {
                text_range(l, h, length)
            }
        });
        let skipped = (low.is_some() || high.is_some()) && range.is_none();

        Ok((Domain::Text(Self { length, range }), skipped))
    }

    pub(super) fn capacity(&self) -> u128 {
        match &self.range {
            Some(TextRange::Constant(_)) => 1,
            Some(TextRange::Pair(_, _)) => 2,
            Some(TextRange::Ranked { low, high, .. }) => (high - low).saturating_add(1),
            None => 36_u128.saturating_pow(self.length.min(32) as u32),
        }
    }

    pub(super) fn value(&self, rank: usize, count: usize) -> String {
        match &self.range {
            Some(TextRange::Constant(s)) => s.clone(),
            Some(TextRange::Pair(low, high)) => {
                if rank == 0 {
                    low.clone()
                } else {
                    high.clone()
                }
            }
            Some(TextRange::Ranked {
                low,
                high,
                alphabet,
                width,
            }) => encode(interpolate(*low, *high, rank, count), alphabet, *width),
            None => {
                let width = (count.saturating_sub(1).max(1)).ilog(36) as usize + 1;
                encode(rank as u128, BASE36, width)
            }
        }
    }

    pub(super) fn literal(&self, col: &Column, s: &str) -> Option<String> {
        let valid = match &self.range {
            Some(TextRange::Pair(low, high)) => s == low || s == high,
            Some(TextRange::Constant(only)) => s == only,
            _ => {
                !s.is_empty()
                    && s.len() <= self.length
                    && col.low.as_deref().is_none_or(|v| s >= v)
                    && col.high.as_deref().is_none_or(|v| s <= v)
            }
        };
        valid.then(|| s.to_owned())
    }
}
