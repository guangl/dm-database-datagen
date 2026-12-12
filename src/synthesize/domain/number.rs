use anyhow::{Result, bail, ensure};
use std::ops::RangeInclusive;

use super::{Domain, bounds, point, signed_key};
use crate::model::Column;

pub struct Number {
    low: i128,
    high: i128,
    pub(super) scale: i32,
    pub(super) storage: RangeInclusive<i128>,
    allowed: RangeInclusive<i128>,
}

pub(super) fn fits_binary(value: i128, scale: i32, bits: u32) -> bool {
    if value == 0 {
        return true;
    }
    let odd = value.unsigned_abs() >> value.trailing_zeros();
    let fives = 5u128.pow(scale.unsigned_abs());
    let significand = if scale < 0 {
        odd.saturating_mul(fives)
    } else {
        if !odd.is_multiple_of(fives) {
            return false;
        }
        odd / fives
    };
    significand < (1u128 << bits)
}

pub(super) fn decimal(s: &str, scale: i32) -> Option<i128> {
    let s = s.trim();
    let negative = s.starts_with('-');
    let s = s.strip_prefix(['+', '-']).unwrap_or(s);
    let (s, exponent) = match s.split_once(['e', 'E']) {
        Some((mantissa, e)) => (mantissa, e.parse::<i32>().ok()?),
        None => (s, 0),
    };
    let (whole, fraction) = s.split_once('.').unwrap_or((s, ""));
    if whole.is_empty() && fraction.is_empty() {
        return None;
    }
    if !whole
        .bytes()
        .chain(fraction.bytes())
        .all(|c| c.is_ascii_digit())
    {
        return None;
    }
    let digits = format!("{whole}{fraction}");
    if digits.bytes().all(|c| c == b'0') {
        return Some(0);
    }
    let shift = scale as i64 + i64::from(exponent) - i64::try_from(fraction.len()).ok()?;
    let (digits, multiplier) = if shift < 0 {
        let keep = digits.len().saturating_sub((-shift) as usize);
        if !digits[keep..].bytes().all(|c| c == b'0') {
            return None;
        }
        (&digits[..keep], 1)
    } else {
        (
            digits.as_str(),
            10_i128.checked_pow(u32::try_from(shift).ok()?)?,
        )
    };
    // Zero returned above. Removing all digits from a nonzero value fails the scale check.
    let abs = digits.parse::<i128>().ok()?;
    let value = abs.checked_mul(multiplier)?;
    Some(if negative { -value } else { value })
}

fn format_decimal(value: i128, scale: i32) -> String {
    if scale == 0 {
        return value.to_string();
    }
    if scale < 0 {
        return format!("{value}{}", "0".repeat((-scale) as usize));
    }
    let width = scale as usize;
    let mut digits = format!("{:0>width$}", value.unsigned_abs(), width = width + 1);
    digits.insert(digits.len() - width, '.');
    if value < 0 {
        digits.insert(0, '-');
    }
    digits
}

impl Number {
    pub(super) fn build(
        col: &Column,
        kind: &str,
        n: i128,
        args: Option<&str>,
    ) -> Result<(Domain, bool)> {
        let low = col.low.as_deref();
        let high = col.high.as_deref();
        ensure!(
            args.is_none() || matches!(kind, "DECIMAL" | "DEC" | "NUMBER" | "NUMERIC"),
            "不支持的类型参数"
        );
        let (min, max, scale) = match kind {
            "BIT" | "BOOL" | "BOOLEAN" => (0, 1, 0),
            "TINYINT" | "BYTE" => (i8::MIN.into(), i8::MAX.into(), 0),
            "SMALLINT" => (i16::MIN.into(), i16::MAX.into(), 0),
            "INT" | "INTEGER" | "BINARY_INTEGER" | "PLS_INTEGER" => {
                (i32::MIN.into(), i32::MAX.into(), 0)
            }
            "BIGINT" => (i64::MIN.into(), i64::MAX.into(), 0),
            "DECIMAL" | "DEC" | "NUMBER" | "NUMERIC" => {
                let (precision, scale) = match args.and_then(|s| s.split_once(',')) {
                    Some((p, s)) => (Some(p), Some(s)),
                    None => (args, None),
                };
                let precision = super::parameter("precision", col.precision, precision, 38)?;
                let scale = super::parameter("scale", col.scale, scale, 0)?;

                ensure!(
                    (1..=38).contains(&precision) && (-38..=38).contains(&scale),
                    "暂不支持精度 {precision}、小数位 {scale}"
                );
                let max = 10_i128.pow(precision) - 1;
                (-max, max, scale)
            }
            _ => bail!("暂不支持数据类型 {}", col.data_type),
        };
        let l = low.and_then(|s| decimal(s, scale));
        let h = high.and_then(|s| decimal(s, scale));
        let skipped = low.is_some() != l.is_some() || high.is_some() != h.is_some();
        // Give small domains their whole range when the requested NDV requires it.
        let start = l
            .unwrap_or_else(|| {
                h.map(|v| v.saturating_sub(n - 1))
                    .unwrap_or_else(|| 1.min(max.saturating_sub(n - 1)))
            })
            .max(min);
        let (low, high) = bounds(l, h, (start, start.saturating_add(n - 1)), (min, max))?;

        let allowed = l.unwrap_or(min).max(min)..=h.unwrap_or(max).min(max);
        Ok((
            Domain::Number(Self {
                low,
                high,
                scale,
                allowed,
                storage: min..=max,
            }),
            skipped,
        ))
    }

    pub(super) fn capacity(&self) -> u128 {
        (signed_key(self.high) - signed_key(self.low)).saturating_add(1)
    }

    pub(super) fn value(&self, rank: usize, count: usize) -> String {
        format_decimal(point(self.low, self.high, rank, count), self.scale)
    }

    pub(super) fn literal(&self, value: &str) -> Option<String> {
        let value = decimal(value, self.scale)?;
        self.allowed
            .contains(&value)
            .then(|| format_decimal(value, self.scale))
    }
}
