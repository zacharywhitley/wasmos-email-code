//! Schedule → next-fire calculation.
//!
//! S1c ships `Once` and `Interval` (fixed-rate + fixed-delay).
//! `Cron` typed but returns [`SchedulerError::InvalidSchedule`] with
//! reason "cron parsing pending S2" — S2 wires the real parser
//! (`cron 0.15` + `chrono-tz` per ADR-0015 §Cron), the DST policy
//! matrix (spec §8.6), and IANA timezone support.
//!
//! # Semantics
//!
//! [`next_fire`] returns the strictly-greater-than-`from` instant at
//! which the schedule fires next, or `None` when the schedule is
//! exhausted (a `Once` whose `at` is at or before `from`).
//!
//! - **Once:** `Some(at)` if `at > from`, else `None`.
//! - **Interval fixed-rate:** `anchor + N × interval` for the
//!   smallest `N ≥ 0` such that the result is strictly greater than
//!   `from`. `anchor` defaults to `fallback_anchor` (typically the
//!   job creation timestamp) when the schedule's anchor is `None`.
//! - **Interval fixed-delay:** if `from < anchor`, return `anchor`
//!   (first fire hasn't happened yet). Otherwise return
//!   `from + interval` — the spec's "prior completion + interval"
//!   semantics with `from` interpreted as the last completion.
//! - **Cron:** `Err(InvalidSchedule("cron parsing pending S2"))`.
//!
//! # Overflow
//!
//! Datetime arithmetic saturates at `i64::MAX` seconds. Anything that
//! would overflow returns `None` (schedule exhausted) rather than
//! panicking.

use crate::types::{
    Datetime, Duration, IntervalMode, IntervalSchedule, OnceSchedule, Schedule, SchedulerError,
};

/// Compute the next fire instant strictly greater than `from`.
///
/// `fallback_anchor` supplies the anchor for interval schedules
/// whose own `anchor` is `None`. Typically this is the job's creation
/// timestamp.
pub fn next_fire(
    schedule: &Schedule,
    from: Datetime,
    fallback_anchor: Datetime,
) -> Result<Option<Datetime>, SchedulerError> {
    match schedule {
        Schedule::Once(s) => Ok(next_once(s, from)),
        Schedule::Interval(s) => Ok(next_interval(s, from, fallback_anchor)),
        Schedule::Cron(_) => Err(SchedulerError::InvalidSchedule(
            "cron parsing pending S2".into(),
        )),
    }
}

fn next_once(s: &OnceSchedule, from: Datetime) -> Option<Datetime> {
    if s.at > from {
        Some(s.at)
    } else {
        None
    }
}

fn next_interval(
    s: &IntervalSchedule,
    from: Datetime,
    fallback_anchor: Datetime,
) -> Option<Datetime> {
    let anchor = s.anchor.unwrap_or(fallback_anchor);
    // Guard against a zero-duration interval — would loop forever.
    if s.every.seconds == 0 && s.every.nanoseconds == 0 {
        return None;
    }
    match s.mode {
        IntervalMode::FixedRate => next_fixed_rate(anchor, s.every, from),
        IntervalMode::FixedDelay => next_fixed_delay(anchor, s.every, from),
    }
}

fn next_fixed_rate(anchor: Datetime, interval: Duration, from: Datetime) -> Option<Datetime> {
    if anchor > from {
        return Some(anchor);
    }
    // Smallest N ≥ 1 such that anchor + N*interval > from.
    let elapsed_ns = datetime_diff_ns(anchor, from)?;
    let interval_ns = duration_total_ns(interval)?;
    if interval_ns == 0 {
        return None;
    }
    // N = floor(elapsed / interval) + 1.
    let n = elapsed_ns / interval_ns + 1;
    let advance_ns = n.checked_mul(interval_ns)?;
    add_ns(anchor, advance_ns)
}

fn next_fixed_delay(anchor: Datetime, interval: Duration, from: Datetime) -> Option<Datetime> {
    if from < anchor {
        return Some(anchor);
    }
    let interval_ns = duration_total_ns(interval)?;
    add_ns(from, interval_ns)
}

/// Total nanoseconds difference `later - earlier`. Returns `None` on
/// overflow.
fn datetime_diff_ns(earlier: Datetime, later: Datetime) -> Option<u128> {
    let earlier_ns = datetime_to_ns_since_epoch(earlier)?;
    let later_ns = datetime_to_ns_since_epoch(later)?;
    if later_ns < earlier_ns {
        return Some(0);
    }
    // Safe: guarded non-negative above.
    u128::try_from(later_ns - earlier_ns).ok()
}

fn datetime_to_ns_since_epoch(dt: Datetime) -> Option<i128> {
    // i64 seconds × 1e9 fits comfortably in i128.
    let seconds_ns = i128::from(dt.seconds).checked_mul(1_000_000_000)?;
    Some(seconds_ns + i128::from(dt.nanoseconds))
}

fn duration_total_ns(d: Duration) -> Option<u128> {
    let secs_ns = u128::from(d.seconds).checked_mul(1_000_000_000)?;
    secs_ns.checked_add(u128::from(d.nanoseconds))
}

/// Difference between two datetime nanoseconds, but the caller
/// passes signed and unsigned separately — helper used by
/// `next_fixed_rate` after computing `elapsed_ns` as `u128`.
fn add_ns(anchor: Datetime, ns: u128) -> Option<Datetime> {
    let anchor_ns = datetime_to_ns_since_epoch(anchor)?;
    let target = anchor_ns.checked_add(i128::try_from(ns).ok()?)?;
    ns_since_epoch_to_datetime(target)
}

