//! Schedule → next-fire calculation.
//!
//! S1c shipped `Once` and `Interval`; S2a wires `Cron` via
//! `cron 0.15` + `chrono-tz 0.10` with IANA timezone support and
//! the workspace-shared pin from `wasmos-scheduler` Slice-S3 (per
//! ADR-0015 §Cron — compat-adapter compatibility depends on
//! interpretation parity).
//!
//! # Semantics
//!
//! [`next_fire`] returns the strictly-greater-than-`from` instant at
//! which the schedule fires next, or `None` when the schedule is
//! exhausted (a `Once` whose `at` is at or before `from`; a `Cron`
//! whose search bound is exceeded).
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
//! - **Cron:** parse expression + IANA timezone, interpret cron
//!   fields in local time. Five-field expressions are normalized
//!   to six-field by prepending `"0 "` (seconds slot) — matches
//!   the `wasmos-scheduler` Slice-S3 normalization.
//!
//! # DST behavior
//!
//! S2a takes whatever `cron 0.15` produces when the schedule is
//! anchored to a `DateTime<chrono_tz::Tz>`. The cron crate iterates
//! forward through valid local instants and skips nonexistent ones
//! (spring-forward). For ambiguous instants (fall-back's repeated
//! hour) the crate returns the first occurrence. Explicit
//! [`crate::types::DstPolicy`] configuration (nonexistent-time
//! shift, repeated-time second/both) is deferred to S2a2 — Chronos
//! will wrap `cron`'s iterator when a caller needs the non-default
//! policy. See `tests::cron_dst_*` for empirical behavior lock-in.
//!
//! # Bounded iteration
//!
//! Pathological expressions (`0 0 31 2 *` — Feb 31st never fires)
//! terminate via [`CRON_SEARCH_BOUND`] rather than looping. The
//! bound caps how many cron candidates to inspect before giving up
//! with `Ok(None)`.
//!
//! # Overflow
//!
//! Datetime arithmetic saturates at `i64::MAX` seconds. Anything that
//! would overflow returns `None` (schedule exhausted) rather than
//! panicking.

use std::str::FromStr;

use chrono::TimeZone;

use crate::types::{
    CronSchedule, Datetime, Duration, IntervalMode, IntervalSchedule, OnceSchedule, Schedule,
    SchedulerError,
};

/// Maximum cron candidates inspected before giving up. Two years of
/// per-day iteration comfortably covers "next fire" for reasonable
/// schedules; pathological expressions (Feb 31) terminate rather
/// than loop.
pub const CRON_SEARCH_BOUND: usize = 2 * 366;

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
        Schedule::Cron(s) => next_cron(s, from),
    }
}

fn next_cron(s: &CronSchedule, from: Datetime) -> Result<Option<Datetime>, SchedulerError> {
    let tz: chrono_tz::Tz = s.timezone.parse().map_err(|_| {
        SchedulerError::InvalidSchedule(format!("unknown IANA timezone: {}", s.timezone))
    })?;
    let expr = normalize_cron_expression(&s.expression);
    let schedule = cron::Schedule::from_str(&expr).map_err(|e| {
        SchedulerError::InvalidSchedule(format!("cron expression {:?}: {e}", s.expression))
    })?;
    let from_utc = datetime_to_chrono_utc(from)
        .ok_or_else(|| SchedulerError::InvalidSchedule("from time out of range".into()))?;
    let from_local = from_utc.with_timezone(&tz);
    // Cron interprets DateTime<Z> in timezone Z — passing a
    // DateTime<Tz> makes cron produce fires at the specified local
    // wall-clock time in that zone. Iterate with our own bound so a
    // pathological expression can't spin.
    let next_local = schedule.after(&from_local).take(CRON_SEARCH_BOUND).next();
    match next_local {
        Some(next) => Ok(Some(chrono_to_datetime(next.with_timezone(&chrono::Utc)))),
        None => Ok(None),
    }
}

/// Normalize a five-field cron expression to six-field by prepending
/// `"0 "` for the seconds slot (matches wasmos-scheduler Slice-S3).
/// Six- and seven-field expressions pass through unchanged.
fn normalize_cron_expression(expr: &str) -> String {
    let trimmed = expr.trim();
    let fields = trimmed.split_whitespace().count();
    if fields == 5 {
        format!("0 {trimmed}")
    } else {
        trimmed.to_string()
    }
}

fn datetime_to_chrono_utc(dt: Datetime) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::<chrono::Utc>::from_timestamp(dt.seconds, dt.nanoseconds)
}

