use anyhow::{Context, Result, bail, ensure};
use chrono::{Datelike, NaiveDate, NaiveDateTime, NaiveTime, Timelike};

use crate::snapshot::model::Column;

#[derive(Clone, Debug)]
pub(super) enum Domain {
    Number {
        low: i128,
        high: i128,
        scale: i32,
        storage: std::ops::RangeInclusive<i128>,
        allowed: std::ops::RangeInclusive<i128>,
    },
    Float {
        low: f64,
        high: f64,
        single: bool,
    },
    Temporal {
        low: i128,
        high: i128,
        kind: TimeKind,
        unit: i128,
    },
    Text {
        length: usize,
        range: Option<TextRange>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TimeKind {
    Date,
    Time,
    Timestamp,
}

#[derive(Clone, Debug)]
pub(super) enum TextRange {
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

fn signed_key(x: i128) -> u128 {
    (x as u128) ^ (1 << 127)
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

// Split the quotient before multiplying. Even DECIMAL(38) spans can be interpolated exactly.
fn interpolate(low: u128, high: u128, rank: usize, count: usize) -> u128 {
    if count <= 1 {
        return low;
    }
    let denominator = (count - 1) as u128;
    let span = high - low;
    low + (span / denominator) * rank as u128 + (span % denominator) * rank as u128 / denominator
}

fn point(low: i128, high: i128, rank: usize, count: usize) -> i128 {
    (interpolate(signed_key(low), signed_key(high), rank, count) ^ (1 << 127)) as i128
}

fn decimal(s: &str, scale: i32) -> Option<i128> {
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
    let abs = if digits.is_empty() {
        0
    } else {
        digits.parse::<i128>().ok()?
    };
    let value = abs.checked_mul(multiplier)?;
    Some(if negative { -value } else { value })
}

// Parsing as f64 alone can already round distinct integer keys to the same
// value. Remove powers of two and test the remaining significand exactly.
fn fits_binary(value: i128, scale: i32, bits: u32) -> bool {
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

fn temporal_tick(kind: TimeKind, text: &str) -> Option<i128> {
    // Chrono accepts leap seconds and silently drops excess fractional digits.
    // Neither can be represented by this generator's microsecond clock.
    if text
        .split_once('.')
        .is_some_and(|(_, f)| f.trim_end_matches('0').len() > 6)
    {
        return None;
    }
    match kind {
        TimeKind::Date => {
            let date = NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()?;
            if !(1..=9999).contains(&date.year()) {
                return None;
            }
            Some(
                date.signed_duration_since(NaiveDate::from_ymd_opt(1970, 1, 1)?)
                    .num_days()
                    .into(),
            )
        }
        TimeKind::Timestamp => {
            let normalized = text.replace('T', " ");
            let dt = NaiveDateTime::parse_from_str(&normalized, "%Y-%m-%d %H:%M:%S%.f")
                .ok()
                .or_else(|| {
                    NaiveDate::parse_from_str(text, "%Y-%m-%d")
                        .ok()?
                        .and_hms_opt(0, 0, 0)
                })?;
            if !(1..=9999).contains(&dt.year()) || dt.nanosecond() >= 1_000_000_000 {
                return None;
            }
            Some(dt.and_utc().timestamp_micros().into())
        }
        TimeKind::Time => {
            let t = NaiveTime::parse_from_str(text, "%H:%M:%S%.f").ok()?;
            if t.nanosecond() >= 1_000_000_000 {
                return None;
            }
            Some(
                i128::from(t.num_seconds_from_midnight()) * 1_000_000
                    + i128::from(t.nanosecond() / 1000),
            )
        }
    }
}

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
    if low == high {
        return Some(TextRange::Constant(low.into()));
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

fn bounds<T: Ord + Copy>(
    low: Option<T>,
    high: Option<T>,
    defaults: (T, T),
    limits: (T, T),
) -> Result<(T, T)> {
    let low = low
        .unwrap_or_else(|| defaults.0.min(high.unwrap_or(limits.1)))
        .max(limits.0);
    let high = high.unwrap_or_else(|| defaults.1.max(low)).min(limits.1);
    ensure!(low <= high, "统计上下界与列类型范围不一致");
    Ok((low, high))
}

fn parameter<T: std::str::FromStr + PartialEq>(
    field: &str,
    explicit: Option<T>,
    inline: Option<&str>,
    default: T,
) -> Result<T> {
    let Some(raw) = inline else {
        return Ok(explicit.unwrap_or(default));
    };
    let value = raw
        .trim()
        .parse::<T>()
        .ok()
        .with_context(|| format!("无效的 {field} 类型参数"))?;
    ensure!(
        explicit.is_none_or(|v| v == value),
        "类型声明与 {field} 冲突"
    );
    Ok(value)
}

impl Domain {
    pub(super) fn new(col: &Column, n: usize) -> Result<(Self, bool)> {
        let kind = col.data_type.trim().to_ascii_uppercase();
        let (kind, args) = match kind.split_once('(') {
            Some((name, tail)) => {
                let (args, suffix) = tail.split_once(')').context("类型声明缺少右括号")?;
                let name = name.trim();
                ensure!(
                    suffix.trim().is_empty()
                        || (matches!(name, "TIME" | "TIMESTAMP")
                            && suffix.trim() == "WITHOUT TIME ZONE"),
                    "不支持的类型后缀"
                );
                (name, Some(args))
            }
            None => (kind.as_str(), None),
        };
        let low = col.low.as_deref();
        let high = col.high.as_deref();
        let n = n.max(1) as i128;
        if matches!(
            kind,
            "CHAR"
                | "CHARACTER"
                | "VARCHAR"
                | "VARCHAR2"
                | "NVARCHAR"
                | "NVARCHAR2"
                | "NCHAR"
                | "CHARACTER VARYING"
                | "TEXT"
                | "CLOB"
                | "LONGVARCHAR"
                | "LONG"
                | "NCLOB"
        ) {
            // The fallback for short strings is not a storage limit for large objects.
            let default_length = match kind {
                "TEXT" | "CLOB" | "LONGVARCHAR" | "LONG" | "NCLOB" => u64::MAX,
                _ => 256,
            };
            let length = parameter("length", col.length, args, default_length)?
                .min(usize::MAX as u64) as usize;
            ensure!(length > 0, "字符宽度为零");
            // With NDV=2 the two observed endpoints are the complete domain, for
            // any character set or collation. They came from this very column.
            let range = low.zip(high).and_then(|(l, h)| {
                if l.len() > length || h.len() > length {
                    return None;
                }
                if l == h {
                    Some(TextRange::Constant(l.into()))
                } else if col.distinct == Some(2) {
                    Some(TextRange::Pair(l.into(), h.into()))
                } else {
                    text_range(l, h, length)
                }
            });
            let skipped = (low.is_some() || high.is_some()) && range.is_none();
            return Ok((Self::Text { length, range }, skipped));
        }
        let time_kind = match kind {
            "DATE" => Some(TimeKind::Date),
            "DATETIME" | "TIMESTAMP" | "TIMESTAMP WITHOUT TIME ZONE" => Some(TimeKind::Timestamp),
            "TIME" | "TIME WITHOUT TIME ZONE" => Some(TimeKind::Time),
            _ => None,
        };
        if let Some(kind) = time_kind {
            let unit = if matches!(kind, TimeKind::Date) {
                ensure!(args.is_none(), "DATE 不支持类型参数");
                1
            } else {
                let scale = parameter("scale", col.scale, args, 6)?;
                ensure!((0..=6).contains(&scale), "时间精度应在 0 到 6 之间");
                10_i128.pow(6 - scale as u32)
            };
            let (min, max, origin) = match kind {
                TimeKind::Date => (-719162, 2932896, 10957),
                TimeKind::Time => (0, 86_400_000_000 - 1, 0),
                TimeKind::Timestamp => (
                    -62_135_596_800_000_000,
                    253_402_300_799_999_999,
                    946_684_800_000_000,
                ),
            };
            let parsed_low = low
                .and_then(|s| temporal_tick(kind, s))
                .map(|x| x.div_euclid(unit) + i128::from(x.rem_euclid(unit) != 0));
            let parsed_high = high
                .and_then(|s| temporal_tick(kind, s))
                .map(|x| x.div_euclid(unit));
            let skipped =
                low.is_some() != parsed_low.is_some() || high.is_some() != parsed_high.is_some();
            let start = parsed_low
                .unwrap_or_else(|| parsed_high.map(|h| h - n + 1).unwrap_or(origin / unit))
                .max(min / unit);
            let (l, h) = bounds(
                parsed_low,
                parsed_high,
                (start, start + n - 1),
                (min / unit, max / unit),
            )?;
            return Ok((
                Self::Temporal {
                    low: l,
                    high: h,
                    kind,
                    unit,
                },
                skipped,
            ));
        }
        ensure!(
            args.is_none() || matches!(kind, "DECIMAL" | "DEC" | "NUMBER" | "NUMERIC"),
            "{kind} 暂不支持类型参数"
        );
        if matches!(
            kind,
            "DOUBLE" | "DOUBLE PRECISION" | "FLOAT" | "REAL" | "BINARY_DOUBLE" | "BINARY_FLOAT"
        ) {
            let single = matches!(kind, "REAL" | "BINARY_FLOAT");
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
            return Ok((Self::Float { low, high, single }, skipped));
        }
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
                let precision = parameter("precision", col.precision, precision, 38)?;
                let scale = parameter("scale", col.scale, scale, 0)?;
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
        // Workload literals and buckets may extend beyond the synthetic fallback interval.
        let allowed = l.unwrap_or(min).max(min)..=h.unwrap_or(max).min(max);
        Ok((
            Self::Number {
                low,
                high,
                scale,
                storage: min..=max,
                allowed,
            },
            skipped,
        ))
    }

    pub(super) fn capacity(&self) -> usize {
        let size = match self {
            Self::Number { low, high, .. } | Self::Temporal { low, high, .. } => {
                (signed_key(*high) - signed_key(*low)).saturating_add(1)
            }
            Self::Float { low, high, single } => {
                (float_key(*high, *single) - float_key(*low, *single)) as u128 + 1
            }
            Self::Text {
                range: Some(TextRange::Constant(_)),
                ..
            } => 1,
            Self::Text {
                range: Some(TextRange::Pair(_, _)),
                ..
            } => 2,
            Self::Text {
                range: Some(TextRange::Ranked { low, high, .. }),
                ..
            } => (high - low).saturating_add(1),
            Self::Text { length, .. } => 36_u128.saturating_pow((*length).min(32) as u32),
        };
        size.min(usize::MAX as u128) as usize
    }

    pub(super) fn value(&self, rank: usize, count: usize) -> String {
        match self {
            Self::Number {
                low, high, scale, ..
            } => format_decimal(point(*low, *high, rank, count), *scale),
            Self::Float { low, high, single } => {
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
            Self::Temporal {
                low,
                high,
                kind,
                unit,
            } => {
                let tick = (point(*low, *high, rank, count) * unit) as i64;
                match kind {
                    TimeKind::Date => (NaiveDate::from_ymd_opt(1970, 1, 1).unwrap()
                        + chrono::TimeDelta::days(tick))
                    .to_string(),
                    TimeKind::Time => NaiveTime::from_num_seconds_from_midnight_opt(
                        (tick / 1_000_000) as u32,
                        ((tick % 1_000_000) * 1000) as u32,
                    )
                    .unwrap()
                    .format("%H:%M:%S%.f")
                    .to_string(),
                    TimeKind::Timestamp => chrono::DateTime::from_timestamp_micros(tick)
                        .unwrap()
                        .format("%Y-%m-%d %H:%M:%S%.f")
                        .to_string(),
                }
            }
            Self::Text {
                range: Some(TextRange::Constant(s)),
                ..
            } => s.clone(),
            Self::Text {
                range: Some(TextRange::Pair(low, high)),
                ..
            } => {
                if rank == 0 {
                    low.clone()
                } else {
                    high.clone()
                }
            }
            Self::Text {
                range:
                    Some(TextRange::Ranked {
                        low,
                        high,
                        alphabet,
                        width,
                    }),
                ..
            } => encode(interpolate(*low, *high, rank, count), alphabet, *width),
            Self::Text { .. } => {
                let width = (count.saturating_sub(1).max(1)).ilog(36) as usize + 1;
                encode(rank as u128, BASE36, width)
            }
        }
    }

    // A referenced value may have come from another FK, outside this column's
    // sampled bounds. Only storage constraints can prove all values will fit.
    pub(super) fn covers_storage_of(&self, parent: &Self) -> bool {
        match (self, parent) {
            (Self::Text { length, .. }, Self::Text { length: other, .. }) => length >= other,
            (
                Self::Number { scale, storage, .. },
                Self::Number {
                    scale: s,
                    storage: range,
                    ..
                },
            ) => scale == s && storage.contains(range.start()) && storage.contains(range.end()),
            (
                Self::Temporal { kind, unit, .. },
                Self::Temporal {
                    kind: k, unit: u, ..
                },
            ) => kind == k && unit <= u,
            (Self::Float { single, .. }, Self::Float { single: other, .. }) => !single || *other,
            _ => false,
        }
    }

    pub(super) fn check_reference(&self, parent: &Self, value: &str) -> Result<()> {
        match self {
            Self::Text { length, .. } => ensure!(
                value.len() <= *length,
                "最多容纳 {length} 字节，父键值需要 {} 字节",
                value.len()
            ),
            Self::Number { scale, storage, .. } => ensure!(
                decimal(value, *scale).is_some_and(|x| storage.contains(&x)),
                "父键值超出数值范围或小数位数不匹配"
            ),
            Self::Temporal { kind, unit, .. } => ensure!(
                temporal_tick(*kind, value).is_some_and(|x| x % unit == 0),
                "父键值与日期时间类型或精度不匹配"
            ),
            Self::Float { single, .. } => {
                let fits = value
                    .parse::<f64>()
                    .is_ok_and(|x| x.is_finite() && (!single || f64::from(x as f32) == x));
                ensure!(fits, "父键值超出浮点范围或精度");
                if let Self::Number { scale, .. } = parent {
                    let bits = if *single {
                        f32::MANTISSA_DIGITS
                    } else {
                        f64::MANTISSA_DIGITS
                    };
                    ensure!(
                        decimal(value, *scale).is_some_and(|n| fits_binary(n, *scale, bits)),
                        "父键值无法用浮点类型精确表示"
                    );
                }
            }
        }
        Ok(())
    }

    // Predicates may fall outside the short synthetic fallback interval. Only the real
    // bounds and storage type constrain a workload literal.
    pub(super) fn accepts(&self, col: &Column, s: &str) -> bool {
        match self {
            Self::Number { scale, allowed, .. } => {
                decimal(s, *scale).is_some_and(|x| allowed.contains(&x))
            }
            Self::Float { single, .. } => s.parse::<f64>().is_ok_and(|x| {
                x.is_finite()
                    && (!single || (x as f32).is_finite())
                    && col
                        .low
                        .as_deref()
                        .and_then(|s| s.parse::<f64>().ok())
                        .is_none_or(|v| x >= v)
                    && col
                        .high
                        .as_deref()
                        .and_then(|s| s.parse::<f64>().ok())
                        .is_none_or(|v| x <= v)
            }),
            Self::Temporal { kind, unit, .. } => temporal_tick(*kind, s).is_some_and(|x| {
                x % unit == 0
                    && col
                        .low
                        .as_deref()
                        .and_then(|s| temporal_tick(*kind, s))
                        .is_none_or(|v| x >= v)
                    && col
                        .high
                        .as_deref()
                        .and_then(|s| temporal_tick(*kind, s))
                        .is_none_or(|v| x <= v)
            }),
            Self::Text {
                range: Some(TextRange::Pair(low, high)),
                ..
            } => s == low || s == high,
            Self::Text {
                range: Some(TextRange::Constant(only)),
                ..
            } => s == only,
            Self::Text { length, .. } => {
                !s.is_empty()
                    && s.len() <= *length
                    && col.low.as_deref().is_none_or(|v| s >= v)
                    && col.high.as_deref().is_none_or(|v| s <= v)
            }
        }
    }

    pub(super) fn normalize(&self, s: &str) -> String {
        match self {
            Self::Number { scale, .. } => format_decimal(decimal(s, *scale).unwrap(), *scale),
            Self::Float { single, .. } => {
                from_float_key(float_key(s.parse().unwrap(), *single), *single)
            }
            Self::Temporal { kind, unit, .. } => {
                let t = temporal_tick(*kind, s).unwrap() / unit;
                Self::Temporal {
                    low: t,
                    high: t,
                    kind: *kind,
                    unit: *unit,
                }
                .value(0, 1)
            }
            Self::Text { .. } => s.into(),
        }
    }

    // Preserve uniqueness for both case-sensitive and case-insensitive ASCII keys
    // and for a CHAR column that pads trailing spaces on assignment.
    pub(super) fn comparison_key(&self, s: &str) -> String {
        if matches!(self, Self::Text { .. }) {
            s.trim_end_matches(' ').to_uppercase()
        } else {
            s.into()
        }
    }
}
