use anyhow::Result;
use chrono::{Datelike, NaiveDate, NaiveDateTime, NaiveTime, Timelike};

use super::{Domain, bounds, point, signed_key};
use crate::model::Column;

const MICROS_PER_DAY: i128 = 86_400_000_000;

pub struct Temporal {
    low: i128,
    high: i128,
    pub(super) kind: TimeKind,
    pub(super) unit: i128,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum TimeKind {
    Date,
    Time,
    Timestamp,
}

pub(super) fn temporal_tick(kind: TimeKind, text: &str) -> Option<i128> {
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
            if !(1..=9999).contains(&dt.year())
                || dt.nanosecond() >= 1_000_000_000
                || !dt.nanosecond().is_multiple_of(1000)
            {
                return None;
            }
            Some(dt.and_utc().timestamp_micros().into())
        }
        TimeKind::Time => {
            let t = NaiveTime::parse_from_str(text, "%H:%M:%S%.f").ok()?;
            // Chrono represents leap seconds with an extra billion nanoseconds.
            // Such a TIME can otherwise land at or beyond 24:00:00 when re-encoded.
            if t.nanosecond() >= 1_000_000_000 || !t.nanosecond().is_multiple_of(1000) {
                return None;
            }
            Some(
                i128::from(t.num_seconds_from_midnight()) * 1_000_000
                    + i128::from(t.nanosecond() / 1000),
            )
        }
    }
}

impl Temporal {
    pub(super) fn build(
        col: &Column,
        kind: TimeKind,
        n: i128,
        args: Option<&str>,
    ) -> Result<(Domain, bool)> {
        let low = col.low.as_deref();
        let high = col.high.as_deref();
        let unit = if matches!(kind, TimeKind::Date) {
            1
        } else {
            let scale = super::parameter("scale", col.scale, args, 6)?;
            anyhow::ensure!((0..=6).contains(&scale), "时间精度应在 0 到 6 之间");
            10_i128.pow(6 - scale as u32)
        };
        let (min, max, origin) = match kind {
            TimeKind::Date => (-719162, 2932896, 10957),
            TimeKind::Time => (0, MICROS_PER_DAY - 1, 0),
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

        Ok((
            Domain::Temporal(Self {
                low: l,
                high: h,
                kind,
                unit,
            }),
            skipped,
        ))
    }

    pub(super) fn capacity(&self) -> u128 {
        (signed_key(self.high) - signed_key(self.low)).saturating_add(1)
    }

    pub(super) fn value(&self, rank: usize, count: usize) -> String {
        let tick = point(self.low, self.high, rank, count) * self.unit;
        self.format(tick as i64)
    }

    pub(super) fn literal(&self, col: &Column, text: &str) -> Option<String> {
        let x = temporal_tick(self.kind, text)?;
        let valid = x % self.unit == 0
            && col
                .low
                .as_deref()
                .and_then(|s| temporal_tick(self.kind, s))
                .is_none_or(|v| x >= v)
            && col
                .high
                .as_deref()
                .and_then(|s| temporal_tick(self.kind, s))
                .is_none_or(|v| x <= v);
        valid.then(|| self.format(x as i64))
    }

    fn format(&self, tick: i64) -> String {
        match self.kind {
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
}
