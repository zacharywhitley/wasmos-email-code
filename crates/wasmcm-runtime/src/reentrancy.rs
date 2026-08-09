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
//!
//! # D-009 pre-empt call class
//!
//! `elena-wasm` D-009 introduces a `cancel-*` prefixed call class
//! that MUST bypass the MAY_ENTER guard so a `cancel-command`
//! reentry can unblock a still-executing `command()` on the same
//! instance. [`PreemptClass::Preempt`] is passed to
//! [`ReentrancyGuard::try_enter`] at the call site; the guard skips
//! the `contains` check for those and records the bypass in
//! [`ReentrancyGuard::bypass_count`] so tests + operators can
//! observe. Non-preempt calls still trip the classic Gap-A / Gap-C
//! rejection.

use alloc::collections::BTreeSet;
use alloc::sync::Arc;

// Wall 26: route through the target-conditional `nospin` shim rather
// than `spin::Mutex` directly. On `wasm32-unknown-unknown` the shim
// is a `RefCell` that panics on re-entry instead of spinning on a
// non-atomic byte the single-thread runtime can never release.
use crate::nospin::Mutex;
use wasmcm_resources::InstanceOwner;

use crate::{ReentrancyKind, RuntimeError};

/// D-009 pre-empt call class. Classifies a `try_enter` attempt as
/// either the default MAY_ENTER-guarded [`Self::Normal`] or a
/// [`Self::Preempt`] call that bypasses the guard so a `cancel-*`
/// reentry can reach the still-executing outer call's instance.
///
/// The classification is a pure function of the export name — see
/// [`Self::for_export_name`]. Prefix matching is byte-exact, so a
/// mis-spelled preempt method (`cancelfoo` — no hyphen; `Cancel-foo`
/// — wrong case) stays [`Self::Normal`] and behaves like any other
/// re-entry: it trips the guard rather than silently getting preempt
/// semantics. That is the "verifiable at boot" property D-009 §"the
/// wasm-cm change that would unblock full cancel" refers to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreemptClass {
    /// The default. `try_enter` enforces the classic Gap-A / Gap-C
    /// rejection when the target owner is already active.
    Normal,
    /// Pre-empt call — bypasses the guard even when the target owner
    /// is already active. Reserved for `cancel-*` prefixed export
    /// names per D-009's prefix-only shape (no WIT attribute needed).
    Preempt,
}

impl PreemptClass {
    /// Classify an export name. Returns [`Self::Preempt`] iff the
    /// export's *unqualified method segment* begins with the exact
    /// byte prefix `"cancel-"`.
    ///
    /// Real WIT dispatch names arrive here in canonical wit-bindgen
    /// shape — e.g.
    /// `wasmos:ui/reactive-view@0.1.0#[method]view-session.cancel-command`
    /// (interface identifier + `#[method]` marker + resource + `.` +
    /// method name). A naive `name.starts_with("cancel-")` never fires
    /// for real method exports, so the classifier walks past every
    /// well-known WIT prefix boundary — `#[method]`, `#[static]`,
    /// `#[constructor]`, and the last `.` after a resource — and
    /// checks the tail. That matches D-009's intent (any WIT method
    /// whose *method name* is `cancel-*`) while still accepting the
    /// bare-name form (`"cancel-command"`) used by tests and non-WIT
    /// exports.
    ///
    /// Consumed by [`crate::RuntimeInstance::call_export`] and
    /// [`crate::RuntimeInstance::call_export_no_auto_post_return`] at
    /// dispatch time, and by
    /// [`crate::RuntimeInstance::preempt_export_names`] to compute the
    /// boot-time preempt export list from the guest's declared
    /// exports.
    #[must_use]
    pub fn for_export_name(name: &str) -> Self {
        if Self::method_tail(name).starts_with("cancel-") {
            Self::Preempt
        } else {
            Self::Normal
        }
    }

