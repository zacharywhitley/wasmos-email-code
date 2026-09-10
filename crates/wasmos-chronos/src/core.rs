//! Lifecycle state-machine and retry calculation.
//!
//! This module owns two orthogonal concerns:
//!
//! - **Retry delay computation** — given a [`crate::types::RetryPolicy`]
//!   and an attempt number, compute the delay before the next attempt
//!   (or `None` if the retry budget is exhausted).
//! - **State transition validity** — given a current state and a
//!   proposed next state, decide whether the transition is legal.
//!   Chronos's core invariant (spec §43-8) is that terminal states
//!   never transition back to active states; the transition tables
//!   here encode that.
//!
//! Misfire-policy application and occurrence-generation logic live
//! in the planner (S1e) — this module stays scope-narrow.

use crate::types::{
    BackoffPolicy, Duration, ExecutionState, JitterPolicy, OccurrenceState, RetryPolicy,
};

// ---------------------------------------------------------------------
// Retry delay
// ---------------------------------------------------------------------

/// Outcome of [`retry_delay`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RetryDecision {
    /// Retry after this many nanoseconds. Zero means "retry
    /// immediately".
    RetryAfter(Duration),
    /// Retry budget exhausted; the execution should transition to a
    /// terminal failed state.
    GiveUp,
}

/// Compute the delay before attempt N+1, given that attempt N just
/// failed retryably.
///
/// `attempt_number` is 1-based — pass `1` after the first attempt
/// failed to compute the delay before attempt 2. Pass the current
/// attempt count when asked "should I retry, and when?".
///
/// `jitter_roll` must be in `[0.0, 1.0)`. Callers supply either a
/// deterministic value (tests) or `rand::random::<f64>()`
/// (production). We don't take a Rand source directly so the module
/// stays dep-free and the tests never need to plumb an RNG through.
#[must_use]
pub fn retry_delay(policy: &RetryPolicy, attempt_number: u32, jitter_roll: f64) -> RetryDecision {
    debug_assert!((0.0..1.0).contains(&jitter_roll));
    // maximum_attempts = 3 means attempts 1, 2, 3 are allowed —
    // after attempt 3 fails, we give up.
    if attempt_number >= policy.maximum_attempts {
        return RetryDecision::GiveUp;
    }
    let base = base_delay_for_attempt(&policy.backoff, attempt_number);
    let with_jitter = apply_jitter(base, &backoff_jitter(&policy.backoff), jitter_roll);
    RetryDecision::RetryAfter(with_jitter)
}

fn base_delay_for_attempt(backoff: &BackoffPolicy, attempt_number: u32) -> Duration {
    match backoff {
        BackoffPolicy::None => Duration::default(),
        BackoffPolicy::Fixed(d) => *d,
        BackoffPolicy::Exponential(e) => {
            // Attempt 1 failing → delay is initial_delay.
            // Attempt 2 failing → initial_delay × multiplier.
            // Attempt N failing → initial_delay × multiplier^(N-1).
            let exponent = attempt_number.saturating_sub(1);
            let scale = e
                .multiplier
                .powi(i32::try_from(exponent).unwrap_or(i32::MAX));
            let initial_ns = duration_to_ns(e.initial_delay);
            #[allow(clippy::cast_sign_loss, clippy::cast_precision_loss)]
            #[allow(clippy::cast_possible_truncation)]
            let scaled_ns = (initial_ns as f64 * scale) as u128;
            let capped_ns = scaled_ns.min(duration_to_ns(e.maximum_delay));
            ns_to_duration(capped_ns)
        }
    }
}

fn backoff_jitter(backoff: &BackoffPolicy) -> JitterPolicy {
    match backoff {
        BackoffPolicy::None | BackoffPolicy::Fixed(_) => JitterPolicy::None,
        BackoffPolicy::Exponential(e) => e.jitter.clone(),
    }
}

