//! Cooperative cancellation signal store.
//!
//! Chronos tracks per-execution cancellation tokens. The dispatcher
//! mints a fresh [`CancelToken`] before each invocation, binds it here
//! against the execution id, and threads a clone through the
//! `InvocationContext` handed to the target. Operator-facing paths
//! (`cancel-execution`) look up the token by id and call
//! [`CancelToken::cancel`]; cooperating targets poll
//! [`CancelToken::is_cancelled`] at yield points and bail early.
//!
//! # Wiring
//!
//! - Dispatcher: [`ChronosCancellationRegistry::bind_token`] before
//!   the invocation, [`ChronosCancellationRegistry::unbind`] after
//!   (via an RAII guard to survive panics inside the target).
//! - `cancel-execution`: [`ChronosCancellationRegistry::mark_cancel`]
//!   raises the flag on the bound token, OR — if no token is bound
//!   yet (the operator raced ahead of `run_execution`) — pre-inserts
//!   a **pre-cancelled** token so that when the dispatcher later
//!   binds, it sees the flag already set and skips the invocation.
//!   This closes the cancel-then-register race without a separate
//!   mutex or CAS dance.
//! - Dispatcher, again, post-invoke: consults the same token via
//!   [`CancelToken::is_cancelled`] and, on `true`, overrides a
//!   `Success` outcome with `Cancelled` (spec §15.3). Targets that
//!   ignore the flag still finish their current call — the
//!   post-invoke check is the safety net.
//!
//! # Non-persistence
//!
//! The registry is **process-local** — tokens do not persist across
//! restart. That's intentional: a restarted execution starts fresh;
//! callers must re-issue `cancel-execution` against the new attempt
//! after a crash-recovery boundary.
//!
//! # Best-effort semantics preserved
//!
//! Cooperative polling **does not** stop a target that ignores the
//! token or that never reaches a yield point — Chronos's synchronous
//! invocation cannot forcibly stop an in-flight target. The
//! dispatcher's post-invoke check catches the flag and overrides the
//! recorded terminal state to `Cancelled` so the *bookkeeping* is
//! consistent even when the target committed side effects; forcible
//! termination is a separate follow-up (cancellation-grace-period
//! plus a runtime that supports it).
//!
//! # Backwards compatibility
//!
//! `signal`, `is_cancelled`, and `clear` remain on the registry as
//! before, delegating to the new token-based storage: `signal` is a
//! synonym for `mark_cancel`; `is_cancelled` reads through the map to
//! the token; `clear` is a synonym for `unbind`. Keeping the old API
//! means the audit / procedure-provider callers wiring the registry
//! into `cancel-execution` don't have to change shape at the same
//! time as the dispatcher-side token minting lands.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use wasmos_sql_types::CancelToken;

use crate::types::ExecutionId;

/// Process-local cancellation-token registry.
///
/// `Clone` is a cheap `Arc` bump — cloning shares the underlying map,
/// so the dispatcher, the procedure provider, and any external target
/// that wants to poll can all hold their own handle against the same
/// tokens.
#[derive(Debug, Clone, Default)]
pub struct ChronosCancellationRegistry {
    inner: Arc<Mutex<HashMap<ExecutionId, CancelToken>>>,
}