    /// Strip the WIT interface + resource prefixes from an export
    /// name, returning the trailing method segment. Idempotent on
    /// already-bare names (returns the input unchanged) and byte-safe
    /// on any UTF-8 string (splits on ASCII markers only).
    ///
    /// Returns an empty string for `#[constructor]…` forms: a
    /// constructor call creates a resource, not a method invocation,
    /// so it can never be a cancel regardless of the resource name.
    fn method_tail(name: &str) -> &str {
        // First skip past the interface identifier (everything up to
        // and including the last `#`). WIT dispatch names put the
        // interface before `#[method]` / `#[static]` / `#[constructor]`
        // markers; the interface itself may contain `-`, `:`, `/`, `@`
        // but none of those trip a false positive on `cancel-` so long
        // as we only look at the tail.
        let after_hash = name.rsplit('#').next().unwrap_or(name);
        // Constructors are not method calls — never preempt.
        if after_hash.starts_with("[constructor]") {
            return "";
        }
        // Strip the `[method]` / `[static]` marker if present.
        let after_marker = after_hash
            .strip_prefix("[method]")
            .or_else(|| after_hash.strip_prefix("[static]"))
            .unwrap_or(after_hash);
        // Finally, if a resource name is present as `Resource.method`,
        // take the method half. Resource names cannot themselves
        // contain `.` per the Component Model spec, so the last `.`
        // is unambiguous.
        after_marker.rsplit('.').next().unwrap_or(after_marker)
    }
}

/// Interior state of the guard — the active-owner set + the D-009
/// bypass counter, protected together by a single [`Mutex`] so a
/// `try_enter` is one lock acquisition.
#[derive(Debug, Default)]
struct GuardState {
    /// The set of currently-entered owners. `BTreeSet` (not `HashSet`)
    /// because the runtime is `#![no_std]` and `HashSet` is not in
    /// `alloc`. The set never grows past the call-stack depth so the
    /// asymptotic cost is negligible.
    active: BTreeSet<InstanceOwner>,
    /// D-009 audit counter: how many `try_enter` calls with
    /// [`PreemptClass::Preempt`] observed the target owner already
    /// active and bypassed the guard. Monotonic; never reset.
    /// Exposed via [`ReentrancyGuard::bypass_count`] and surfaced on
    /// [`crate::RuntimeInstance::preempt_bypass_count`].
    bypass_count: usize,
}

/// A runtime-scoped set of [`InstanceOwner`]s currently on the
/// call-export stack, plus the D-009 bypass counter.
///
/// One instance of this exists per [`crate::Runtime`]; every
/// [`crate::RuntimeInstance`] the runtime produces holds an `Arc`
/// clone. See the module doc for what it enforces.
#[derive(Debug, Default, Clone)]
pub(crate) struct ReentrancyGuard {
    inner: Arc<Mutex<GuardState>>,
}

