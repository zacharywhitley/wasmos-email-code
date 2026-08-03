//! Ambient invocation context for [`SecureLogSink`](crate::SecureLogSink).
//!
//! # Why this exists
//!
//! ADR-0016 pins two runtime-injected fields into every audit
//! envelope — `invocation-id` (always present) and `capability-id`
//! (present iff the invocation was reached through a scoped grant) —
//! but the [`AuditSink`](crate::AuditSink) trait signature is
//! `fn record(&self, event: AuditEvent) -> AuditId`, deliberately
//! frozen to keep the Phase 3 (runtime binding) and Phases 4/5
//! (Chronos + capability-authority integrations) workstreams
//! decoupled. Threading context through the trait would break all
//! three parallel branches.
//!
//! Rather than plumb a new argument, the sink reads context from an
//! ambient [`AuditContext`] the caller sets on the current thread
//! before calling `record`.
//!
//! # Two-option tradeoff, briefly
//!
//! - **(a) Trait argument** — cleanest for readers, but forces
//!   every consumer of `Arc<dyn AuditSink>` to re-thread a context
//!   type they don't own. Rejected: breaks the parallel branches.
//! - **(b) Ambient thread-local** — chosen here. Works for sync
//!   callers and single-threaded tokio runtimes without pulling
//!   `tokio` as a dep. Documented gap: **on a multi-threaded tokio
//!   runtime a task can migrate between `AuditContext::scope(...)`
//!   entry and the inner `record` call**, silently losing the
//!   context. Phase 3 (runtime binding) closes this by wiring a
//!   `task_local!` from the outer request scope; native
//!   `SecureLogSink` consumers on the multi-threaded runtime should
//!   use [`SecureLogSink::record_with_context`](crate::SecureLogSink::record_with_context)
//!   explicitly until then.
//!
//! # Missing-context behaviour
//!
//! If no [`AuditContext`] is set when [`current()`] is called, the
//! sink emits with `invocation-id = ""` and no `capability-id`, and
//! logs a one-shot `log::warn!` per sink instance. The envelope
//! shape stays canonical (empty text is a valid CBOR text string —
//! header 0x60) but the record is diagnostically inferior. This is
//! a v0.1 gap Phase 3 closes; production deployments should always
//! run under a [`scope`](AuditContext::scope) or use
//! [`SecureLogSink::record_with_context`](crate::SecureLogSink::record_with_context).

use std::cell::RefCell;

/// Runtime-injected fields the [`SecureLogSink`](crate::SecureLogSink)
/// stamps into every envelope.
///
/// `capability_id` is `None` when the invocation was NOT reached
/// through a scoped grant (per ADR-0016 §Load-bearing invariants
/// #8 "present iff scoped grant"). Empty `invocation_id` is
/// legal-but-diagnostic-warning-worthy — see the module docs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AuditContext {
    /// The invocation-id text stamped into the envelope. Runtime
    /// picks the format (a ULID, a request id, a span id). Empty
    /// string is a v0.1 fallback; production callers should always
    /// set this.
    pub invocation_id: String,
    /// The capability-id text stamped into the envelope. `None`
    /// means the envelope omits the `capability-id` key entirely
    /// (per the ADR "present iff scoped grant" rule).
    pub capability_id: Option<String>,
}

impl AuditContext {
    /// Convenience constructor: builds a context with just an
    /// invocation id and no capability id.
    #[must_use]
    pub fn new(invocation_id: impl Into<String>) -> Self {
        Self {
            invocation_id: invocation_id.into(),
            capability_id: None,
        }
    }

    /// Chainable setter for `capability_id`.
    #[must_use]
    pub fn with_capability_id(mut self, cap: impl Into<String>) -> Self {
        self.capability_id = Some(cap.into());
        self
    }

    /// Read the ambient context on the current thread. Returns
    /// [`AuditContext::default`] (empty `invocation_id`, no
    /// `capability_id`) if no [`scope`](Self::scope) is active.
    #[must_use]
    pub fn current() -> Self {
        CURRENT.with(|slot| slot.borrow().clone())
    }

    /// Run `f` with the ambient context set to `ctx` on the current
    /// thread. Restores the previous value on return, even if `f`
    /// panics.
    ///
    /// # Multi-threaded tokio caveat
    ///
    /// See the module-level docs. A `.scope(...)` call around an
    /// `.await` that yields to another worker thread will NOT
    /// carry the context across the migration. Use
    /// [`SecureLogSink::record_with_context`](crate::SecureLogSink::record_with_context)
    /// for that case.
    pub fn scope<T>(ctx: Self, f: impl FnOnce() -> T) -> T {
        struct Guard {
            prev: AuditContext,
        }
        impl Drop for Guard {
            fn drop(&mut self) {
                CURRENT.with(|slot| {
                    *slot.borrow_mut() = std::mem::take(&mut self.prev);
                });
            }
        }
        let prev = CURRENT.with(|slot| slot.replace(ctx));
        let _guard = Guard { prev };
        f()
    }
}

thread_local! {
    static CURRENT: RefCell<AuditContext> = const { RefCell::new(AuditContext {
        invocation_id: String::new(),
        capability_id: None,
    }) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_empty_and_no_capability() {
        let c = AuditContext::default();
        assert!(c.invocation_id.is_empty());
        assert!(c.capability_id.is_none());
    }

    #[test]
    fn current_outside_scope_is_default() {
        // A fresh thread has no scope on the stack; current() is
        // the zero context.
        let c = std::thread::spawn(AuditContext::current)
            .join()
            .unwrap();
        assert_eq!(c, AuditContext::default());
    }

    #[test]
    fn scope_sets_and_restores() {
        let outer = AuditContext::current();
        let seen = AuditContext::scope(
            AuditContext::new("inv-1").with_capability_id("cap-1"),
            AuditContext::current,
        );
        assert_eq!(seen.invocation_id, "inv-1");
        assert_eq!(seen.capability_id.as_deref(), Some("cap-1"));
        // Post-scope: restored to whatever was there before.
        assert_eq!(AuditContext::current(), outer);
    }

    #[test]
    fn scope_restores_on_panic() {
        let outer_before = AuditContext::current();
        let result = std::panic::catch_unwind(|| {
            AuditContext::scope(AuditContext::new("inv-2"), || {
                panic!("boom");
            });
        });
        assert!(result.is_err());
        assert_eq!(AuditContext::current(), outer_before);
    }

    #[test]
    fn scope_nests() {
        AuditContext::scope(AuditContext::new("outer"), || {
            assert_eq!(AuditContext::current().invocation_id, "outer");
            AuditContext::scope(AuditContext::new("inner"), || {
                assert_eq!(AuditContext::current().invocation_id, "inner");
            });
            assert_eq!(AuditContext::current().invocation_id, "outer");
        });
    }
}
