//! Wasmtime host implementations of the ADR-0018 runtime-attested
//! per-invocation surfaces:
//!
//! - `wasmos:host/invocation-context@0.1.0` — `current()` returns
//!   the `(producer, invocation-id, capability-id)` block the
//!   runtime bound before invoking the current guest export.
//! - `wasmos:host/audit-scope@0.1.0` — `current-stream-id()`
//!   returns the ADR-0016 `{tenant}:audit:{component-id}` stream
//!   the calling guest's audit records should target. Format
//!   matches [`crate::audit_boot::stream_id`] so records sealed via
//!   the wasm-guest path (through `wasmos-audit-provider`) land in
//!   comparable streams to records sealed via the native
//!   `SecureLogSink` path.
//!
//! # Load-bearing invariants (ADR-0018 §Consequences)
//!
//! - **Host is single source of truth.** Both `current()` and
//!   `current-stream-id()` read straight from
//!   [`HostState::invocation_scope`]; the guest cannot influence
//!   what comes back.
//! - **Per-call stability.** The runtime binds
//!   [`HostState::invocation_scope`] once before the guest export
//!   call and does not mutate it mid-call, so a guest that calls
//!   `current()` repeatedly during one invocation observes the
//!   same `invocation-id`.
//! - **Empty-value fallback.** When no scope is bound (boot path,
//!   test harness, embedder that hasn't wired the ambient binding
//!   yet), `current()` returns empty strings + `None` for
//!   `capability-id`, and `current-stream-id()` returns the empty
//!   string. `wasmos-audit-provider`'s v0.1 provider treats those
//!   as diagnostic signals and applies its documented fallback
//!   (mint a fresh v4 UUID for `invocation-id`, use
//!   `"default:audit:wasm-guest"` as the placeholder stream-id).
//!   Empty is strictly better than lying — leaking the previous
//!   call's identity would be silently attributable to the wrong
//!   principal.
//! - **Clear on return.** The runtime that binds
//!   [`HostState::invocation_scope`] MUST clear it after the
//!   guest export returns — even on error / panic — to avoid
//!   leaking previous-call state into the next call. See
//!   [`InvocationScopeGuard`] for the RAII helper that makes
//!   this unconditional; a manual `bind`/`clear` two-arm shape
//!   works too but is easier to get wrong.
//!
//! # Bind site (parked-but-ready)
//!
//! No production runtime path in `wasmos-runtime` today invokes a
//! wasm-guest export that transitively imports these interfaces —
//! `wasmos-audit-provider` is the reference consumer, and its
//! composition landing site (a service graph that plugs the
//! provider into an audit-emitting guest and asks the runtime to
//! invoke it) hasn't landed yet. The linker registration this
//! module vends is wired into
//! [`crate::add_all_to_linker`](super::add_all_to_linker) so any
//! future embedder that composes such a guest resolves the
//! imports cleanly; the *ambient binding* fires the moment a
//! runtime consumer wraps a guest call with
//! [`InvocationScopeGuard::install`] or an equivalent
//! bind/clear pair.
//!
//! The unit tests in this module exercise the binding through
//! the `Host` trait directly (rather than through a live wasm
//! guest) so the clear-on-panic invariant is testable without a
//! full wasm harness.

use wasmtime::component::Linker;

use crate::{HostData, HostState};

wasmtime::component::bindgen!({
    inline: r#"
        package wasmos:host-invocation-bindings@0.1.0;
        world host-invocation {
            import wasmos:host/invocation-context@0.1.0;
            import wasmos:host/audit-scope@0.1.0;
        }
    "#,
    path: "wit",
});

pub use wasmos::host::audit_scope as audit_scope_wit;
pub use wasmos::host::invocation_context as invocation_context_wit;

