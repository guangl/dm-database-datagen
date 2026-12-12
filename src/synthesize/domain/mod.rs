//! Type-specific conversion and interpolation. A workload literal may lie
//! outside the synthetic interval, but must satisfy recorded bounds and type limits.
mod float;
mod number;
mod temporal;
mod text;

#[cfg(test)]
mod tests;

use anyhow::{Result, ensure};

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

impl Domain {
    pub(super) fn new(col: &Column, n: usize) -> Result<(Self, bool)> {
        let kind = col.data_type.trim().to_ascii_uppercase();
        let kind = kind.split('(').next().unwrap_or(&kind).trim();
        let n = n.max(1) as i128;
        match kind {
            "CHAR" | "CHARACTER" | "VARCHAR" | "VARCHAR2" | "NVARCHAR" | "NVARCHAR2" | "NCHAR"
            | "CHARACTER VARYING" | "TEXT" | "CLOB" | "LONGVARCHAR" | "LONG" | "NCLOB" => {
                Text::build(col)
            }
            "DATE" => Temporal::build(col, TimeKind::Date, n),
            "DATETIME" | "TIMESTAMP" | "TIMESTAMP WITHOUT TIME ZONE" => {
                Temporal::build(col, TimeKind::Timestamp, n)
            }
            "TIME" | "TIME WITHOUT TIME ZONE" => Temporal::build(col, TimeKind::Time, n),
            "DOUBLE" | "DOUBLE PRECISION" | "FLOAT" | "BINARY_DOUBLE" => {
                Float::build(col, false, n)
            }
            "REAL" | "BINARY_FLOAT" => Float::build(col, true, n),
            _ => Number::build(col, kind, n),
        }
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
        if matches!(self, Self::Text(_)) {
            Some(value.to_owned())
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