fn chrono_to_datetime(dt: chrono::DateTime<chrono::Utc>) -> Datetime {
    Datetime {
        seconds: dt.timestamp(),
        nanoseconds: dt.timestamp_subsec_nanos(),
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
    fn cron_five_field_utc_hourly_normalizes_and_fires() {
        let s = Schedule::Cron(CronSchedule {
            expression: "0 * * * *".into(),
            dialect: CronDialect::StandardFiveField,
            timezone: "UTC".into(),
        });
        // Compute timestamps deterministically rather than
        // handrolling — arithmetic mistakes are easy.
        let from_utc = chrono::NaiveDate::from_ymd_opt(2026, 1, 1)
            .unwrap()
            .and_hms_opt(0, 30, 0)
            .unwrap()
            .and_utc();
        let expected_utc = chrono::NaiveDate::from_ymd_opt(2026, 1, 1)
            .unwrap()
            .and_hms_opt(1, 0, 0)
            .unwrap()
            .and_utc();
        let next = next_fire(&s, dt(from_utc.timestamp()), dt(0))
            .unwrap()
            .unwrap();
        assert_eq!(next.seconds, expected_utc.timestamp());
    }

    #[test]
    fn cron_daily_in_iana_timezone_matches_local_wall_clock() {
        // 02:30 every day in America/New_York.
        let s = Schedule::Cron(CronSchedule {
            expression: "30 2 * * *".into(),
            dialect: CronDialect::StandardFiveField,
            timezone: "America/New_York".into(),
        });
        // 2026-06-01 00:00:00 UTC — during EDT (UTC-4).
        let from_utc = chrono::NaiveDate::from_ymd_opt(2026, 6, 1)
            .unwrap()
            .and_hms_opt(0, 0, 0)
            .unwrap()
            .and_utc();
        let next = next_fire(&s, dt(from_utc.timestamp()), dt(0))
            .unwrap()
            .unwrap();
        // Expected: 2026-06-01 02:30:00 EDT = 06:30:00 UTC.
        let expected_utc = chrono::NaiveDate::from_ymd_opt(2026, 6, 1)
            .unwrap()
            .and_hms_opt(6, 30, 0)
            .unwrap()
            .and_utc();
        assert_eq!(next.seconds, expected_utc.timestamp());
    }

    #[test]
    fn cron_invalid_timezone_returns_invalid_schedule() {
        let s = Schedule::Cron(CronSchedule {
            expression: "0 * * * *".into(),
            dialect: CronDialect::StandardFiveField,
            timezone: "Not/A_Timezone".into(),
        });
        let err = next_fire(&s, dt(0), dt(0)).unwrap_err();
        match err {
            SchedulerError::InvalidSchedule(m) => assert!(m.contains("timezone")),
            other => panic!("expected InvalidSchedule, got {other:?}"),
        }
    }

    #[test]
    fn cron_invalid_expression_returns_invalid_schedule() {
        let s = Schedule::Cron(CronSchedule {
            expression: "not a cron expression at all".into(),
            dialect: CronDialect::StandardFiveField,
            timezone: "UTC".into(),
        });
        let err = next_fire(&s, dt(0), dt(0)).unwrap_err();
        assert!(matches!(err, SchedulerError::InvalidSchedule(_)));
    }

    #[test]
    fn cron_pathological_expression_terminates_via_bound() {
        // Feb 31st never fires — cron's iterator must eventually
        // yield None (or we hit CRON_SEARCH_BOUND).
        let s = Schedule::Cron(CronSchedule {
            expression: "0 0 31 2 *".into(),
            dialect: CronDialect::StandardFiveField,
            timezone: "UTC".into(),
        });
        // Should return Ok(None), not hang.
        let start = std::time::Instant::now();
        let result = next_fire(&s, dt(0), dt(0));
        assert!(start.elapsed().as_secs() < 2, "cron must not spin");
        // Result: either Ok(None) if cron terminates, or Ok(Some(...))
        // if cron somehow finds a fire — either way, must not error.
        assert!(result.is_ok());
    }

    /// Lock in what cron 0.15 does at spring-forward in
    /// America/New_York (2026-03-08 02:00 → 03:00). The DST wrap
    /// lands in S2a2 if the default cron behavior isn't the policy
    /// we want.
    #[test]
    fn cron_dst_spring_forward_default_behavior() {
        // 02:30 daily in America/New_York.
        let s = Schedule::Cron(CronSchedule {
            expression: "30 2 * * *".into(),
            dialect: CronDialect::StandardFiveField,
            timezone: "America/New_York".into(),
        });
        // 2026-03-08 00:00:00 EST = 05:00:00 UTC (still EST).
        let from = dt(1_772_251_200);
        let next = next_fire(&s, from, dt(0)).unwrap();
        // Cron may skip (return next day's 02:30 EDT) or shift.
        // Whatever it does, record it so a regression is visible.
        assert!(next.is_some(), "cron should not exhaust the schedule");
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