/// The runtime-attested identity block the host binds for one
/// wasm-guest invocation. Mirrors the ADR-0018 WIT `context`
/// record + carries the ADR-0016 `stream-id` used by the sibling
/// `audit-scope` interface (kept together in one struct because
/// the runtime derives both at the same invocation boundary).
///
/// See the module docs for the load-bearing invariants that
/// govern how this value is set and cleared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvocationScope {
    /// Calling component's identity as the host knows it —
    /// stamped onto ADR-0016 records via `context.producer`.
    /// Non-empty when the caller is an identifiable component;
    /// may be empty on the boot path before a component identity
    /// is bound.
    pub producer: String,
    /// Per-call correlation id. Format is a runtime decision
    /// (v4 UUID, v7 UUID, tokio task id, hex random, …); the
    /// guest treats it as opaque. Non-empty for every call the
    /// host services after ambient state is set.
    pub invocation_id: String,
    /// Grant id when the invocation was reached through an
    /// ADR-0011 scoped capability grant; `None` otherwise. Do
    /// NOT fabricate a value — `None` is the honest signal
    /// verifiers dispatch on.
    pub capability_id: Option<String>,
    /// ADR-0016 stream identifier the calling guest's audit
    /// records should target — `"{tenant}:audit:{component-id}"`
    /// computed via [`crate::audit_boot::stream_id`] for parity
    /// with native `SecureLogSink` construction. Kept alongside
    /// the identity block so the runtime resolves both from the
    /// same tenant + component-id inputs at the same site.
    pub stream_id: String,
}

impl InvocationScope {
    /// Build a scope block. All strings owned so the value can
    /// outlive whatever the runtime derived it from.
    #[must_use]
    pub fn new(
        producer: impl Into<String>,
        invocation_id: impl Into<String>,
        capability_id: Option<String>,
        stream_id: impl Into<String>,
    ) -> Self {
        Self {
            producer: producer.into(),
            invocation_id: invocation_id.into(),
            capability_id,
            stream_id: stream_id.into(),
        }
    }
}

impl HostState {
    /// Bind an ambient invocation scope. Callers that use the
    /// [`InvocationScopeGuard::install`] RAII helper do not need
    /// to invoke this directly; it is public so an embedder with
    /// borrow-check shapes that don't fit the guard (e.g. holding
    /// `&mut Store` past a helper's lifetime) can drive the
    /// bind/clear pair manually. See the module docs for the
    /// clear-on-return obligation.
    pub fn bind_invocation_scope(&mut self, scope: InvocationScope) {
        self.invocation_scope = Some(scope);
    }

    /// Clear the ambient invocation scope. Idempotent; safe to
    /// call when no scope is bound (returns `None`). Callers
    /// that used [`InvocationScopeGuard::install`] must NOT also
    /// call this — the guard's `Drop` handles it.
    pub fn clear_invocation_scope(&mut self) -> Option<InvocationScope> {
        self.invocation_scope.take()
    }

    /// Read the currently-bound invocation scope, if any.
    #[must_use]
    pub fn invocation_scope(&self) -> Option<&InvocationScope> {
        self.invocation_scope.as_ref()
    }
}

/// RAII guard that binds an [`InvocationScope`] on construction
/// and unconditionally clears it on `Drop` — the ADR-0018 §Runtime
/// obligation "MUST clear even on error / panic" invariant.
///
/// Usage — wrap any guest export invocation:
///
/// ```ignore
/// use wasmos_runtime::host_invocation::{InvocationScope, InvocationScopeGuard};
///
/// let scope = InvocationScope::new(
///     "wasmos.example",
///     "01HXYZ...",     // invocation-id (ULID / UUID / whatever the runtime mints)
///     None,             // capability-id (ADR-0011 grant id, or None)
///     "default:audit:wasmos.example", // stream-id
/// );
/// let _guard = InvocationScopeGuard::install(store.data_mut(), scope);
/// let result = guest_export.call_async(&mut store, args).await;
/// // _guard drops here — invocation_scope is cleared on the way out,
/// // including on error / panic paths, so the next invocation
/// // observes empty scope rather than leaked previous-call state.
/// ```
///
/// Borrow-check note: the guard holds a `&mut HostState`. If the
/// call chain needs to reborrow `HostState` while the guard is
/// live, use the explicit bind/clear pair (via
/// [`HostState::bind_invocation_scope`] +
/// [`HostState::clear_invocation_scope`] in a
/// `let result = ...; state.clear_invocation_scope(); result`
/// shape wrapped in `std::panic::catch_unwind` if panic safety
/// is required).
pub struct InvocationScopeGuard<'a> {
    state: &'a mut HostState,
}

