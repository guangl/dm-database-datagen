use anyhow::{Result, ensure};

use super::Domain;
use crate::model::Column;

pub struct Float {
    low: f64,
    high: f64,
    pub(super) single: bool,
}

// Adjacent representable numbers get adjacent keys, with one key for signed zero.
fn float_key(value: f64, single: bool) -> u64 {
    let (bits, sign, mask) = if single {
        (
            (value as f32).to_bits() as u64,
            1_u64 << 31,
            u32::MAX as u64,
        )
    } else {
        (value.to_bits(), 1_u64 << 63, u64::MAX)
    };
    if bits & sign == 0 {
        bits + sign
    } else {
        (!bits & mask) + 1
    }
}

fn from_float_key(key: u64, single: bool) -> String {
    let (sign, mask) = if single {
        (1_u64 << 31, u32::MAX as u64)
    } else {
        (1_u64 << 63, u64::MAX)
    };
    let bits = if key >= sign {
        key - sign
    } else {
        !(key - 1) & mask
    };
    if single {
        f32::from_bits(bits as u32).to_string()
    } else {
        f64::from_bits(bits).to_string()
    }
}

impl Float {
    pub(super) fn build(col: &Column, single: bool, n: i128) -> Result<(Domain, bool)> {
        let low = col.low.as_deref();
        let high = col.high.as_deref();
        let finite = |s: &str| s.parse::<f64>().ok().filter(|v| v.is_finite());
        let l = low.and_then(finite);
        let h = high.and_then(finite);
        let skipped = low.is_some() != l.is_some() || high.is_some() != h.is_some();
        let low = l.unwrap_or_else(|| h.map(|v| v - n as f64 + 1.0).unwrap_or(1.0));
        let high = h.unwrap_or(low + n as f64 - 1.0);
        ensure!(
            low <= high && (!single || (low >= -(f32::MAX as f64) && high <= f32::MAX as f64)),
            "无效浮点上下界"
        );

        Ok((Domain::Float(Self { low, high, single }), skipped))
    }

    pub(super) fn capacity(&self) -> u128 {
        (float_key(self.high, self.single) - float_key(self.low, self.single)) as u128 + 1
    }

    pub(super) fn value(&self, rank: usize, count: usize) -> String {
        let Self { low, high, single } = self;
        if rank == 0 {
            return from_float_key(float_key(*low, *single), *single);
        }
        let value = if rank + 1 == count {
            *high
        } else {
            let t = rank as f64 / (count - 1) as f64;
            if low.is_sign_negative() == high.is_sign_negative() {
                low + (high - low) * t
            } else {
                (1.0 - t) * low + t * high
            }
        };
        let first = float_key(*low, *single);
        let last = float_key(*high, *single);
        let span = (last - first) as u128;
        let fraction = (float_key(value, *single).clamp(first, last) - first) as u128;
        // Reserve one representable value per rank, also for a very narrow interval.
        let offset = rank as u128 + fraction * (span - (count - 1) as u128) / span;
        from_float_key(first + offset as u64, *single)
    }

    pub(super) fn literal(&self, column: &Column, text: &str) -> Option<String> {
        let x = text.parse::<f64>().ok()?;
        let valid = x.is_finite()
            && (!self.single || (x as f32).is_finite())
            && column
                .low
                .as_deref()
                .and_then(|s| s.parse::<f64>().ok())
                .is_none_or(|v| x >= v)
            && column
                .high
                .as_deref()
                .and_then(|s| s.parse::<f64>().ok())
                .is_none_or(|v| x <= v);
        valid.then(|| from_float_key(float_key(x, self.single), self.single))
    }
}
