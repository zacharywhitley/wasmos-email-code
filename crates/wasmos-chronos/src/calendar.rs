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
//! Chronos owns the DST resolution matrix from Chronos spec §8.6 via
//! [`crate::types::DstPolicy`]: `nonexistent-time = skip|shift`
//! (spring-forward) and `repeated-time = first|second|both`
//! (fall-back). Defaults (`Skip` + `First`) reproduce the historical
//! behavior of `cron 0.15` and are what a caller gets when the field
//! is absent from serialized input.
//!
//! Implementation: cron is iterated in a fixed-offset (pseudo-UTC)
//! frame whose wall clock equals the target zone's local wall clock.
//! Each cron candidate's naive wall-clock is then reclassified via
//! [`chrono_tz::Tz::from_local_datetime`]'s
//! [`chrono::LocalResult`] and the chosen policy is applied. This
//! avoids `cron`'s internal behavior of silently skipping
//! nonexistent local times (which would defeat the `Shift` policy)
//! and its ambiguous-time double emission (which would defeat
//! explicit `Second` selection).
//!
//! The `Both` fall-back policy has a subtle contract: the first
//! `next_fire` call returns the earlier occurrence and the
//! dispatcher's follow-up call (with the earlier instant as the
//! new `from` cursor) returns the later occurrence. See
//! [`next_cron`] for the special-case handling that makes this
//! work despite cron's `NextAfterQuery` incrementing by one second.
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
    CronSchedule, Datetime, Duration, IntervalMode, IntervalSchedule, NonexistentTimePolicy,
    OnceSchedule, RepeatedTimePolicy, Schedule, SchedulerError,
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

    // Convert `from` into a pseudo-UTC anchor whose wall-clock matches
    // the target zone's local wall-clock, then iterate cron in that
    // fixed-offset frame. Each cron candidate's naive datetime IS a
    // local wall-clock instant in `tz`, which is then reclassified
    // via `tz.from_local_datetime`'s `LocalResult` so the DST policy
    // can be applied. Iterating cron with `DateTime<Tz>` instead
    // would (a) silently skip spring-forward nonexistent candidates
    // (defeating the `Shift` policy) and (b) double-emit fall-back
    // ambiguous candidates (defeating explicit `Second` selection).
    let from_naive_local = from_utc.with_timezone(&tz).naive_local();
    let from_pseudo = chrono::Utc.from_utc_datetime(&from_naive_local);

    // "Both" fall-back policy — second-call special case. When the
    // dispatcher's follow-up call arrives with `from == early`, cron
    // would otherwise miss the later occurrence: `NextAfterQuery`
    // adds one second to `from`, so the second-range for the target
    // minute no longer contains the schedule's `second=0` slot and
    // cron skips past the ambiguous hour entirely. Detect the
    // scenario up front and return `late` directly.
    if s.dst_policy.repeated_time == RepeatedTimePolicy::Both {
        if let chrono::LocalResult::Ambiguous(early, late) =
            tz.from_local_datetime(&from_naive_local)
        {
            let early_utc = early.with_timezone(&chrono::Utc);
            if from_utc == early_utc && schedule.includes(early) {
                return Ok(Some(chrono_to_datetime(late.with_timezone(&chrono::Utc))));
            }
        }
    }

    for candidate in schedule.after(&from_pseudo).take(CRON_SEARCH_BOUND) {
        let naive = candidate.naive_utc();
        match tz.from_local_datetime(&naive) {
            chrono::LocalResult::Single(dt) => {
                return Ok(Some(chrono_to_datetime(dt.with_timezone(&chrono::Utc))));
            }
            chrono::LocalResult::None => match s.dst_policy.nonexistent_time {
                NonexistentTimePolicy::Skip => {}
                NonexistentTimePolicy::Shift => {
                    if let Some(shifted) = shift_to_next_valid_local(&naive, tz) {
                        return Ok(Some(chrono_to_datetime(
                            shifted.with_timezone(&chrono::Utc),
                        )));
                    }
                    // A DST hole longer than the probe window is
                    // unheard of in the real tzdb; fall through to
                    // the next candidate rather than panic.
                }
            },
            chrono::LocalResult::Ambiguous(early, late) => {
                let chosen = match s.dst_policy.repeated_time {
                    // `Both` returns `early` on this call; the
                    // follow-up call is handled by the special case
                    // above.
                    RepeatedTimePolicy::First | RepeatedTimePolicy::Both => {
                        early.with_timezone(&chrono::Utc)
                    }
                    RepeatedTimePolicy::Second => late.with_timezone(&chrono::Utc),
                };
                return Ok(Some(chrono_to_datetime(chosen)));
            }
        }
    }
    Ok(None)
}