impl ChronosCancellationRegistry {
    /// Construct an empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Bind a token to an execution id. Called by the dispatcher
    /// immediately before invoking the target so operator-facing
    /// `cancel-execution` requests find the token to raise.
    ///
    /// **Race handling** — if a `cancel-execution` request already
    /// pre-inserted a *cancelled* token for this id (the operator
    /// raced ahead of `run_execution`), that pre-inserted token wins:
    /// this call raises the caller's `token` to match, and stores
    /// the caller's token so future lookups by other callers see the
    /// same clone the dispatcher handed to the callee. Result: the
    /// callee's `InvocationContext.cancel.is_cancelled()` reads
    /// `true` immediately, and the dispatcher's pre-invoke check
    /// catches it.
    ///
    /// # Panics
    ///
    /// Panics if the internal mutex was poisoned by an earlier panic
    /// on another thread — treated as unrecoverable because a
    /// poisoned registry means we can't be sure the token map is
    /// consistent, and quietly dropping cancel signals is worse than
    /// crashing the writer path.
    pub fn bind_token(&self, id: ExecutionId, token: CancelToken) {
        let mut guard = self
            .inner
            .lock()
            .expect("cancellation registry mutex poisoned");
        if let Some(prev) = guard.get(&id) {
            if prev.is_cancelled() {
                // Cancel-then-register race: an operator raised the
                // flag before this execution's token got bound. Fold
                // the pre-cancelled state onto the incoming token so
                // the callee's `InvocationContext.cancel` reads
                // `true` from the first poll.
                token.cancel();
            }
        }
        guard.insert(id, token);
    }

    /// Signal cancellation for `id`. Returns `true` when this call
    /// materially changed state (either raised a bound token that
    /// wasn't already cancelled, or pre-inserted a fresh cancelled
    /// token). Returns `false` when the id was already cancelled
    /// through this registry.
    ///
    /// Callers can use the return value to log "first-time" cancel
    /// requests distinctly from re-issued ones.
    ///
    /// # Pre-insertion for race safety
    ///
    /// If no token is bound yet (the operator raced ahead of
    /// `run_execution`), this call pre-inserts a fresh, already-
    /// cancelled token. A later [`Self::bind_token`] for the same id
    /// will detect the pre-cancelled state and cancel the incoming
    /// token, so the callee never sees a race window where the
    /// operator's cancel gets swallowed.
    ///
    /// # Panics
    ///
    /// See [`Self::bind_token`].
    pub fn mark_cancel(&self, id: ExecutionId) -> bool {
        let mut guard = self
            .inner
            .lock()
            .expect("cancellation registry mutex poisoned");
        if let Some(existing) = guard.get(&id) {
            if existing.is_cancelled() {
                return false;
            }
            existing.cancel();
            return true;
        }
        // Pre-insert a cancelled token so the eventual `bind_token`
        // sees the flag.
        let t = CancelToken::new();
        t.cancel();
        guard.insert(id, t);
        true
    }

    /// Backwards-compatible synonym for [`Self::mark_cancel`]. The
    /// procedure provider's `cancel-execution` path calls this by
    /// name — kept to avoid a same-slice API rename cascade.
    #[allow(clippy::must_use_candidate)]
    pub fn signal(&self, id: ExecutionId) -> bool {
        self.mark_cancel(id)
    }

    /// True if a token is bound (or was pre-inserted) for `id` AND
    /// the token has been cancelled.
    ///
    /// A poisoned mutex is treated as "not cancelled" rather than
    /// panicking through target code; a poisoned mutex means
    /// something else already panicked, and swallowing a spurious
    /// cancel here is far less bad than tearing down an unrelated
    /// target's execution.
    #[must_use]
    pub fn is_cancelled(&self, id: ExecutionId) -> bool {
        match self.inner.lock() {
            Ok(guard) => guard.get(&id).is_some_and(CancelToken::is_cancelled),
            Err(_) => false,
        }
    }

