//! Type-specific conversion and interpolation. A workload literal may lie
//! outside the synthetic interval, but must satisfy recorded bounds and type limits.
mod float;
mod number;
mod temporal;
mod text;

#[cfg(test)]
mod tests;

use anyhow::{Context, Result, ensure};

use crate::model::Column;
use float::Float;
use number::Number;
use temporal::{Temporal, TimeKind};
use text::Text;

pub(super) enum Domain {
    Number(Number),
    Float(Float),
    Temporal(Temporal),
    Text(Text),
}

fn signed_key(x: i128) -> u128 {
    (x as u128) ^ (1 << 127)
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

        let n = n.max(1) as i128;
        match kind {
            "CHAR" | "CHARACTER" | "VARCHAR" | "VARCHAR2" | "NVARCHAR" | "NVARCHAR2" | "NCHAR"
            | "CHARACTER VARYING" | "TEXT" | "CLOB" | "LONGVARCHAR" | "LONG" | "NCLOB" => {
                // The fallback for short strings is not a storage limit for large objects.
                let default_length = match kind {
                    "TEXT" | "CLOB" | "LONGVARCHAR" | "LONG" | "NCLOB" => u64::MAX,
                    _ => 256,
                };
                let length = parameter("length", col.length, args, default_length)?
                    .min(usize::MAX as u64) as usize;
                Text::build(col, length)
            }
            "DATE" => {
                ensure!(args.is_none(), "DATE 不支持类型参数");
                Temporal::build(col, TimeKind::Date, n, None)
            }
            "DATETIME" | "TIMESTAMP" | "TIMESTAMP WITHOUT TIME ZONE" => {
                Temporal::build(col, TimeKind::Timestamp, n, args)
            }
            "TIME" | "TIME WITHOUT TIME ZONE" => Temporal::build(col, TimeKind::Time, n, args),
            "DOUBLE" | "DOUBLE PRECISION" | "FLOAT" | "BINARY_DOUBLE" | "REAL" | "BINARY_FLOAT" => {
                ensure!(args.is_none(), "{kind} 暂不支持类型参数");
                Float::build(col, matches!(kind, "REAL" | "BINARY_FLOAT"), n)
            }
            _ => Number::build(col, kind, n, args),
        }
    }

    pub(super) fn covers_storage_of(&self, parent: &Self) -> bool {
        match (self, parent) {
            (Self::Text(a), Self::Text(b)) => a.length >= b.length,
            (Self::Number(a), Self::Number(b)) => {
                a.scale == b.scale
                    && a.storage.contains(b.storage.start())
                    && a.storage.contains(b.storage.end())
            }
            (Self::Temporal(a), Self::Temporal(b)) => a.kind == b.kind && a.unit <= b.unit,
            (Self::Float(a), Self::Float(b)) => !a.single || b.single,
            _ => false,
        }
    }

    pub(super) fn check_reference(&self, parent: &Self, value: &str) -> Result<()> {
        match self {
            Self::Text(d) => ensure!(
                value.len() <= d.length,
                "最多容纳 {} 字节，父键值需要 {} 字节",
                d.length,
                value.len()
            ),
            Self::Number(d) => ensure!(
                number::decimal(value, d.scale).is_some_and(|x| d.storage.contains(&x)),
                "父键值超出数值范围或小数位数不匹配"
            ),
            Self::Temporal(d) => ensure!(
                temporal::temporal_tick(d.kind, value).is_some_and(|x| x % d.unit == 0),
                "父键值与日期时间类型或精度不匹配"
            ),
            Self::Float(d) => {
                let fits = value
                    .parse::<f64>()
                    .is_ok_and(|x| x.is_finite() && (!d.single || f64::from(x as f32) == x));
                ensure!(fits, "父键值超出浮点范围或精度");
                if let Self::Number(n) = parent {
                    let bits = if d.single {
                        f32::MANTISSA_DIGITS
                    } else {
                        f64::MANTISSA_DIGITS
                    };
                    ensure!(
                        number::decimal(value, n.scale)
                            .is_some_and(|x| number::fits_binary(x, n.scale, bits)),
                        "父键值无法用浮点类型精确表示"
                    );
                }
            }
        }
        Ok(())
    }
    pub(super) fn capacity(&self) -> usize {
        let size = match self {
            Self::Number(d) => d.capacity(),
            Self::Float(d) => d.capacity(),
            Self::Temporal(d) => d.capacity(),
            Self::Text(d) => d.capacity(),
        };
        size.min(usize::MAX as u128) as usize
    }

    pub(super) fn value(&self, rank: usize, count: usize) -> String {
        match self {
            Self::Number(d) => d.value(rank, count),
            Self::Float(d) => d.value(rank, count),
            Self::Temporal(d) => d.value(rank, count),
            Self::Text(d) => d.value(rank, count),
        }
    }

    pub(super) fn literal(&self, col: &Column, s: &str) -> Option<String> {
        match self {
            Self::Number(d) => d.literal(s),
            Self::Float(d) => d.literal(col, s),
            Self::Temporal(d) => d.literal(col, s),
            Self::Text(d) => d.literal(col, s),
        }
    }

    pub(super) fn bucket(&self, col: &Column, value: &str) -> Option<String> {
        // Text histogram labels came from the server and may use different
        // collation or length semantics from the local workload comparison.
        if let Self::Text(d) = self {
            (value.len() <= d.length).then(|| value.to_owned())
        } else {
            self.literal(col, value)
        }
    }

    // Cover case-insensitive ASCII keys and CHAR padding.
    pub(super) fn comparison_key(&self, value: &str) -> String {
        if matches!(self, Self::Text(_)) {
            value.trim_end_matches(' ').to_uppercase()
        } else {
            value.to_owned()
        }
    }
}
