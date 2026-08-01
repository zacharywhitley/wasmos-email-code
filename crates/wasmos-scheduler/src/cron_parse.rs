//! Slice-S3 cron parsing helpers.
//!
//! Wraps the `cron` crate so the rest of the scheduler only sees
//! [`ProcedureError::InvalidArgument`] on a bad expression and a
//! plain `Option<u64>` (Unix seconds) for the next fire.
//!
//! # Field-count normalisation
//!
//! `cron 0.15` accepts 6- or 7-field expressions (seconds + minute +
//! hour + dom + month + dow + optional year). The traditional cron
//! shape callers write (`"0 0 * * *"`) is **5-field** (minute hour
//! dom month dow). [`parse_cron`] pads a 5-field input to 6-field
//! by prepending `"0 "` for the seconds slot so the classic shape
//! keeps working; 6- and 7-field expressions pass through unchanged.
//!
//! # Serde
//!
//! `Trigger::Cron` still carries the raw string, not a parsed
//! `cron::Schedule` — `Schedule` is not `Serialize`, so persisting
//! the parsed form would need a manual round-trip. Parsing on
//! demand at fire time is O(microseconds) per invocation and does
//! not need caching for the fire cadences the scheduler targets.

use std::str::FromStr;
use std::time::Duration;

use tokio::time::Instant;
use wasmos_sql_types::procedures::ProcedureError;

use crate::engine::Clock;

/// Parse `expr` into a `cron::Schedule`, mapping parser failures
/// (and empty input) to `ProcedureError::InvalidArgument`.
///
/// # Errors
///
/// [`ProcedureError::InvalidArgument`] with the `cron` crate's
/// parser message when the expression cannot be parsed.
pub fn parse_cron(expr: &str) -> Result<cron::Schedule, ProcedureError> {
    let normalised = normalise_expr(expr);
    cron::Schedule::from_str(&normalised).map_err(|e| {
        ProcedureError::InvalidArgument(format!(
            "cron expression {expr:?} is not valid: {e}"
        ))
    })
}

/// Compute the next fire instant for `expr` relative to `clock`.
/// Returns `None` when the schedule has no future firings (a
/// once-only expression whose only time is in the past).
///
/// Parses the expression on every call — cron parsing is cheap and
/// the scheduler does not fire cron jobs often enough to justify a
/// per-job cache.
#[must_use]
pub fn next_fire_from(expr: &str, clock: &std::sync::Arc<dyn Clock>) -> Option<Instant> {
    let schedule = parse_cron(expr).ok()?;
    let now_unix = clock.now_unix();
    // `chrono::DateTime<Utc>::from_timestamp` clamps to a valid
    // representable range; a wildly future clock (past year 262144)
    // returns None and we skip the arming.
    let now_dt = chrono::DateTime::<chrono::Utc>::from_timestamp(
        i64::try_from(now_unix).ok()?,
        0,
    )?;
    let next = schedule.after(&now_dt).next()?;
    let next_secs = u64::try_from(next.timestamp()).ok()?;
    // Anchor the tokio Instant on `now_unix()` + delta rather than
    // Instant::now() directly so the injected-Clock test path works.
    let now_instant = Instant::now();
    let delta = next_secs.saturating_sub(now_unix);
    Some(now_instant + Duration::from_secs(delta))
}

/// If `expr` has 5 whitespace-separated fields, prepend `"0 "` for
/// the seconds slot so `cron::Schedule::from_str` accepts the
/// classic shape. 6- and 7-field expressions pass through
/// unchanged; anything else falls through and the parser rejects
/// it downstream.
fn normalise_expr(expr: &str) -> String {
    let trimmed = expr.trim();
    let field_count = trimmed.split_whitespace().count();
    if field_count == 5 {
        format!("0 {trimmed}")
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::SystemClock;
    use std::sync::Arc;

    #[test]
    fn parse_accepts_classic_5_field() {
        parse_cron("0 0 * * *").expect("nightly midnight parses");
        parse_cron("*/5 * * * *").expect("every 5 minutes parses");
    }

    #[test]
    fn parse_accepts_native_6_field() {
        parse_cron("0 0 0 * * *").expect("6-field midnight parses");
    }

    #[test]
    fn parse_rejects_garbage() {
        let err = parse_cron("not-a-cron").expect_err("garbage must reject");
        assert!(
            matches!(err, ProcedureError::InvalidArgument(_)),
            "want InvalidArgument, got {err:?}"
        );
    }

    #[test]
    fn parse_rejects_out_of_range_field() {
        // Minute > 59 — the parser catches range violations.
        let err = parse_cron("99 * * * *").expect_err("out-of-range must reject");
        assert!(
            matches!(err, ProcedureError::InvalidArgument(_)),
            "want InvalidArgument, got {err:?}"
        );
    }

    #[test]
    fn parse_rejects_empty() {
        let err = parse_cron("").expect_err("empty must reject");
        assert!(matches!(err, ProcedureError::InvalidArgument(_)));
    }

    #[test]
    fn next_fire_yields_future_instant_for_every_minute() {
        let clock: Arc<dyn Clock> = Arc::new(SystemClock);
        let inst = next_fire_from("* * * * *", &clock).expect("every-minute must have a next");
        // `* * * * *` fires within the next 60 seconds.
        let now = Instant::now();
        assert!(inst >= now, "next fire in the future");
        assert!(
            inst <= now + Duration::from_secs(61),
            "next fire within a minute"
        );
    }
}
