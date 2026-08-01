//! ADR-015 INV-1 / Gap-A + Gap-C enforcement — the runtime-scoped
//! MAY_ENTER guard.
//!
//! The Component-Model Canonical ABI's `canon lift` prelude asserts
//! `caller_instance.may_enter[callee_instance]` and drops that flag to
//! `false` for the duration of the callee's execution
//! (`CanonicalABI.md` §`canon lift`). Any nested synchronous entry
//! back into that instance — from a lowered import, from a delegated
//! composition's callback, from a self-hosted round-trip — must trap.
//!
//! Historically WasmCM relied on the wasmtime backend's
//! `BorrowMutError` panic as the incidental enforcement: a nested
//! `engine.call` on the outer `Store` panicked because the outer call
//! still held `store.borrow_mut()`. Every OTHER backend (mock, WAMR,
//! Endive, `HostEngineWasm`) is physically permissive and would
//! silently allow the illegal re-entry — see
//! [`docs/reentrancy-audit.md`](../../../docs/reentrancy-audit.md) §4
//! for the per-backend permissiveness comparison, and Gap A / Gap C in
//! §6 for the enforcement gaps this module closes.
//!
//! # Scope
//!
//! - **Gap A (same-instance)**: `call_export_core` records the target
//!   instance's [`InstanceOwner`] on entry. If the owner is already in
//!   the set (the closure body of a `HostCallbackDispatch` fired from
//!   inside the same lift called back in), the entry returns
//!   [`crate::RuntimeError::ReentryIntoInstance`] with
//!   `kind = SameInstance`.
//! - **Gap C (M7 cross-instance nesting)**: the guard is
//!   [`crate::Runtime`]-scoped, not per-instance — a single
//!   [`spin::Mutex`]-guarded set of currently-entered owners lives on
//!   the runtime and is shared with every [`crate::RuntimeInstance`]
//!   it produces. That way an outer X delegating to a nested Y whose
//!   export calls back through a callback closing over X is caught by
//!   the same guard with `kind = CrossInstanceNesting`.
//!
//! # Non-scope
//!
//! - Multi-thread: today every `HostEngine` in-tree is single-threaded
//!   (wasmtime-core takes `&mut self` on the store, mock serialises
//!   internally, WAMR runs on the host's caller thread,
//!   `HostEngineWasm` targets wasm32-unknown-unknown). The set uses
//!   [`spin::Mutex`] so a future thread-portable HostEngine still gets
//!   correct rejection when two threads try the same instance
//!   concurrently — but the scoping question ("MAY_ENTER is per-
//!   fiber, or per-store, or per-instance in a mixed-thread runtime?")
//!   is out of scope for this landing. See ADR-015 §Consequences /
//!   Neutral for the deferred multi-thread question.
//! - Scheduler-fiber async park/resume: the CM async model
//!   (`waitable-set.wait` + friends) is a sanctioned R4 re-entry
//!   surface; the scheduler already localises the necessary
//!   invariants (`scheduler.rs:70-86`) and does not go through
//!   `call_export_core`, so the guard here does not fire against
//!   fiber-resume traffic.

use alloc::collections::BTreeSet;
use alloc::sync::Arc;

// Wall 26: route through the target-conditional `nospin` shim rather
// than `spin::Mutex` directly. On `wasm32-unknown-unknown` the shim
// is a `RefCell` that panics on re-entry instead of spinning on a
// non-atomic byte the single-thread runtime can never release.
use crate::nospin::Mutex;
use wasmcm_resources::InstanceOwner;

use crate::{ReentrancyKind, RuntimeError};

/// A runtime-scoped set of [`InstanceOwner`]s currently on the
/// call-export stack.
///
/// One instance of this exists per [`crate::Runtime`]; every
/// [`crate::RuntimeInstance`] the runtime produces holds an `Arc`
/// clone. See the module doc for what it enforces.
#[derive(Debug, Default, Clone)]
pub(crate) struct ReentrancyGuard {
    /// The set of currently-entered owners. `BTreeSet` (not `HashSet`)
    /// because the runtime is `#![no_std]` and `HashSet` is not in
    /// `alloc`. The set never grows past the call-stack depth so the
    /// asymptotic cost is negligible.
    active: Arc<Mutex<BTreeSet<InstanceOwner>>>,
}