impl<'a> InvocationScopeGuard<'a> {
    /// Bind `scope` onto `state` and return a guard whose `Drop`
    /// clears it. The previous scope (if any) is silently
    /// overwritten — nested invocations are not supported at
    /// v0.1 (a v0.2 change would stack scopes on a `Vec`).
    #[must_use]
    pub fn install(state: &'a mut HostState, scope: InvocationScope) -> Self {
        state.bind_invocation_scope(scope);
        Self { state }
    }

    /// Peek at the ambient scope through the guard, e.g. for a
    /// test that wants to assert what was bound without going
    /// back through `state`.
    #[must_use]
    pub fn scope(&self) -> Option<&InvocationScope> {
        self.state.invocation_scope()
    }
}

impl Drop for InvocationScopeGuard<'_> {
    fn drop(&mut self) {
        // Unconditional — ADR-0018 §Runtime obligation:
        // leaking previous-call state into the next call is
        // strictly worse than empty. This runs on the panic
        // unwind path too because `Drop` runs on unwinding
        // frames (unless the panic aborts, in which case the
        // whole process is gone and the invariant is
        // trivially satisfied).
        self.state.invocation_scope = None;
    }
}

// -----------------------------------------------------------------
// wasmos:host/invocation-context — Host trait impl.
// -----------------------------------------------------------------

impl invocation_context_wit::Host for HostState {
    fn current(&mut self) -> invocation_context_wit::Context {
        match &self.invocation_scope {
            Some(scope) => invocation_context_wit::Context {
                producer: scope.producer.clone(),
                invocation_id: scope.invocation_id.clone(),
                capability_id: scope.capability_id.clone(),
            },
            // Empty-value fallback — see module doc.
            // `wasmos-audit-provider` mints its own fresh v4
            // UUID when it observes an empty invocation-id,
            // rather than sealing the empty string.
            None => invocation_context_wit::Context {
                producer: String::new(),
                invocation_id: String::new(),
                capability_id: None,
            },
        }
    }
}

// -----------------------------------------------------------------
// wasmos:host/audit-scope — Host trait impl.
// -----------------------------------------------------------------

impl audit_scope_wit::Host for HostState {
    fn current_stream_id(&mut self) -> String {
        match &self.invocation_scope {
            Some(scope) => scope.stream_id.clone(),
            // Empty fallback — provider treats as "diagnostic"
            // and applies its `default:audit:wasm-guest`
            // placeholder rather than sealing an empty
            // stream-id.
            None => String::new(),
        }
    }
}

// -----------------------------------------------------------------
// Linker registration.
// -----------------------------------------------------------------