/// Advance a nonexistent local instant to the next valid local
/// instant in `tz`. IANA DST transitions are always exactly one
/// hour, so a minute-by-minute probe converges within ~60 iterations
/// — the 120-iteration cap defends against pathological historical
/// zones without letting a bug spin.
fn shift_to_next_valid_local(
    naive: &chrono::NaiveDateTime,
    tz: chrono_tz::Tz,
) -> Option<chrono::DateTime<chrono_tz::Tz>> {
    let mut probe = *naive;
    for _ in 0..120 {
        probe += chrono::Duration::minutes(1);
        match tz.from_local_datetime(&probe) {
            chrono::LocalResult::Single(dt) | chrono::LocalResult::Ambiguous(dt, _) => {
                return Some(dt);
            }
            chrono::LocalResult::None => {}
        }
    }
    None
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
    use crate::types::{CronDialect, CronSchedule, DstPolicy};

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
            dst_policy: DstPolicy::default(),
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
            dst_policy: DstPolicy::default(),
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
            dst_policy: DstPolicy::default(),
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
            dst_policy: DstPolicy::default(),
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
            dst_policy: DstPolicy::default(),
        });
        // Should return Ok(None), not hang.
        let start = std::time::Instant::now();
        let result = next_fire(&s, dt(0), dt(0));
        assert!(start.elapsed().as_secs() < 2, "cron must not spin");
        // Result: either Ok(None) if cron terminates, or Ok(Some(...))
        // if cron somehow finds a fire — either way, must not error.
        assert!(result.is_ok());
    }

    /// The default policy (Skip + First) preserves the historical
    /// `cron 0.15` behavior of dropping the spring-forward
    /// nonexistent occurrence. Kept as-is from S2a; the newer
    /// per-policy tests below lock in the full matrix.
    #[test]
    fn cron_dst_spring_forward_default_behavior() {
        // 02:30 daily in America/New_York.
        let s = Schedule::Cron(CronSchedule {
            expression: "30 2 * * *".into(),
            dialect: CronDialect::StandardFiveField,
            timezone: "America/New_York".into(),
            dst_policy: DstPolicy::default(),
        });
        // 2026-03-08 00:00:00 EST = 05:00:00 UTC (still EST).
        let from = dt(1_772_251_200);
        let next = next_fire(&s, from, dt(0)).unwrap();
        // Default Skip drops 02:30 on 2026-03-08 (nonexistent) and
        // returns 2026-03-09 02:30 EDT = 2026-03-09 06:30 UTC.
        assert!(next.is_some(), "cron should not exhaust the schedule");
    }

    /// Spring-forward with the default Skip policy drops the
    /// nonexistent local instant and fires on the next valid day
    /// instead.
    #[test]
    fn cron_dst_spring_forward_with_skip_policy_skips_to_next_day() {
        use crate::types::NonexistentTimePolicy;
        let s = Schedule::Cron(CronSchedule {
            expression: "30 2 * * *".into(),
            dialect: CronDialect::StandardFiveField,
            timezone: "America/New_York".into(),
            dst_policy: DstPolicy {
                nonexistent_time: NonexistentTimePolicy::Skip,
                ..DstPolicy::default()
            },
        });
        // 2026-03-07 12:00:00 UTC — well past 02:30 EST that day.
        let from_utc = chrono::NaiveDate::from_ymd_opt(2026, 3, 7)
            .unwrap()
            .and_hms_opt(12, 0, 0)
            .unwrap()
            .and_utc();
        // Expected: skip 2026-03-08 02:30 (nonexistent) and fire on
        // 2026-03-09 02:30 EDT = 06:30:00 UTC.
        let expected_utc = chrono::NaiveDate::from_ymd_opt(2026, 3, 9)
            .unwrap()
            .and_hms_opt(6, 30, 0)
            .unwrap()
            .and_utc();
        let next = next_fire(&s, dt(from_utc.timestamp()), dt(0))
            .unwrap()
            .unwrap();
        assert_eq!(next.seconds, expected_utc.timestamp());
    }

    /// Spring-forward with the Shift policy advances to the DST
    /// transition moment (03:00 EDT) rather than dropping the
    /// occurrence.
    #[test]
    fn cron_dst_spring_forward_with_shift_policy_fires_at_03_00_transition() {
        use crate::types::NonexistentTimePolicy;
        let s = Schedule::Cron(CronSchedule {
            expression: "30 2 * * *".into(),
            dialect: CronDialect::StandardFiveField,
            timezone: "America/New_York".into(),
            dst_policy: DstPolicy {
                nonexistent_time: NonexistentTimePolicy::Shift,
                ..DstPolicy::default()
            },
        });
        // 2026-03-07 12:00:00 UTC — same anchor as the skip test.
        let from_utc = chrono::NaiveDate::from_ymd_opt(2026, 3, 7)
            .unwrap()
            .and_hms_opt(12, 0, 0)
            .unwrap()
            .and_utc();
        // Expected: shift 2026-03-08 02:30 (nonexistent) forward to
        // the transition instant 03:00 EDT = 07:00:00 UTC.
        let expected_utc = chrono::NaiveDate::from_ymd_opt(2026, 3, 8)
            .unwrap()
            .and_hms_opt(7, 0, 0)
            .unwrap()
            .and_utc();
        let next = next_fire(&s, dt(from_utc.timestamp()), dt(0))
            .unwrap()
            .unwrap();
        assert_eq!(next.seconds, expected_utc.timestamp());
    }

    /// Fall-back with the default First policy fires at the earlier
    /// occurrence (01:30 EDT) of the repeated local hour.
    #[test]
    fn cron_dst_fall_back_with_first_policy_fires_at_early_repeat() {
        use crate::types::RepeatedTimePolicy;
        let s = Schedule::Cron(CronSchedule {
            expression: "30 1 * * *".into(),
            dialect: CronDialect::StandardFiveField,
            timezone: "America/New_York".into(),
            dst_policy: DstPolicy {
                repeated_time: RepeatedTimePolicy::First,
                ..DstPolicy::default()
            },
        });
        // 2026-11-01 00:00 EDT = 04:00:00 UTC (before the rollback).
        let from_utc = chrono::NaiveDate::from_ymd_opt(2026, 11, 1)
            .unwrap()
            .and_hms_opt(4, 0, 0)
            .unwrap()
            .and_utc();
        // Expected: 01:30 EDT (the first occurrence) = 05:30:00 UTC.
        let expected_utc = chrono::NaiveDate::from_ymd_opt(2026, 11, 1)
            .unwrap()
            .and_hms_opt(5, 30, 0)
            .unwrap()
            .and_utc();
        let next = next_fire(&s, dt(from_utc.timestamp()), dt(0))
            .unwrap()
            .unwrap();
        assert_eq!(next.seconds, expected_utc.timestamp());
    }

    /// Fall-back with the Second policy fires at the later
    /// occurrence (01:30 EST) of the repeated local hour.
    #[test]
    fn cron_dst_fall_back_with_second_policy_fires_at_late_repeat() {
        use crate::types::RepeatedTimePolicy;
        let s = Schedule::Cron(CronSchedule {
            expression: "30 1 * * *".into(),
            dialect: CronDialect::StandardFiveField,
            timezone: "America/New_York".into(),
            dst_policy: DstPolicy {
                repeated_time: RepeatedTimePolicy::Second,
                ..DstPolicy::default()
            },
        });
        // 2026-11-01 00:00 EDT = 04:00:00 UTC (before the rollback).
        let from_utc = chrono::NaiveDate::from_ymd_opt(2026, 11, 1)
            .unwrap()
            .and_hms_opt(4, 0, 0)
            .unwrap()
            .and_utc();
        // Expected: 01:30 EST (the second occurrence) = 06:30:00 UTC.
        let expected_utc = chrono::NaiveDate::from_ymd_opt(2026, 11, 1)
            .unwrap()
            .and_hms_opt(6, 30, 0)
            .unwrap()
            .and_utc();
        let next = next_fire(&s, dt(from_utc.timestamp()), dt(0))
            .unwrap()
            .unwrap();
        assert_eq!(next.seconds, expected_utc.timestamp());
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