fn apply_jitter(base: Duration, policy: &JitterPolicy, roll: f64) -> Duration {
    let base_ns = duration_to_ns(base);
    #[allow(clippy::cast_precision_loss)]
    let jittered_ns: u128 = match policy {
        JitterPolicy::None => base_ns,
        JitterPolicy::Full => {
            // Uniform in [0, base].
            #[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
            let scaled = (base_ns as f64 * roll) as u128;
            scaled
        }
        JitterPolicy::Equal => {
            // Uniform in [base/2, base] — half + roll * half.
            let half = base_ns / 2;
            #[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
            let scaled = (half as f64 * roll) as u128;
            half + scaled
        }
        JitterPolicy::Bounded(bound) => {
            // Uniform in [base - bound, base + bound]. Clamps at 0.
            let bound_ns = duration_to_ns(*bound);
            #[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
            let offset = (2.0 * (roll - 0.5) * bound_ns as f64) as i128;
            let signed = i128::try_from(base_ns).unwrap_or(i128::MAX);
            let result = signed.saturating_add(offset).max(0);
            u128::try_from(result).unwrap_or(0)
        }
    };
    ns_to_duration(jittered_ns)
}

fn duration_to_ns(d: Duration) -> u128 {
    u128::from(d.seconds)
        .checked_mul(1_000_000_000)
        .and_then(|s| s.checked_add(u128::from(d.nanoseconds)))
        .unwrap_or(u128::MAX)
}

fn ns_to_duration(ns: u128) -> Duration {
    let seconds = ns / 1_000_000_000;
    let nanoseconds = ns % 1_000_000_000;
    Duration {
        seconds: u64::try_from(seconds).unwrap_or(u64::MAX),
        nanoseconds: u32::try_from(nanoseconds).unwrap_or(0),
    }
}

// ---------------------------------------------------------------------
// State transitions
// ---------------------------------------------------------------------

/// Legal [`OccurrenceState`] transitions per Chronos spec §18.
///
/// The invariant this enforces: terminal states
/// (`Succeeded | Failed | Skipped | Cancelled | Expired | Blocked`)
/// never re-enter active states.
#[must_use]
pub fn can_transition_occurrence(from: OccurrenceState, to: OccurrenceState) -> bool {
    use OccurrenceState::{
        Blocked, Cancelled, Claimed, Eligible, Expired, Failed, Pending, RetryWait, Running,
        Skipped, Succeeded,
    };
    match (from, to) {
        // Pending → any non-terminal path or skip/cancel/block.
        (Pending, Eligible | Skipped | Cancelled | Blocked) => true,
        // Eligible → claimed by a worker, expired, or skipped/blocked/cancelled.
        (Eligible, Claimed | Skipped | Blocked | Cancelled | Expired) => true,
        // Claimed → running, back to eligible (claim expired), or cancelled.
        (Claimed, Running | Eligible | Cancelled | Expired) => true,
        // Running → any terminal or retry-wait.
        (Running, Succeeded | Failed | Cancelled | Expired | RetryWait) => true,
        // RetryWait → back to eligible.
        (RetryWait, Eligible) => true,
        // Terminal states never leave.
        (Succeeded | Failed | Skipped | Cancelled | Expired | Blocked, _) => false,
        _ => false,
    }
}

/// Legal [`ExecutionState`] transitions.
///
/// Same invariant: terminal states (`Succeeded | Failed | Cancelled |
/// Expired`) never re-enter active states.
#[must_use]
pub fn can_transition_execution(from: ExecutionState, to: ExecutionState) -> bool {
    use ExecutionState::{Cancelled, Claimed, Expired, Failed, Pending, Running, Succeeded};
    match (from, to) {
        (Pending, Claimed | Cancelled | Expired) => true,
        // Claim can be lost → back to Pending for re-dispatch.
        (Claimed, Running | Pending | Cancelled | Expired) => true,
        (Running, Succeeded | Failed | Cancelled | Expired) => true,
        (Succeeded | Failed | Cancelled | Expired, _) => false,
        _ => false,
    }
}

