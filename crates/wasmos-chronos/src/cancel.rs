//! Cooperative cancellation signal store.
//!
//! Chronos tracks cancellation intent per execution-id. Targets
//! that opt into cooperation call
//! [`ChronosCancellationRegistry::is_cancelled`] at yield points and
//! exit early when true. `cancel-execution` flips the flag.
//!
//! # Wiring
//!
//! - The dispatcher checks the registry immediately before invoking
//!   a target and again after the target returns, overriding a
//!   success outcome with `Cancelled` when the flag was raised
//!   mid-flight (spec §15.3 — cooperative cancellation).
//! - `cancel-execution` sets the flag in addition to writing the
//!   Cancelled terminal state, so the in-flight invocation catches
//!   the signal on its next poll and the post-invoke check catches
//!   it even if the target ignores the flag.
//! - The dispatcher clears the flag at end-of-execution to keep the
//!   underlying set from growing without bound.
//!
//! # Non-persistence
//!
//! The registry is **process-local** — signals do not persist across
//! restart. That's intentional: a restarted execution starts fresh;
//! callers must re-issue `cancel-execution` against the new attempt
//! after a crash-recovery boundary. Persisting the flag would require
//! a store-side "wants-cancel" bit, and the retention of that bit
//! across execution recreations opens a separate can of worms (spec
//! §17 talks about that; not this slice).
//!
//! # Best-effort semantics preserved
//!
//! Cooperative polling **does not** stop a target that ignores the
//! flag or that never reaches a yield point — Chronos's synchronous
//! invocation cannot forcibly stop an in-flight target. The
//! dispatcher's post-invoke check catches the flag and overrides the
//! recorded terminal state to `Cancelled` so the *bookkeeping* is
//! consistent even when the target committed side effects; forcible
//! termination is a separate follow-up (cancellation-grace-period
//! plus a runtime that supports it).

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use crate::types::ExecutionId;

/// Process-local cancellation-signal registry.
///
/// `Clone` is a cheap `Arc` bump — cloning shares the underlying
/// signal set, so the dispatcher, the procedure provider, and any
/// external target that wants to poll can all hold their own handle
/// against the same signals.
#[derive(Debug, Clone, Default)]
pub struct ChronosCancellationRegistry {
    inner: Arc<Mutex<HashSet<ExecutionId>>>,
}

impl ChronosCancellationRegistry {
    /// Construct an empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Signal cancellation for `id`. Returns `true` if this is a new
    /// signal (i.e. the id was not already flagged), `false` if the
    /// flag was already raised.
    ///
    /// Callers can use the return value to log "first-time" cancel
    /// requests distinctly from re-issued ones.
    ///
    /// # Panics
    ///
    /// Panics if the internal mutex was poisoned by an earlier panic
    /// on another thread — treated as unrecoverable because a
    /// poisoned registry means we can't be sure the signal set is
    /// consistent, and quietly dropping cancel signals is worse than
    /// crashing the writer path.
    // The `bool` return is informational — most callers only need
    // the side effect. Suppressing must_use_candidate here rather
    // than forcing every `signal(...)` call site to `let _ = ...`.
    #[allow(clippy::must_use_candidate)]
    pub fn signal(&self, id: ExecutionId) -> bool {
        let mut guard = self.inner.lock().expect("cancellation registry mutex poisoned");
        guard.insert(id)
    }

    /// True if `id` has been signalled for cancellation.
    ///
    /// The cheap read path — targets should call this at their yield
    /// points. A poisoned mutex is treated as "not cancelled" rather
    /// than panicking through target code; a poisoned mutex means
    /// something else already panicked, and swallowing a spurious
    /// cancel here is far less bad than tearing down an unrelated
    /// target's execution.
    #[must_use]
    pub fn is_cancelled(&self, id: ExecutionId) -> bool {
        match self.inner.lock() {
            Ok(guard) => guard.contains(&id),
            Err(_) => false,
        }
    }

    /// Clear a signal — call at end-of-execution to prevent unbounded
    /// growth of the underlying set. Terminal-transition callers (the
    /// dispatcher) should do this after recording the result.
    ///
    /// A no-op when the id was never signalled.
    pub fn clear(&self, id: ExecutionId) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.remove(&id);
        }
    }
}

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signal_and_is_cancelled_round_trip() {
        let reg = ChronosCancellationRegistry::new();
        let id = ExecutionId::now_v7();
        assert!(!reg.is_cancelled(id), "fresh registry must not be cancelled");
        reg.signal(id);
        assert!(reg.is_cancelled(id), "signalled id must read as cancelled");
        let other = ExecutionId::now_v7();
        assert!(
            !reg.is_cancelled(other),
            "unrelated id must not be affected by a peer signal",
        );
    }

    #[test]
    fn signal_returns_true_only_first_time() {
        let reg = ChronosCancellationRegistry::new();
        let id = ExecutionId::now_v7();
        assert!(reg.signal(id), "first signal must return true");
        assert!(
            !reg.signal(id),
            "re-signalling the same id must return false",
        );
    }

    #[test]
    fn clear_removes_signal() {
        let reg = ChronosCancellationRegistry::new();
        let id = ExecutionId::now_v7();
        reg.signal(id);
        assert!(reg.is_cancelled(id));
        reg.clear(id);
        assert!(!reg.is_cancelled(id), "cleared id must not read as cancelled");
        // Clearing an already-cleared id is a no-op, not an error.
        reg.clear(id);
    }

    #[test]
    fn clone_shares_underlying_signal_set() {
        // The whole point of the Arc-clone shape: dispatcher and
        // provider hold independent handles that see each other's
        // signals.
        let reg = ChronosCancellationRegistry::new();
        let clone = reg.clone();
        let id = ExecutionId::now_v7();
        reg.signal(id);
        assert!(
            clone.is_cancelled(id),
            "signal on original must be visible through clone",
        );
        clone.clear(id);
        assert!(
            !reg.is_cancelled(id),
            "clear on clone must be visible through original",
        );
    }
}