    /// Remove the token entry for `id`. Called at end-of-execution to
    /// prevent unbounded growth of the underlying map. A no-op when
    /// the id was never bound.
    pub fn unbind(&self, id: ExecutionId) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.remove(&id);
        }
    }

    /// Backwards-compatible synonym for [`Self::unbind`]. Kept so
    /// existing dispatcher call sites need not rename in the same
    /// slice as the storage refactor.
    pub fn clear(&self, id: ExecutionId) {
        self.unbind(id);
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
        assert!(
            !reg.is_cancelled(id),
            "fresh registry must not be cancelled"
        );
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
        assert!(
            !reg.is_cancelled(id),
            "cleared id must not read as cancelled"
        );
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

    // ---------------------------------------------------------------
    // Token-shape additions
    // ---------------------------------------------------------------

    #[test]
    fn bind_token_then_cancel_propagates_to_the_token() {
        // The normal dispatcher-mints-then-hands-to-callee shape:
        // bind the token, then a peer calls `mark_cancel`. The
        // dispatcher's local handle to the same token must read
        // cancelled.
        let reg = ChronosCancellationRegistry::new();
        let id = ExecutionId::now_v7();
        let token = CancelToken::new();
        reg.bind_token(id, token.clone());
        assert!(!token.is_cancelled(), "fresh bound token starts un-raised");

        assert!(reg.mark_cancel(id), "first mark_cancel returns true");
        assert!(
            token.is_cancelled(),
            "mark_cancel on a bound id must raise the token the dispatcher/callee holds",
        );
    }

    #[test]
    fn cancel_then_register_race_is_safe() {
        // The race: an operator's `cancel-execution` fires between
        // `create_execution` and the dispatcher's `bind_token` call.
        // The registry pre-inserts a cancelled placeholder token;
        // when the dispatcher later binds its own token, the
        // placeholder's cancelled state must be folded onto the
        // dispatcher's token so the callee's InvocationContext reads
        // cancelled from its very first poll.
        let reg = ChronosCancellationRegistry::new();
        let id = ExecutionId::now_v7();

        // Operator cancels ahead of registration.
        assert!(reg.mark_cancel(id), "cancel-then-register returns true");
        assert!(
            reg.is_cancelled(id),
            "pre-inserted placeholder reads as cancelled"
        );

        // Dispatcher now binds its own fresh token (which starts
        // un-raised). The registry MUST cancel it to preserve the
        // pre-existing intent.
        let dispatcher_token = CancelToken::new();
        assert!(
            !dispatcher_token.is_cancelled(),
            "sanity: dispatcher's fresh token starts un-raised"
        );
        reg.bind_token(id, dispatcher_token.clone());
        assert!(
            dispatcher_token.is_cancelled(),
            "bind_token after a pre-cancel MUST cancel the incoming token",
        );
        assert!(
            reg.is_cancelled(id),
            "registry still reports cancelled after the swap",
        );
    }

    #[test]
    fn bind_token_when_not_pre_cancelled_does_not_raise() {
        let reg = ChronosCancellationRegistry::new();
        let id = ExecutionId::now_v7();
        let token = CancelToken::new();
        reg.bind_token(id, token.clone());
        assert!(
            !token.is_cancelled(),
            "bind on empty slot preserves token state"
        );
        assert!(!reg.is_cancelled(id));
    }

    #[test]
    fn unbind_drops_the_token_entry() {
        let reg = ChronosCancellationRegistry::new();
        let id = ExecutionId::now_v7();
        let token = CancelToken::new();
        reg.bind_token(id, token);
        reg.mark_cancel(id);
        assert!(reg.is_cancelled(id));
        reg.unbind(id);
        assert!(
            !reg.is_cancelled(id),
            "after unbind the id must read as not-cancelled (there is no token)",
        );
        // Idempotent — unbinding an already-unbound id is fine.
        reg.unbind(id);
    }

    #[test]
    fn mark_cancel_after_unbind_pre_inserts_fresh_cancelled_token() {
        // After a normal end-of-execution `unbind`, an operator that
        // issues `cancel-execution` for a retry-created new execution
        // id should re-pre-insert. Verified by binding a fresh token
        // after and confirming it comes out cancelled.
        let reg = ChronosCancellationRegistry::new();
        let id = ExecutionId::now_v7();
        reg.bind_token(id, CancelToken::new());
        reg.unbind(id);
        assert!(!reg.is_cancelled(id));
        assert!(reg.mark_cancel(id));
        let next = CancelToken::new();
        reg.bind_token(id, next.clone());
        assert!(next.is_cancelled());
    }
}