fn ns_since_epoch_to_datetime(ns: i128) -> Option<Datetime> {
    // Split into (seconds, nanoseconds) with 0 ≤ nanoseconds < 1e9.
    let secs = ns.div_euclid(1_000_000_000);
    let nanos = ns.rem_euclid(1_000_000_000);
    let seconds = i64::try_from(secs).ok()?;
    let nanoseconds = u32::try_from(nanos).ok()?;
    Some(Datetime {
        seconds,
        nanoseconds,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{CronDialect, CronSchedule};

    fn dt(secs: i64) -> Datetime {
        Datetime::from_unix_secs(secs)
    }

    fn dt_with_ns(secs: i64, nanos: u32) -> Datetime {
        Datetime {
            seconds: secs,
            nanoseconds: nanos,
        }
    }

    #[test]
    fn once_fires_if_at_is_strictly_after_from() {
        let s = Schedule::Once(OnceSchedule { at: dt(100) });
        assert_eq!(next_fire(&s, dt(50), dt(0)).unwrap(), Some(dt(100)));
        // Exactly-equal counts as "already fired".
        assert_eq!(next_fire(&s, dt(100), dt(0)).unwrap(), None);
        assert_eq!(next_fire(&s, dt(200), dt(0)).unwrap(), None);
    }

    #[test]
    fn interval_fixed_rate_uses_anchor() {
        let s = Schedule::Interval(IntervalSchedule {
            every: Duration::from_secs(60),
            mode: IntervalMode::FixedRate,
            anchor: Some(dt(1_000)),
        });
        // Before anchor → first fire at anchor.
        assert_eq!(next_fire(&s, dt(500), dt(0)).unwrap(), Some(dt(1_000)));
        // Exactly at anchor → next fire at anchor + interval.
        assert_eq!(
            next_fire(&s, dt(1_000), dt(0)).unwrap(),
            Some(dt(1_060))
        );
        // Between fires → next fire at next boundary.
        assert_eq!(
            next_fire(&s, dt(1_030), dt(0)).unwrap(),
            Some(dt(1_060))
        );
        // Exactly on a boundary → the following boundary.
        assert_eq!(
            next_fire(&s, dt(1_120), dt(0)).unwrap(),
            Some(dt(1_180))
        );
    }

    #[test]
    fn interval_fixed_rate_uses_fallback_when_anchor_none() {
        let s = Schedule::Interval(IntervalSchedule {
            every: Duration::from_secs(60),
            mode: IntervalMode::FixedRate,
            anchor: None,
        });
        // fallback_anchor = 500. Fires at 500, 560, 620, ...
        assert_eq!(next_fire(&s, dt(400), dt(500)).unwrap(), Some(dt(500)));
        assert_eq!(next_fire(&s, dt(500), dt(500)).unwrap(), Some(dt(560)));
        assert_eq!(next_fire(&s, dt(559), dt(500)).unwrap(), Some(dt(560)));
    }

    #[test]
    fn interval_fixed_delay_returns_anchor_before_first_fire() {
        let s = Schedule::Interval(IntervalSchedule {
            every: Duration::from_secs(60),
            mode: IntervalMode::FixedDelay,
            anchor: Some(dt(1_000)),
        });
        assert_eq!(next_fire(&s, dt(500), dt(0)).unwrap(), Some(dt(1_000)));
    }

    #[test]
    fn interval_fixed_delay_adds_interval_to_from_after_first_fire() {
        let s = Schedule::Interval(IntervalSchedule {
            every: Duration::from_secs(60),
            mode: IntervalMode::FixedDelay,
            anchor: Some(dt(1_000)),
        });
        // from == anchor → next fire at from + interval.
        assert_eq!(next_fire(&s, dt(1_000), dt(0)).unwrap(), Some(dt(1_060)));
        // from arbitrary later (interpreted as last completion).
        assert_eq!(next_fire(&s, dt(1_500), dt(0)).unwrap(), Some(dt(1_560)));
    }

    #[test]
    fn interval_with_zero_duration_returns_none() {
        let s = Schedule::Interval(IntervalSchedule {
            every: Duration::default(),
            mode: IntervalMode::FixedRate,
            anchor: Some(dt(1_000)),
        });
        assert_eq!(next_fire(&s, dt(500), dt(0)).unwrap(), None);
    }

    #[test]
    fn cron_returns_pending_error() {
        let s = Schedule::Cron(CronSchedule {
            expression: "0 * * * *".into(),
            dialect: CronDialect::StandardFiveField,
            timezone: "UTC".into(),
        });
        let err = next_fire(&s, dt(0), dt(0)).unwrap_err();
        assert!(matches!(err, SchedulerError::InvalidSchedule(_)));
    }

    #[test]
    fn fixed_rate_handles_nanosecond_precision() {
        let s = Schedule::Interval(IntervalSchedule {
            every: Duration {
                seconds: 0,
                nanoseconds: 500_000_000,
            },
            mode: IntervalMode::FixedRate,
            anchor: Some(dt_with_ns(1_000, 0)),
        });
        // Fires at 1_000.0, 1_000.5, 1_001.0.
        assert_eq!(
            next_fire(&s, dt_with_ns(1_000, 0), dt(0)).unwrap(),
            Some(dt_with_ns(1_000, 500_000_000)),
        );
        assert_eq!(
            next_fire(&s, dt_with_ns(1_000, 500_000_000), dt(0)).unwrap(),
            Some(dt_with_ns(1_001, 0)),
        );
    }
}