impl ReentrancyGuard {
    /// Fresh empty guard.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Attempt to enter `owner`. On success returns an
    /// [`EntryTicket`] whose `Drop` releases the entry; on failure
    /// returns the ADR-015 [`RuntimeError::ReentryIntoInstance`] the
    /// caller propagates to its own caller.
    ///
    /// The `from` argument names the caller for diagnostic clarity —
    /// pass a static string identifying the callsite (e.g.
    /// `"call_export_core"`).
    pub(crate) fn try_enter(
        &self,
        owner: InstanceOwner,
        from: &'static str,
    ) -> Result<EntryTicket, RuntimeError> {
        let mut set = self.active.lock();
        if set.contains(&owner) {
            // `owner` is already on the runtime's call-stack set. Two
            // shapes both land here:
            //
            //   - Gap A (SameInstance): the set is exactly `{owner}` —
            //     a HostCallback fired from inside owner's own lift
            //     tried to re-enter owner directly.
            //   - Gap C (CrossInstanceNesting): the set holds `owner`
            //     plus at least one other instance — the offending
            //     re-entry sits inside some *other* instance's active
            //     frame (X → Y → callback-into-X).
            //
            // Distinguish so tests + diagnostics can pin the M7
            // composition case apart from the trivial one. Nested
            // delegate entries whose owner is fresh (not yet in the
            // set) are LEGAL (§3 row 12) and fall through to the insert
            // below.
            let kind = if set.len() == 1 {
                ReentrancyKind::SameInstance
            } else {
                ReentrancyKind::CrossInstanceNesting
            };
            return Err(RuntimeError::ReentryIntoInstance {
                instance: owner,
                kind,
                from,
            });
        }
        set.insert(owner);
        Ok(EntryTicket {
            active: Arc::clone(&self.active),
            owner,
        })
    }
}

/// RAII ticket for an active entry — releases the owner from the
/// active set on drop.
///
/// Deliberately no `Send`/`Sync` bounds beyond what the closed-over
/// [`Arc`]`<Mutex>` provides: dropping on a different thread than the
/// one that acquired is legal because the mutex protects the set.
///
/// Exposed as `pub` at the crate boundary (hidden from rustdoc) so
/// the ADR-015 test file can `try_enter` a ticket ahead of a
/// `call_export` invocation and observe the guard's rejection. Not
/// part of the stable API surface.
#[doc(hidden)]
#[derive(Debug)]
pub struct EntryTicket {
    active: Arc<Mutex<BTreeSet<InstanceOwner>>>,
    owner: InstanceOwner,
}

impl Drop for EntryTicket {
    fn drop(&mut self) {
        let mut set = self.active.lock();
        set.remove(&self.owner);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_different_owner_is_allowed() {
        let g = ReentrancyGuard::new();
        let outer = InstanceOwner::new(1);
        let nested = InstanceOwner::new(2);
        let _t1 = g.try_enter(outer, "test").expect("outer enters");
        let _t2 = g.try_enter(nested, "test").expect("nested enters");
    }

    #[test]
    fn re_entering_same_owner_rejected() {
        let g = ReentrancyGuard::new();
        let outer = InstanceOwner::new(7);
        let _t = g.try_enter(outer, "outer").expect("outer enters");
        let err = g.try_enter(outer, "callback").expect_err("re-entry rejected");
        match err {
            RuntimeError::ReentryIntoInstance { instance, kind, from } => {
                assert_eq!(instance, outer);
                assert_eq!(kind, ReentrancyKind::SameInstance);
                assert_eq!(from, "callback");
            }
            other => panic!("expected ReentryIntoInstance, got {other:?}"),
        }
    }

    #[test]
    fn ticket_drop_releases_entry() {
        let g = ReentrancyGuard::new();
        let owner = InstanceOwner::new(11);
        {
            let _t = g.try_enter(owner, "first").expect("enter");
        }
        // Second entry succeeds because the first ticket dropped.
        let _t2 = g.try_enter(owner, "second").expect("re-enter after drop");
    }

    /// Gap C — outer X delegates to nested Y whose export calls back
    /// through a HostCallback that closes over X. The callback body's
    /// attempt to re-enter X trips SameInstance against the outer's
    /// still-live entry.
    #[test]
    fn outer_nested_callback_into_outer_rejected() {
        let g = ReentrancyGuard::new();
        let outer = InstanceOwner::new(20);
        let nested = InstanceOwner::new(21);
        let _outer_t = g.try_enter(outer, "outer_call").expect("outer enters");
        let _nested_t = g.try_enter(nested, "delegate").expect("nested enters");
        // Callback body captured `outer` — its attempt to re-enter
        // outer must be rejected as cross-instance nesting.
        let err = g
            .try_enter(outer, "nested_callback")
            .expect_err("callback into outer rejected");
        match err {
            RuntimeError::ReentryIntoInstance { instance, kind, .. } => {
                assert_eq!(instance, outer);
                assert_eq!(kind, ReentrancyKind::CrossInstanceNesting);
            }
            other => panic!("expected ReentryIntoInstance, got {other:?}"),
        }
    }
}