impl ReentrancyGuard {
    /// Fresh empty guard.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Attempt to enter `owner` with the given [`PreemptClass`]. On
    /// success returns an [`EntryTicket`] whose `Drop` releases the
    /// entry; on failure returns the ADR-015
    /// [`RuntimeError::ReentryIntoInstance`] the caller propagates to
    /// its own caller.
    ///
    /// The `from` argument names the caller for diagnostic clarity —
    /// pass a static string identifying the callsite (e.g.
    /// `"call_export_core"`).
    ///
    /// # Pre-empt semantics
    ///
    /// When `class == PreemptClass::Preempt` and the target owner is
    /// already active, the `contains` check is skipped — the entry
    /// succeeds. The returned ticket carries `bypassed() == true` and
    /// the guard's [`Self::bypass_count`] is bumped. Because
    /// [`BTreeSet`] is a set, not a multiset, the bypass path does
    /// NOT insert a duplicate; the outer's still-live entry stays as
    /// the sole record of `owner`'s presence, and the preempt
    /// ticket's `Drop` intentionally leaves it in place. That way a
    /// preempt-inside-preempt sees the outer still on the stack (for
    /// audit) and does not accidentally strip it on early return.
    pub(crate) fn try_enter(
        &self,
        owner: InstanceOwner,
        from: &'static str,
        class: PreemptClass,
    ) -> Result<EntryTicket, RuntimeError> {
        let mut state = self.inner.lock();
        if state.active.contains(&owner) {
            match class {
                PreemptClass::Normal => {
                    // `owner` is already on the runtime's call-stack
                    // set. Two shapes both land here:
                    //
                    //   - Gap A (SameInstance): the set is exactly
                    //     `{owner}` — a HostCallback fired from
                    //     inside owner's own lift tried to re-enter
                    //     owner directly.
                    //   - Gap C (CrossInstanceNesting): the set holds
                    //     `owner` plus at least one other instance —
                    //     the offending re-entry sits inside some
                    //     *other* instance's active frame
                    //     (X → Y → callback-into-X).
                    //
                    // Distinguish so tests + diagnostics can pin the
                    // M7 composition case apart from the trivial one.
                    // Nested delegate entries whose owner is fresh
                    // (not yet in the set) are LEGAL (§3 row 12) and
                    // fall through to the insert below.
                    let kind = if state.active.len() == 1 {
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
                PreemptClass::Preempt => {
                    // D-009: the outer's entry stays live in the set
                    // (see the doc above for why we don't insert a
                    // duplicate). Record the bypass for audit and
                    // hand out a ticket that will NOT strip the
                    // outer's active bit on drop.
                    state.bypass_count = state.bypass_count.saturating_add(1);
                    return Ok(EntryTicket {
                        inner: Arc::clone(&self.inner),
                        owner,
                        inserted: false,
                        bypassed: true,
                    });
                }
            }
        }
        state.active.insert(owner);
        Ok(EntryTicket {
            inner: Arc::clone(&self.inner),
            owner,
            inserted: true,
            bypassed: false,
        })
    }

    /// D-009 audit accessor. Monotonic count of preempt-class
    /// entries that bypassed the guard since this runtime was
    /// created. Surfaced on
    /// [`crate::RuntimeInstance::preempt_bypass_count`] so operators
    /// + tests can observe whether the `cancel-*` fast path fired.
    pub(crate) fn bypass_count(&self) -> usize {
        self.inner.lock().bypass_count
    }

    /// Trap-recovery: force-remove `owner` from the active set.
    ///
    /// The RAII [`EntryTicket`] normally releases its owner on scope
    /// exit. On the `wasm32-unknown-unknown` guest target a wasm trap
    /// or a Rust panic (both lower to `unreachable`) unwinds the wasm
    /// stack WITHOUT running Rust destructors, so a
    /// `call_export` interrupted by such a trap leaves `owner` in
    /// `active` forever. Every subsequent `try_enter` for that owner
    /// then returns [`RuntimeError::ReentryIntoInstance`] even though
    /// no live Rust frame holds the entry.
    ///
    /// A recovery caller (typically a JS-side `try/catch` sitting on
    /// the outermost promising-wrapped export call) invokes this after
    /// observing a hard trap to clear the stale entry so the next call
    /// can proceed. Returns `true` iff an entry was actually removed —
    /// useful for tests that want to assert the recovery hit.
    ///
    /// # When NOT to call this
    ///
    /// Never call this while a legitimate `call_export` is JSPI-parked
    /// on the wasm stack — the parked frame still holds the ticket
    /// logically and its eventual resume + drop is what should release
    /// the entry. Recovery callers can rely on JS-side try/catch to
    /// distinguish: a rejected promise means the wasm stack unwound
    /// (trap / abort — safe to recover), a resolved promise means the
    /// parked frame returned normally (nothing to recover).
    pub fn force_release_stale(&self, owner: InstanceOwner) -> bool {
        self.inner.lock().active.remove(&owner)
    }

    /// Trap-recovery: clear EVERY active entry.
    ///
    /// Complements [`Self::force_release_stale`] for the case where a
    /// deep trap unwound not just one instance's ticket but multiple —
    /// e.g. an outer→delegate→callback-into-outer chain that entered
    /// three owners, then all three tickets leaked when the innermost
    /// call trapped. The single-owner recovery is insufficient because
    /// the caller doesn't necessarily know which owners are stale.
    ///
    /// Returns the number of owners cleared.
    ///
    /// # When NOT to call this
    ///
    /// See [`Self::force_release_stale`]. Same discipline: only after
    /// the outer promising-wrapped call visibly rejected. If any
    /// legitimate `call_export` is still JSPI-parked, do not call this
    /// — it will clear that owner's live entry and let the resumed
    /// frame violate its own MAY_ENTER contract silently.
    pub fn force_release_all_stale(&self) -> usize {
        let mut state = self.inner.lock();
        let n = state.active.len();
        state.active.clear();
        n
    }

    /// Test-only accessor: how many owners are currently active. The
    /// D-009 tests use this to confirm a preempt call did not leak an
    /// entry after return. Not part of the stable API — kept
    /// `pub(crate)` so the reentrancy_invariants integration test can
    /// reach it via a thin runtime shim.
    #[cfg(test)]
    pub(crate) fn active_len(&self) -> usize {
        self.inner.lock().active.len()
    }
}

/// RAII ticket for an active entry — releases the owner from the
/// active set on drop iff this ticket is the one that inserted it.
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
    inner: Arc<Mutex<GuardState>>,
    owner: InstanceOwner,
    /// Whether this ticket is the one that inserted `owner` into the
    /// active set. Preempt bypass tickets set this `false` — their
    /// `Drop` is a no-op because the outer's ticket still owns the
    /// entry.
    inserted: bool,
    /// D-009 audit bit. `true` iff this ticket was produced by a
    /// [`PreemptClass::Preempt`] entry that bypassed the guard's
    /// contains check. Exposed via [`Self::bypassed`].
    bypassed: bool,
}

impl EntryTicket {
    /// Whether the entry that produced this ticket bypassed the
    /// MAY_ENTER guard because it was classified
    /// [`PreemptClass::Preempt`] against an already-active owner.
    ///
    /// Tests + operators observe bypasses via this accessor and via
    /// [`ReentrancyGuard::bypass_count`] (surfaced on
    /// [`crate::RuntimeInstance::preempt_bypass_count`]).
    #[must_use]
    pub fn bypassed(&self) -> bool {
        self.bypassed
    }
}

impl Drop for EntryTicket {
    fn drop(&mut self) {
        if self.inserted {
            let mut state = self.inner.lock();
            state.active.remove(&self.owner);
        }
        // Preempt bypass: `inserted == false`. The outer's ticket
        // still owns the entry — leave it alone so the outer's own
        // Drop can strip it in the correct scope.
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
        let _t1 = g
            .try_enter(outer, "test", PreemptClass::Normal)
            .expect("outer enters");
        let _t2 = g
            .try_enter(nested, "test", PreemptClass::Normal)
            .expect("nested enters");
    }

