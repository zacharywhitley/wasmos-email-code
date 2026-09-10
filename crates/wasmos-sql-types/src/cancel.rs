//! Cooperative-cancellation token shared across `InvocationContext`
//! consumers.
//!
//! The token is a light newtype wrapper around
//! `Arc<AtomicBool>` — chosen because it is:
//!
//! * `Send + Sync + Clone` — every crate on the SQL-surface hot path
//!   already handles `Arc`s, so passing a shared cancel flag alongside
//!   the invocation context is free-of-lifetime friction.
//! * Runtime-agnostic — no `tokio` (or any other async-runtime) dep
//!   leaks into `wasmos-sql-types`. This is a hard constraint: this
//!   crate is a thin types-only surface every provider depends on and
//!   MUST stay light.
//! * Backwards-compatible for v0.x additions — future evolutions can
//!   add reason strings, deadline instants, or waker hooks behind the
//!   same public API without a Rust-level breaking change to
//!   [`InvocationContext`].
//!
//! # Alternatives considered
//!
//! * `tokio_util::sync::CancellationToken` — pulls `tokio` (or at
//!   minimum `tokio_util`) into `wasmos-sql-types`. Rejected: the
//!   dep-weight is out of proportion with what the callee side of the
//!   contract actually needs (a boolean poll).
//! * `std::sync::mpsc::Receiver<()>` — not observable without
//!   blocking; a callee that wants "am I still supposed to be
//!   running?" has to `try_recv()` and awkwardly interpret the
//!   `Empty`/`Disconnected` distinction. Rejected as a poor fit.
//! * A bespoke `Cancel` trait with impls per crate — over-engineered
//!   for a boolean flag whose only two verbs are "raise" and "read".
//!   The newtype leaves that door open (add methods without breaking
//!   the type) without paying the trait-object cost today.
//!
//! # Semantics
//!
//! Cancellation is **cooperative and one-shot**: once `cancel()` is
//! called the flag stays raised. There is no "un-cancel"; the store
//! creates a fresh token for a fresh execution. Callees that perform
//! long-running work SHOULD poll [`CancelToken::is_cancelled`]
//! between chunks and, on `true`, return an error state promptly.
//! Callees that do not participate in cooperative cancellation simply
//! never poll — the callsite (typically a dispatcher) still observes
//! the token post-return and can map to a cancelled outcome.
//!
//! `Relaxed` ordering suffices: the token is a fence-free signal,
//! and no other memory is guarded by the flag itself. A caller that
//! needs happens-before ordering with respect to `cancel()` should
//! attach its own synchronization; the token is deliberately not a
//! synchronization primitive beyond the atomic-bool read/write.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Cooperative-cancellation signal. See the module docs.
///
/// Cloning is cheap (a single `Arc` bump); clones share the underlying
/// atomic. That is the whole point: the dispatcher holds one clone to
/// call [`Self::cancel`] from the operator-facing path, and the
/// callee-side [`super::procedures::InvocationContext`] holds another
/// to poll [`Self::is_cancelled`] at yield points.
#[derive(Clone, Debug, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    /// Construct a fresh, un-raised token.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Raise the cancellation flag. Idempotent: subsequent calls are
    /// no-ops. Never fails; the underlying atomic write cannot error.
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    /// True once [`Self::cancel`] has been called on this token
    /// (or any clone of it).
    ///
    /// Callees performing long-running work poll this between chunks.
    /// The read is a single atomic load — cheap enough to call in a
    /// tight loop without concern.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_is_not_cancelled() {
        let t = CancelToken::new();
        assert!(!t.is_cancelled(), "fresh token must not read cancelled");
    }

    #[test]
    fn default_matches_new() {
        // Default is what all the InvocationContext construction sites
        // rely on — keep it un-raised so a caller that forgets to opt
        // in doesn't accidentally cancel every dispatch.
        let d = CancelToken::default();
        assert!(!d.is_cancelled());
    }

    #[test]
    fn cancel_flips_is_cancelled() {
        let t = CancelToken::new();
        t.cancel();
        assert!(t.is_cancelled(), "post-cancel must read cancelled");
    }

    #[test]
    fn cancel_is_idempotent() {
        let t = CancelToken::new();
        t.cancel();
        t.cancel();
        t.cancel();
        assert!(t.is_cancelled(), "repeated cancel stays cancelled");
    }

    #[test]
    fn clone_shares_state_in_both_directions() {
        // The dispatcher-mints-then-hands-out pattern relies on
        // `context.cancel.clone()` behaving as a shared handle:
        // raising the flag on either side must be visible to the
        // other. Verify both directions.
        let a = CancelToken::new();
        let b = a.clone();
        assert!(!a.is_cancelled() && !b.is_cancelled());
        a.cancel();
        assert!(
            b.is_cancelled(),
            "cancel on original must be visible via clone"
        );

        let c = CancelToken::new();
        let d = c.clone();
        d.cancel();
        assert!(
            c.is_cancelled(),
            "cancel on clone must be visible via original"
        );
    }
}