/// Register both `wasmos:host/invocation-context@0.1.0` and
/// `wasmos:host/audit-scope@0.1.0` on `linker`. Matches the shape
/// of [`crate::host_kv::add_to_linker`] — one function that wires
/// both sibling interfaces in one call, because a guest that
/// imports one almost always imports the other (the reference
/// consumer, `wasmos-audit-provider`, imports both).
///
/// # Errors
/// Any wasmtime linker error surfaced by the two individual
/// `add_to_linker` calls (usually a duplicate registration).
pub fn add_to_linker<T: Send + 'static>(
    linker: &mut Linker<T>,
    getter: fn(&mut T) -> &mut HostState,
) -> wasmtime::Result<()> {
    invocation_context_wit::add_to_linker::<T, HostData>(linker, getter)?;
    audit_scope_wit::add_to_linker::<T, HostData>(linker, getter)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // -----------------------------------------------------------------
    // Direct Host-trait unit tests.
    //
    // These exercise `current()` / `current-stream-id()` against
    // `HostState` directly rather than through a live wasm guest,
    // so the clear-on-return invariant is testable without
    // spinning up a wasmtime component. The bind-site is
    // "parked-but-ready" (see module doc §Bind site) so a real
    // wasm-guest integration test would exercise the
    // `add_to_linker` wiring itself, not the bind semantics — the
    // native side does that here.
    // -----------------------------------------------------------------

    fn scope() -> InvocationScope {
        InvocationScope::new(
            "wasmos.example",
            "01HXABCDEFGHJKMNPQRSTVWXYZ",
            Some("grant:0xdeadbeef".to_string()),
            "default:audit:wasmos.example",
        )
    }

    #[test]
    fn current_returns_empty_defaults_when_no_scope_bound() {
        let mut state = HostState::new();
        assert!(state.invocation_scope().is_none());

        let ctx = <HostState as invocation_context_wit::Host>::current(&mut state);
        assert_eq!(ctx.producer, "", "producer must be empty when unbound");
        assert_eq!(ctx.invocation_id, "", "invocation-id must be empty when unbound");
        assert!(ctx.capability_id.is_none(), "capability-id must be None when unbound");

        let sid = <HostState as audit_scope_wit::Host>::current_stream_id(&mut state);
        assert_eq!(sid, "", "stream-id must be empty when unbound");
    }

    #[test]
    fn current_reflects_bound_scope() {
        let mut state = HostState::new();
        state.bind_invocation_scope(scope());

        let ctx = <HostState as invocation_context_wit::Host>::current(&mut state);
        assert_eq!(ctx.producer, "wasmos.example");
        assert_eq!(ctx.invocation_id, "01HXABCDEFGHJKMNPQRSTVWXYZ");
        assert_eq!(ctx.capability_id.as_deref(), Some("grant:0xdeadbeef"));

        let sid = <HostState as audit_scope_wit::Host>::current_stream_id(&mut state);
        assert_eq!(sid, "default:audit:wasmos.example");
    }

    #[test]
    fn current_is_stable_across_repeated_calls_within_one_scope() {
        // ADR-0018 §Trust model — "within the lifetime of one
        // guest call, repeated invocations return the same
        // values (`invocation-id` in particular does not change
        // mid-call)."
        let mut state = HostState::new();
        state.bind_invocation_scope(scope());

        let a = <HostState as invocation_context_wit::Host>::current(&mut state);
        let b = <HostState as invocation_context_wit::Host>::current(&mut state);
        let c = <HostState as invocation_context_wit::Host>::current(&mut state);
        assert_eq!(a.invocation_id, b.invocation_id);
        assert_eq!(b.invocation_id, c.invocation_id);
        assert_eq!(a.producer, c.producer);
        assert_eq!(a.capability_id, c.capability_id);

        let sid_a = <HostState as audit_scope_wit::Host>::current_stream_id(&mut state);
        let sid_b = <HostState as audit_scope_wit::Host>::current_stream_id(&mut state);
        assert_eq!(sid_a, sid_b);
    }

    #[test]
    fn capability_id_none_is_preserved_verbatim() {
        // Runtime-attested `capability-id = None` is the honest
        // signal for "invocation not reached through an ADR-0011
        // scoped grant"; verifiers dispatch retention rules on
        // that None/Some flag. Guard against a well-meaning
        // future edit fabricating a placeholder Some("").
        let mut state = HostState::new();
        state.bind_invocation_scope(InvocationScope::new(
            "wasmos.example",
            "iid",
            None,
            "default:audit:wasmos.example",
        ));
        let ctx = <HostState as invocation_context_wit::Host>::current(&mut state);
        assert!(
            ctx.capability_id.is_none(),
            "capability_id must round-trip as None"
        );
    }

    #[test]
    fn guard_installs_and_clears_on_scope_exit() {
        let mut state = HostState::new();
        {
            let guard = InvocationScopeGuard::install(&mut state, scope());
            assert!(guard.scope().is_some(), "scope bound after install");
            let ctx = guard.scope().unwrap();
            assert_eq!(ctx.producer, "wasmos.example");
        }
        // Guard dropped — scope cleared.
        assert!(
            state.invocation_scope().is_none(),
            "guard MUST clear scope on Drop (ADR-0018 §Runtime obligation)"
        );
        let ctx = <HostState as invocation_context_wit::Host>::current(&mut state);
        assert_eq!(ctx.invocation_id, "");
    }

    #[test]
    fn guard_clears_scope_on_panic_unwind() {
        // ADR-0018 §Runtime obligation: clear MUST run even
        // when the guest call panics. `Drop` runs on unwind, so
        // wrapping the panic in `catch_unwind` proves the
        // invariant without aborting the test process.
        //
        // `HostState` is not UnwindSafe (holds `ResourceTable`s
        // etc. that use interior mutability); `AssertUnwindSafe`
        // is the standard escape hatch for a test that is
        // deliberately triggering unwind on a struct that
        // wouldn't survive an arbitrary panic.
        use std::panic::{catch_unwind, AssertUnwindSafe};

        let mut state = HostState::new();
        let result = catch_unwind(AssertUnwindSafe(|| {
            let _guard = InvocationScopeGuard::install(&mut state, scope());
            panic!("simulated guest trap");
        }));
        assert!(result.is_err(), "panic must propagate through catch_unwind");
        assert!(
            state.invocation_scope().is_none(),
            "guard's Drop MUST clear scope on the unwind path — leaking previous-call state \
             into the next invocation is strictly worse than empty (ADR-0018)"
        );
    }

    #[test]
    fn manual_bind_clear_pair_works_when_raii_does_not_fit() {
        // Alternative to the RAII guard for callers whose borrow
        // shape (e.g. `&mut Store<HostState>` held across the
        // helper's lifetime) makes `InvocationScopeGuard`
        // awkward. Same invariants; caller is responsible for
        // pairing.
        let mut state = HostState::new();
        state.bind_invocation_scope(scope());
        assert!(state.invocation_scope().is_some());

        let cleared = state.clear_invocation_scope();
        assert_eq!(cleared, Some(scope()), "clear returns what was bound");
        assert!(state.invocation_scope().is_none(), "cleared afterwards");

        // Idempotent: second clear is a no-op returning None.
        assert!(state.clear_invocation_scope().is_none());
    }

    #[test]
    fn rebind_overwrites_previous_scope_without_stacking() {
        // v0.1 semantics — nested invocations are not
        // supported; a bind() call overwrites the previous
        // value silently. A v0.2 change would stack scopes on
        // a Vec; this test guards against silently changing
        // that behaviour.
        let mut state = HostState::new();
        state.bind_invocation_scope(scope());
        state.bind_invocation_scope(InvocationScope::new(
            "wasmos.other",
            "iid-2",
            None,
            "default:audit:wasmos.other",
        ));
        let ctx = <HostState as invocation_context_wit::Host>::current(&mut state);
        assert_eq!(ctx.producer, "wasmos.other");
        assert_eq!(ctx.invocation_id, "iid-2");
    }

    #[test]
    fn add_to_linker_wires_both_interfaces_without_error() {
        // Regression: the two sibling interfaces must both
        // register cleanly against a fresh async linker. A
        // duplicate-registration error here means someone
        // accidentally wired one of them elsewhere in the
        // add_all_to_linker path.
        let mut config = wasmtime::Config::new();
        config.async_support(true);
        let engine = wasmtime::Engine::new(&config).expect("engine");
        let mut linker: Linker<HostState> = Linker::new(&engine);
        super::add_to_linker(&mut linker, |s| s).expect("linker registration");
    }
}