    #[test]
    fn re_entering_same_owner_rejected() {
        let g = ReentrancyGuard::new();
        let outer = InstanceOwner::new(7);
        let _t = g
            .try_enter(outer, "outer", PreemptClass::Normal)
            .expect("outer enters");
        let err = g
            .try_enter(outer, "callback", PreemptClass::Normal)
            .expect_err("re-entry rejected");
        match err {
            RuntimeError::ReentryIntoInstance {
                instance,
                kind,
                from,
            } => {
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
            let _t = g
                .try_enter(owner, "first", PreemptClass::Normal)
                .expect("enter");
        }
        // Second entry succeeds because the first ticket dropped.
        let _t2 = g
            .try_enter(owner, "second", PreemptClass::Normal)
            .expect("re-enter after drop");
    }

    /// Simulates the wasm-trap / Rust-panic case where an
    /// [`EntryTicket`] is created but its `Drop` never fires (wasm
    /// stack unwinds on trap without running Rust destructors).
    /// `force_release_stale` clears the leaked entry so the next
    /// `try_enter` succeeds.
    #[test]
    fn force_release_stale_recovers_from_leaked_ticket() {
        let g = ReentrancyGuard::new();
        let owner = InstanceOwner::new(42);
        // Simulate a leak: enter, then mem::forget the ticket so Drop
        // never runs (this is what a wasm trap would do to the RAII
        // guard on the guest's stack).
        let t = g
            .try_enter(owner, "outer", PreemptClass::Normal)
            .expect("outer enters");
        core::mem::forget(t);
        assert_eq!(g.active_len(), 1, "leaked entry present");
        // Without recovery, the next entry is rejected as reentry.
        let err = g
            .try_enter(owner, "next", PreemptClass::Normal)
            .expect_err("stale entry rejects next try_enter");
        assert!(matches!(err, RuntimeError::ReentryIntoInstance { .. }));
        // Recovery clears the stale entry.
        assert!(g.force_release_stale(owner), "removed leaked entry");
        assert_eq!(g.active_len(), 0);
        // And now the next entry succeeds.
        let _t2 = g
            .try_enter(owner, "recovered", PreemptClass::Normal)
            .expect("recovers after force_release_stale");
    }

    /// Deep-trap recovery: multiple owners were entered before the
    /// trap and all their tickets leaked. `force_release_all_stale`
    /// clears everything in one call.
    #[test]
    fn force_release_all_stale_clears_deep_leak() {
        let g = ReentrancyGuard::new();
        // Simulate an outer→delegate→nested chain where all three
        // tickets leaked.
        for id in [10, 11, 12] {
            let t = g
                .try_enter(InstanceOwner::new(id), "leak", PreemptClass::Normal)
                .expect("enters");
            core::mem::forget(t);
        }
        assert_eq!(g.active_len(), 3, "all three entries leaked");
        assert_eq!(g.force_release_all_stale(), 3, "cleared count matches");
        assert_eq!(g.active_len(), 0);
        // Post-recovery, fresh entries succeed.
        for id in [10, 11, 12] {
            let _t = g
                .try_enter(InstanceOwner::new(id), "recovered", PreemptClass::Normal)
                .expect("recovers");
        }
    }

    /// `force_release_all_stale` on an already-empty guard returns 0
    /// and leaves it clean — safe to call unconditionally at
    /// recovery time.
    #[test]
    fn force_release_all_stale_is_noop_on_empty_guard() {
        let g = ReentrancyGuard::new();
        assert_eq!(g.force_release_all_stale(), 0);
        assert_eq!(g.active_len(), 0);
    }

    /// `force_release_stale` on an owner that is not present returns
    /// false and does not affect other entries.
    #[test]
    fn force_release_stale_is_noop_on_missing_owner() {
        let g = ReentrancyGuard::new();
        let held = InstanceOwner::new(1);
        let other = InstanceOwner::new(2);
        let _t = g
            .try_enter(held, "held", PreemptClass::Normal)
            .expect("held enters");
        assert!(!g.force_release_stale(other), "no entry to remove");
        assert_eq!(g.active_len(), 1, "unrelated entry untouched");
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
        let _outer_t = g
            .try_enter(outer, "outer_call", PreemptClass::Normal)
            .expect("outer enters");
        let _nested_t = g
            .try_enter(nested, "delegate", PreemptClass::Normal)
            .expect("nested enters");
        // Callback body captured `outer` — its attempt to re-enter
        // outer must be rejected as cross-instance nesting.
        let err = g
            .try_enter(outer, "nested_callback", PreemptClass::Normal)
            .expect_err("callback into outer rejected");
        match err {
            RuntimeError::ReentryIntoInstance {
                instance, kind, ..
            } => {
                assert_eq!(instance, outer);
                assert_eq!(kind, ReentrancyKind::CrossInstanceNesting);
            }
            other => panic!("expected ReentryIntoInstance, got {other:?}"),
        }
    }

    // -----------------------------------------------------------------
    // D-009 — pre-empt call class. See module doc + decisions.md#d-009.
    // -----------------------------------------------------------------

    #[test]
    fn preempt_class_recognises_cancel_prefix() {
        assert_eq!(
            PreemptClass::for_export_name("cancel-command"),
            PreemptClass::Preempt
        );
        assert_eq!(
            PreemptClass::for_export_name("cancel-"),
            PreemptClass::Preempt
        );
        assert_eq!(
            PreemptClass::for_export_name("cancel-something-nested"),
            PreemptClass::Preempt
        );
    }

    #[test]
    fn preempt_class_rejects_mis_spelled_prefix() {
        // Missing hyphen: not a preempt method.
        assert_eq!(
            PreemptClass::for_export_name("cancelcommand"),
            PreemptClass::Normal
        );
        // Wrong case: byte-exact match required.
        assert_eq!(
            PreemptClass::for_export_name("Cancel-command"),
            PreemptClass::Normal
        );
        // Prefix, not substring.
        assert_eq!(
            PreemptClass::for_export_name("foo-cancel-x"),
            PreemptClass::Normal
        );
        // The bare `cancel` word (no `-` suffix) is not preempt.
        assert_eq!(
            PreemptClass::for_export_name("cancel"),
            PreemptClass::Normal
        );
        assert_eq!(PreemptClass::for_export_name(""), PreemptClass::Normal);
    }

    #[test]
    fn preempt_class_recognises_wit_method_dispatch_shape() {
        // Canonical wit-bindgen dispatch shape: interface + `#[method]`
        // + resource + `.` + method-name. This is what actually
        // arrives at RuntimeInstance::call_export for a WIT method.
        assert_eq!(
            PreemptClass::for_export_name(
                "wasmos:ui/reactive-view@0.1.0#[method]view-session.cancel-command"
            ),
            PreemptClass::Preempt
        );
        // Static method form: `#[static]` marker.
        assert_eq!(
            PreemptClass::for_export_name("pkg:iface#[static]Res.cancel-all"),
            PreemptClass::Preempt
        );
        // Constructor form (nonsensical for cancel, but the parser
        // shouldn't get confused).
        assert_eq!(
            PreemptClass::for_export_name("pkg:iface#[constructor]cancel-foo"),
            PreemptClass::Normal
        );
        // Non-cancel WIT method must not accidentally classify as
        // preempt.
        assert_eq!(
            PreemptClass::for_export_name(
                "wasmos:ui/reactive-view@0.1.0#[method]view-session.command"
            ),
            PreemptClass::Normal
        );
        assert_eq!(
            PreemptClass::for_export_name(
                "wasmos:ui/reactive-view@0.1.0#[method]view-session.mount"
            ),
            PreemptClass::Normal
        );
        // A WIT method whose resource name coincidentally starts with
        // `cancel-` must not fire.
        assert_eq!(
            PreemptClass::for_export_name("pkg:iface#[method]cancel-tokens.get"),
            PreemptClass::Normal
        );
    }

    /// D-009: a preempt call must bypass the guard even when the
    /// target owner is already active. Both entries succeed and the
    /// bypass is visible on the ticket + on the guard's audit
    /// counter.
    #[test]
    fn preempt_bypasses_same_instance() {
        let g = ReentrancyGuard::new();
        let owner = InstanceOwner::new(30);
        let outer = g
            .try_enter(owner, "outer_command", PreemptClass::Normal)
            .expect("outer enters");
        assert!(!outer.bypassed());
        assert_eq!(g.bypass_count(), 0);

        let preempt = g
            .try_enter(owner, "cancel-command", PreemptClass::Preempt)
            .expect("preempt bypasses guard");
        assert!(preempt.bypassed(), "preempt ticket flags the bypass");
        assert_eq!(
            g.bypass_count(),
            1,
            "audit counter records the bypass"
        );
        assert_eq!(
            g.active_len(),
            1,
            "preempt bypass does not double-insert owner"
        );
    }

    /// D-009: after the preempt ticket drops, the outer's active
    /// entry MUST remain — the preempt bypass never owned it, so its
    /// Drop is a no-op.
    #[test]
    fn preempt_ticket_drop_leaves_outer_active() {
        let g = ReentrancyGuard::new();
        let owner = InstanceOwner::new(31);
        let _outer = g
            .try_enter(owner, "outer_command", PreemptClass::Normal)
            .expect("outer enters");
        {
            let _preempt = g
                .try_enter(owner, "cancel-command", PreemptClass::Preempt)
                .expect("preempt bypasses guard");
        }
        assert_eq!(
            g.active_len(),
            1,
            "outer's entry MUST NOT be stripped by the preempt drop"
        );

        // A second Normal entry into the same owner must still be
        // rejected — the outer is still on the stack.
        let err = g
            .try_enter(owner, "callback", PreemptClass::Normal)
            .expect_err("normal re-entry still rejected after preempt drop");
        assert!(matches!(err, RuntimeError::ReentryIntoInstance { .. }));
    }

    /// D-009: after BOTH the preempt and the outer ticket drop, the
    /// guard's set is empty — no leaked entry from either arm.
    #[test]
    fn preempt_then_outer_drop_clears_set() {
        let g = ReentrancyGuard::new();
        let owner = InstanceOwner::new(32);
        {
            let _outer = g
                .try_enter(owner, "outer_command", PreemptClass::Normal)
                .expect("outer enters");
            let _preempt = g
                .try_enter(owner, "cancel-command", PreemptClass::Preempt)
                .expect("preempt bypasses guard");
        }
        assert_eq!(g.active_len(), 0);
        // Bypass counter is monotonic — it stays bumped.
        assert_eq!(g.bypass_count(), 1);
    }

    /// D-009 regression: a Preempt call into a *fresh* owner behaves
    /// exactly like Normal — the set gains the entry and Drop
    /// releases it. This pins that the bypass path only triggers on
    /// the already-active case; a first-touch preempt is not a
    /// no-op.
    #[test]
    fn preempt_fresh_owner_inserts_and_releases() {
        let g = ReentrancyGuard::new();
        let owner = InstanceOwner::new(33);
        {
            let t = g
                .try_enter(owner, "cancel-command", PreemptClass::Preempt)
                .expect("fresh preempt enters");
            assert!(
                !t.bypassed(),
                "fresh preempt did not bypass — owner was not active"
            );
            assert_eq!(g.active_len(), 1);
        }
        assert_eq!(g.active_len(), 0);
        assert_eq!(g.bypass_count(), 0);
    }
}