/// True if the state has no outbound edges (terminal).
#[must_use]
pub const fn occurrence_is_terminal(state: OccurrenceState) -> bool {
    matches!(
        state,
        OccurrenceState::Succeeded
            | OccurrenceState::Failed
            | OccurrenceState::Skipped
            | OccurrenceState::Cancelled
            | OccurrenceState::Expired
            | OccurrenceState::Blocked
    )
}

/// True if the state has no outbound edges (terminal).
#[must_use]
pub const fn execution_is_terminal(state: ExecutionState) -> bool {
    matches!(
        state,
        ExecutionState::Succeeded
            | ExecutionState::Failed
            | ExecutionState::Cancelled
            | ExecutionState::Expired
    )
}

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ExponentialBackoff, JitterPolicy};

    fn simple_policy(backoff: BackoffPolicy, max_attempts: u32) -> RetryPolicy {
        RetryPolicy {
            maximum_attempts: max_attempts,
            backoff,
            retryable_errors: vec!["*".into()],
            non_retryable_errors: vec![],
        }
    }

    #[test]
    fn retry_gives_up_when_attempts_exhausted() {
        let policy = simple_policy(BackoffPolicy::None, 3);
        assert_eq!(retry_delay(&policy, 3, 0.5), RetryDecision::GiveUp);
        assert_eq!(retry_delay(&policy, 10, 0.5), RetryDecision::GiveUp);
    }

    #[test]
    fn retry_none_backoff_returns_zero_delay() {
        let policy = simple_policy(BackoffPolicy::None, 3);
        assert_eq!(
            retry_delay(&policy, 1, 0.5),
            RetryDecision::RetryAfter(Duration::default())
        );
    }

    #[test]
    fn retry_fixed_backoff_returns_that_delay() {
        let policy = simple_policy(BackoffPolicy::Fixed(Duration::from_secs(5)), 3);
        assert_eq!(
            retry_delay(&policy, 1, 0.5),
            RetryDecision::RetryAfter(Duration::from_secs(5))
        );
        // Same delay on second retry (fixed).
        assert_eq!(
            retry_delay(&policy, 2, 0.5),
            RetryDecision::RetryAfter(Duration::from_secs(5))
        );
    }

    #[test]
    fn retry_exponential_scales_and_caps() {
        let policy = simple_policy(
            BackoffPolicy::Exponential(ExponentialBackoff {
                initial_delay: Duration::from_secs(1),
                multiplier: 2.0,
                maximum_delay: Duration::from_secs(60),
                jitter: JitterPolicy::None,
            }),
            10,
        );
        // Attempt 1 failing → 1s.
        assert_eq!(
            retry_delay(&policy, 1, 0.0),
            RetryDecision::RetryAfter(Duration::from_secs(1))
        );
        // Attempt 2 → 2s.
        assert_eq!(
            retry_delay(&policy, 2, 0.0),
            RetryDecision::RetryAfter(Duration::from_secs(2))
        );
        // Attempt 3 → 4s.
        assert_eq!(
            retry_delay(&policy, 3, 0.0),
            RetryDecision::RetryAfter(Duration::from_secs(4))
        );
        // Attempt 8 → 128s → capped at 60s.
        assert_eq!(
            retry_delay(&policy, 8, 0.0),
            RetryDecision::RetryAfter(Duration::from_secs(60))
        );
    }

    #[test]
    fn retry_full_jitter_scales_by_roll() {
        let policy = simple_policy(
            BackoffPolicy::Exponential(ExponentialBackoff {
                initial_delay: Duration::from_secs(10),
                multiplier: 1.0,
                maximum_delay: Duration::from_secs(60),
                jitter: JitterPolicy::Full,
            }),
            10,
        );
        // roll=0 → 0s.
        assert_eq!(
            retry_delay(&policy, 1, 0.0),
            RetryDecision::RetryAfter(Duration::default())
        );
        // roll=0.5 → 5s.
        assert_eq!(
            retry_delay(&policy, 1, 0.5),
            RetryDecision::RetryAfter(Duration::from_secs(5))
        );
    }

    #[test]
    fn retry_equal_jitter_stays_in_upper_half() {
        let policy = simple_policy(
            BackoffPolicy::Exponential(ExponentialBackoff {
                initial_delay: Duration::from_secs(10),
                multiplier: 1.0,
                maximum_delay: Duration::from_secs(60),
                jitter: JitterPolicy::Equal,
            }),
            10,
        );
        // roll=0 → 5s (base/2).
        assert_eq!(
            retry_delay(&policy, 1, 0.0),
            RetryDecision::RetryAfter(Duration::from_secs(5))
        );
        // roll=0.999... → close to 10s.
        let d = retry_delay(&policy, 1, 0.999);
        if let RetryDecision::RetryAfter(dur) = d {
            assert!(dur.seconds >= 9 && dur.seconds <= 10);
        } else {
            panic!("expected RetryAfter");
        }
    }

    #[test]
    fn occurrence_transitions_respect_terminal_lock() {
        use OccurrenceState::*;
        // Valid.
        assert!(can_transition_occurrence(Pending, Eligible));
        assert!(can_transition_occurrence(Eligible, Claimed));
        assert!(can_transition_occurrence(Claimed, Running));
        assert!(can_transition_occurrence(Running, Succeeded));
        assert!(can_transition_occurrence(Running, RetryWait));
        assert!(can_transition_occurrence(RetryWait, Eligible));
        assert!(can_transition_occurrence(Claimed, Eligible)); // claim expired
                                                               // Terminal → never valid.
        for terminal in [Succeeded, Failed, Skipped, Cancelled, Expired, Blocked] {
            for target in [Pending, Eligible, Claimed, Running, RetryWait, Succeeded] {
                assert!(
                    !can_transition_occurrence(terminal, target),
                    "terminal {:?} → {:?} must not be allowed",
                    terminal,
                    target
                );
            }
        }
        // Invalid non-terminal jumps.
        assert!(!can_transition_occurrence(Pending, Running));
        assert!(!can_transition_occurrence(Eligible, Running));
    }

    #[test]
    fn execution_transitions_respect_terminal_lock() {
        use ExecutionState::*;
        assert!(can_transition_execution(Pending, Claimed));
        assert!(can_transition_execution(Claimed, Running));
        assert!(can_transition_execution(Claimed, Pending)); // claim lost
        assert!(can_transition_execution(Running, Succeeded));
        // Terminal → never valid.
        for terminal in [Succeeded, Failed, Cancelled, Expired] {
            for target in [Pending, Claimed, Running] {
                assert!(!can_transition_execution(terminal, target));
            }
        }
    }

    #[test]
    fn occurrence_terminal_flag_consistent_with_transitions() {
        for state in [
            OccurrenceState::Succeeded,
            OccurrenceState::Failed,
            OccurrenceState::Skipped,
            OccurrenceState::Cancelled,
            OccurrenceState::Expired,
            OccurrenceState::Blocked,
        ] {
            assert!(occurrence_is_terminal(state));
        }
        for state in [
            OccurrenceState::Pending,
            OccurrenceState::Eligible,
            OccurrenceState::Claimed,
            OccurrenceState::Running,
            OccurrenceState::RetryWait,
        ] {
            assert!(!occurrence_is_terminal(state));
        }
    }

    #[test]
    fn execution_terminal_flag_consistent_with_transitions() {
        for state in [
            ExecutionState::Succeeded,
            ExecutionState::Failed,
            ExecutionState::Cancelled,
            ExecutionState::Expired,
        ] {
            assert!(execution_is_terminal(state));
        }
        for state in [
            ExecutionState::Pending,
            ExecutionState::Claimed,
            ExecutionState::Running,
        ] {
            assert!(!execution_is_terminal(state));
        }
    }
}
