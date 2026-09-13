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
//! # Bind site (helpers landed; embedder call-site pending)
//!
//! No production runtime path in `wasmos-runtime` itself invokes a
//! wasm-guest export on `Store<HostState>` today — the crate is a
//! library, so the outer invocation happens in the embedder (or in
//! tests like `tests/e2e_smoke.rs`, which construct their own
//! `Store<HostState>` and call `TypedFunc::call_async`). The two
//! `call_async` sites in `src/lib.rs` (`HostWasmFunc::call` /
//! `HostComponentFunc::call`) invoke *nested* wasm-core /
//! -component funcs on a `Store<GuestStoreState>`, and the nested
//! guest does not import `wasmos:host/invocation-context` (the
//! `Host` trait impls in this module are wired for `HostState`,
//! not `GuestStoreState`), so binding scope on the outer
//! `HostState` around those nested calls would be a no-op and is
//! deliberately not done.
//!
//! What DOES ship in this module for the eventual embedder site:
//!
//! - [`InvocationScopeGuard::install`] — RAII bind/clear for
//!   synchronous scope shapes.
//! - [`mint_invocation_scope`] — assemble an [`InvocationScope`]
//!   from `(producer, tenant, capability_id)`; mints a v7 UUID
//!   for `invocation_id` and computes `stream_id` via
//!   [`crate::audit_boot::stream_id`] so the wasm-guest audit
//!   path lands in the same `{tenant}:audit:{component-id}`
//!   stream as the native `SecureLogSink` path.
//! - [`mint_scope_with_current_tenant`] — convenience wrapper that
//!   reads the tenant from [`HostState::audit_tenant`] (captured at
//!   boot via [`HostState::with_audit_tenant`]) so per-invocation
//!   sites do not have to plumb tenant separately from the audit
//!   sink. Use this at any call site that already carries a
//!   `&HostState`; use the base [`mint_invocation_scope`] when the
//!   embedder overrides tenant per invocation (rare).
//! - [`invoke_with_scope`] — panic-safe async wrapper for the
//!   `TypedFunc::call_async(&mut store, ...)` shape (the future
//!   itself needs `&mut Store<HostState>`, which the RAII guard's
//!   held `&mut HostState` conflicts with; the wrapper switches
//!   to the manual bind/clear pair with `AssertUnwindSafe(...)
//!   .catch_unwind()` on the inner future).
//!
//! # ADR-0011 grant-id threading
//!
//! `InvocationScope::capability_id` carries the grant-id ADR-0018
//! stamps onto downstream audit records. Callers thread it from the
//! authority's `check(...)` return via
//! [`wasmos_capability_authority::Decision::grant_id`] —
//! `decision.grant_id().map(|u| u.to_string())` — so a permit that
//! matched a real grant names its id, and the bootstrap-paradox
//! permit honestly reports `None` (the runtime authority itself is
//! not authorised by a store-backed grant).
//!
//! The linker registration this module vends is wired into
//! [`crate::add_all_to_linker`](super::add_all_to_linker) so any
//! embedder that composes such a guest resolves the imports
//! cleanly; the *ambient binding* fires the moment the embedder
//! wraps the top-level `TypedFunc::call_async(&mut store, ...)`
//! with [`invoke_with_scope`] (or the RAII pair when the borrow
//! shape allows).
//!
//! The unit tests in this module exercise the binding through
//! the `Host` trait directly + through the wrapper helper (rather
//! than through a live wasm guest) so the clear-on-panic
//! invariant is testable without a full wasm harness.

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

// -----------------------------------------------------------------
// Runtime call-site helpers (ADR-0018 §Runtime obligation).
//
// Additive to the guard API — the ADR-0018 contract items
// (`InvocationScope`, `InvocationScopeGuard`, `Host` impls) are
// unchanged. These helpers exist so the eventual call-site (an
// embedder that constructs `Store<HostState>` and invokes a
// wasm-guest export on it) writes ONE line to bind + clear scope
// with panic-safety, rather than reproducing the AssertUnwindSafe
// dance at every site.
//
// # Why the helper set instead of wrapping an existing site
//
// The runtime library does not itself invoke a top-level wasm-guest
// export on `Store<HostState>` today — that call happens in the
// embedder (or in tests like `tests/e2e_smoke.rs`). The two
// `call_async` sites in `src/lib.rs` (`HostWasmFunc::call` /
// `HostComponentFunc::call`) invoke *nested* funcs on a
// `Store<GuestStoreState>`, and the nested guest does not import
// `wasmos:host/invocation-context` (the Host trait impls in this
// module are wired for `HostState`, not `GuestStoreState`), so
// binding scope on the outer `HostState` around those nested calls
// is meaningless.
//
// The right integration point is the OUTER guest invocation, which
// is embedder-owned. These helpers ship the wrapping shape ready to
// be called from one line at that site the moment it lands.
// -----------------------------------------------------------------

/// Assemble an [`InvocationScope`] from the runtime's canonical
/// per-invocation inputs. Mints a fresh v7 UUID for `invocation_id`
/// (sortable / time-ordered, matches the ULID/UUIDv7 vocabulary
/// Chronos uses for its own execution ids) and computes `stream_id`
/// via [`crate::audit_boot::stream_id`] so the ADR-0016 stream
/// identifier matches how native `SecureLogSink` construction
/// derives it (see [`crate::audit_boot::scoped_sink`]).
///
/// Values-derivation policy:
/// - **`producer`** — caller-supplied; the calling component's
///   identity as the runtime knows it (typically the
///   `LoadedComponent`'s canonical component-id, e.g.
///   `manifest.name` or `manifest.name@version`).
/// - **`invocation_id`** — a fresh UUIDv7 minted here; opaque to
///   the guest. Deterministic-per-call because it's minted at the
///   call boundary, not on each `current()` read (the ADR-0018
///   §Trust model per-call-stability invariant is preserved by the
///   guard, which snapshots the scope on `install`).
/// - **`capability_id`** — caller-supplied; `Some(<grant-id>)` iff
///   the invocation was authorized via a scoped ADR-0011 grant,
///   `None` otherwise. Callers thread the grant id from the
///   authority's `check(...)` decision via
///   [`wasmos_capability_authority::Decision::grant_id`]:
///
///   ```ignore
///   let decision = authority.check(&principal, &capability, &[]);
///   let scope = mint_invocation_scope(
///       component_id,
///       &tenant,
///       decision.grant_id().map(|u| u.to_string()),
///   );
///   ```
///
///   The bootstrap-paradox permit (see
///   `CapabilityAuthority::is_bootstrap_paradox`) returns
///   `grant_id() == None` on purpose — the runtime authority itself
///   is not authorised by a store-backed grant, so `None` here is
///   honest rather than a placeholder.
/// - **`stream_id`** — computed as
///   `{tenant}:audit:{producer}` via [`crate::audit_boot::stream_id`].
///   `tenant` typically comes from the boot-time
///   [`crate::audit_boot::AuditWiring::tenant`] captured by the
///   embedder alongside the audit sink.
#[must_use]
pub fn mint_invocation_scope(
    producer: impl Into<String>,
    tenant: &str,
    capability_id: Option<String>,
) -> InvocationScope {
    let producer = producer.into();
    let stream_id = crate::audit_boot::stream_id(tenant, &producer);
    InvocationScope::new(
        producer,
        uuid::Uuid::now_v7().to_string(),
        capability_id,
        stream_id,
    )
}

/// Convenience wrapper around [`mint_invocation_scope`] that reads
/// `tenant` from [`HostState::audit_tenant`] instead of taking it as
/// a separate argument.
///
/// This is the recommended shape for call sites that already carry a
/// `&HostState`: the embedder captured
/// [`crate::audit_boot::AuditWiring::tenant`] onto the state at boot
/// (see [`HostState::with_audit_tenant`]), so per-invocation code
/// need not re-plumb the tenant string alongside every audit-sink
/// handle.
///
/// The full-fidelity [`mint_invocation_scope`] stays public for
/// embedders who want to override the tenant per invocation — that
/// path is rare, so it did not warrant deprecation.
///
/// # Example
///
/// ```ignore
/// use wasmos_runtime::host_invocation::mint_scope_with_current_tenant;
///
/// let scope = mint_scope_with_current_tenant(
///     store.data(),
///     "wasmos.example",
///     decision.grant_id().map(|u| u.to_string()),
/// );
/// ```
#[must_use]
pub fn mint_scope_with_current_tenant(
    state: &HostState,
    producer: impl Into<String>,
    capability_id: Option<String>,
) -> InvocationScope {
    mint_invocation_scope(producer, state.audit_tenant(), capability_id)
}

/// Invoke `body` with `scope` bound on `store.data_mut()`; clear
/// the scope after `body` resolves — even if it returns `Err(_)`
/// OR panics — per ADR-0018 §Runtime obligation.
///
/// Prefer [`InvocationScopeGuard`] when the borrow shape allows it
/// (synchronous scope, no reborrow of the containing
/// `Store<HostState>` needed). This wrapper covers the common
/// wasmtime case where the guest export is called via
/// `TypedFunc::call_async(&mut store, ...)` — the future itself
/// wants `&mut store`, which conflicts with the guard's held
/// `&mut HostState`, so the RAII shape does not compose. The
/// wrapper switches to the manual bind/clear pair recommended in
/// the ADR + module doc and wraps the inner future in
/// `AssertUnwindSafe(...).catch_unwind()` (via
/// [`futures::FutureExt`]) so a wasm-guest panic still runs the
/// clear step before re-raising via
/// [`std::panic::resume_unwind`].
///
/// Signature note: `body` takes `&mut Store<HostState>` and returns
/// a future via [`AsyncFnOnce`]. Stable since Rust 1.85; the crate's
/// current toolchain (`rustc 1.97`) covers it. The `Result<_, _>`
/// return arm is generic over `E` so callers can thread whatever
/// error type the underlying wasmtime call returns (typically
/// [`wasmtime::Error`], but a guest binding's `Result<Result<_,
/// GuestError>, wasmtime::Error>` shape also composes cleanly).
///
/// # Example
///
/// ```ignore
/// use wasmos_runtime::host_invocation;
///
/// let scope = host_invocation::mint_invocation_scope(
///     "wasmos.example",
///     &audit_wiring.tenant,
///     None, // ADR-0011 grant id — none in flight yet
/// );
/// let (result,) = host_invocation::invoke_with_scope(
///     &mut store,
///     scope,
///     async |s| run.call_async(s, ()).await,
/// )
/// .await?;
/// ```
///
/// # Errors
/// Propagates `E` from `body`'s returned future. Panics are
/// caught, the scope cleared, and then re-raised — the caller sees
/// the panic on the outside of `invoke_with_scope` exactly as if
/// the wrapper were absent.
pub async fn invoke_with_scope<F, T, E>(
    store: &mut wasmtime::Store<HostState>,
    scope: InvocationScope,
    body: F,
) -> Result<T, E>
where
    F: AsyncFnOnce(&mut wasmtime::Store<HostState>) -> Result<T, E>,
{
    use futures::FutureExt;
    use std::panic::AssertUnwindSafe;

    store.data_mut().bind_invocation_scope(scope);

    // ADR-0031 §Embedder wire-up — install the outer store's raw
    // pointer in the callback-dispatch TLS BEFORE handing &mut store
    // to the future. Any linker-callback closure that fires during
    // the future's execution (from nested-wasm on a store the guest
    // created via host:wasmtime) can `callback_dispatch_tls::try_get`
    // back to this store to invoke a callback-recipient component's
    // handle-linker-callback export.
    //
    // Safety commentary: the raw-pointer install has aliasing
    // implications documented on `callback_dispatch_tls::install_raw`;
    // this call is the concrete embedder side of ADR-0031 §Path (a).
    // The guard drops at end of scope, restoring the previous TLS
    // entry unconditionally (including panic path via unwind).
    let raw_ptr = std::ptr::NonNull::from(&mut *store);
    let _tls_guard = unsafe { crate::callback_dispatch_tls::install_raw(raw_ptr) };

    // ADR-0031 Revision 3 §Cancellation — RAII guard that trips
    // every in-flight cancel-token on drop. Covers ALL teardown
    // paths uniformly: normal completion (body returns Ok/Err),
    // deadline expiry (body returns Err), panic (unwind through
    // catch_unwind), and store shutdown initiated externally
    // (invoke_with_scope future dropped before body completes).
    //
    // Recipients blocked inside handle-linker-callback observe the
    // trip on their next is-cancelled poll and can return
    // err("cancelled") promptly rather than run to natural
    // completion after the caller has abandoned interest.
    //
    // Uses NonNull<HostState> instead of &mut to avoid double-borrow;
    // the pointer is valid for the invoke_with_scope function's
    // lifetime (which strictly outlasts the future).
    struct TripAllOnDrop(std::ptr::NonNull<HostState>);
    impl Drop for TripAllOnDrop {
        fn drop(&mut self) {
            // SAFETY: HostState pointer valid for invoke_with_scope
            // duration; Drop runs BEFORE invoke_with_scope returns.
            // trip_all_inflight_cancel_tokens takes &self so no
            // exclusive borrow required.
            unsafe { self.0.as_ref().trip_all_inflight_cancel_tokens(); }
        }
    }
    // SAFETY: guarded by the same lifetime invariant as TLS install.
    unsafe impl Send for TripAllOnDrop {}
    let _cancel_guard = TripAllOnDrop(std::ptr::NonNull::from(store.data_mut()));

    // Wrap the inner future in AssertUnwindSafe so a panic on the
    // wasm-guest side unwinds through catch_unwind rather than
    // aborting; then run the clear step unconditionally before
    // re-raising. HostState is not UnwindSafe (holds ResourceTables
    // etc.) but the clear step only touches `invocation_scope`,
    // which is a plain `Option<InvocationScope>` — the assertion is
    // safe for this specific mutation.
    //
    // `body(store)` uses the `AsyncFnOnce` call syntax stabilized in
    // Rust 1.85 (the unstable `async_call_once` explicit method
    // form is not required — direct call sugar delegates to it).
    let fut = body(store);
    let outcome = AssertUnwindSafe(fut).catch_unwind().await;
    store.data_mut().clear_invocation_scope();
    match outcome {
        Ok(result) => result,
        Err(panic) => std::panic::resume_unwind(panic),
    }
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
        assert_eq!(
            ctx.invocation_id, "",
            "invocation-id must be empty when unbound"
        );
        assert!(
            ctx.capability_id.is_none(),
            "capability-id must be None when unbound"
        );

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

    // -----------------------------------------------------------------
    // Runtime call-site helpers — mint_invocation_scope + invoke_with_scope.
    //
    // Covers the values-derivation policy (v7-UUID for invocation_id,
    // stream_id via audit_boot::stream_id) and the panic-safe wrapping
    // shape the future embedder call-site is expected to use.
    // -----------------------------------------------------------------

    #[test]
    fn mint_invocation_scope_uses_audit_boot_stream_id_format() {
        // Values-derivation contract — stream_id MUST match
        // `audit_boot::stream_id(tenant, producer)` so records sealed
        // via the wasm-guest path land in the same
        // `{tenant}:audit:{component-id}` stream as records sealed
        // via the native SecureLogSink path.
        let scope = super::mint_invocation_scope(
            "wasmos.example",
            "acme-prod",
            Some("grant:0xdeadbeef".to_string()),
        );
        assert_eq!(scope.producer, "wasmos.example");
        assert_eq!(scope.stream_id, "acme-prod:audit:wasmos.example");
        assert_eq!(scope.capability_id.as_deref(), Some("grant:0xdeadbeef"));
        // v7 UUID canonical form — 36 chars with 4 dashes.
        assert_eq!(scope.invocation_id.len(), 36, "UUID canonical length");
        assert_eq!(scope.invocation_id.matches('-').count(), 4);
        let parsed = uuid::Uuid::parse_str(&scope.invocation_id)
            .expect("mint_invocation_scope produces a valid UUID string");
        assert_eq!(
            parsed.get_version_num(),
            7,
            "mint uses UUIDv7 — sortable / time-ordered"
        );
    }

    #[test]
    fn mint_invocation_scope_preserves_capability_none() {
        // Runtime's ADR-0011 check path does not yet thread the
        // grant id back to the call site — until it does, the
        // helper must round-trip None faithfully. `Some("")` would
        // be a contract violation per ADR-0018 §Field semantics.
        let scope = super::mint_invocation_scope("wasmos.example", "default", None);
        assert!(scope.capability_id.is_none());
    }

    #[test]
    fn host_state_defaults_audit_tenant_to_default() {
        // ADR-0018 §Rollout follow-up — a freshly constructed
        // HostState carries the DEFAULT_AUDIT_TENANT so
        // `mint_scope_with_current_tenant` produces a sensible
        // `stream_id` before the embedder has wired
        // `with_audit_tenant`. The default is empty-strategy safe:
        // `default:audit:<producer>` is legible even on the boot
        // path when no per-tenant config is present.
        let state = HostState::new();
        assert_eq!(
            state.audit_tenant(),
            crate::audit_boot::DEFAULT_AUDIT_TENANT
        );
    }

    #[test]
    fn with_audit_tenant_setter_captures_the_value_read_by_getter() {
        // Round-trip through the setter+getter pair — the
        // AuditWiring::tenant string the embedder captures at boot
        // must be observable through the getter every downstream
        // helper (including `mint_scope_with_current_tenant`) reads
        // from.
        let state = HostState::new().with_audit_tenant("acme-prod");
        assert_eq!(state.audit_tenant(), "acme-prod");
    }

    #[test]
    fn mint_scope_with_current_tenant_reads_host_state_tenant() {
        // The convenience helper MUST read tenant from
        // HostState::audit_tenant rather than accepting it
        // separately — that is the whole point of the ADR-0018
        // §Rollout follow-up (embedder sites should not have to
        // plumb tenant separately from the audit sink).
        let state = HostState::new().with_audit_tenant("acme-prod");
        let scope = super::mint_scope_with_current_tenant(
            &state,
            "wasmos.example",
            Some("grant:0xdeadbeef".to_string()),
        );
        assert_eq!(scope.producer, "wasmos.example");
        assert_eq!(
            scope.stream_id, "acme-prod:audit:wasmos.example",
            "stream_id must be derived from HostState::audit_tenant",
        );
        assert_eq!(scope.capability_id.as_deref(), Some("grant:0xdeadbeef"));
    }

    #[test]
    fn mint_scope_with_current_tenant_matches_base_helper_output_shape() {
        // Parity check — the convenience wrapper should produce a
        // scope indistinguishable from calling the base helper
        // directly with the same tenant. Guards against a future
        // divergence (e.g. one drifting to a different stream_id
        // format).
        let state = HostState::new().with_audit_tenant("t7");
        let via_wrapper = super::mint_scope_with_current_tenant(&state, "wasmos.example", None);
        let via_base = super::mint_invocation_scope("wasmos.example", "t7", None);
        assert_eq!(via_wrapper.producer, via_base.producer);
        assert_eq!(via_wrapper.stream_id, via_base.stream_id);
        assert_eq!(via_wrapper.capability_id, via_base.capability_id);
        // invocation_id differs (both mint fresh UUIDv7s) — that
        // is expected and correct; do not compare it.
    }

    #[test]
    fn mint_invocation_scope_generates_unique_ids_per_call() {
        // v7 UUIDs are time-ordered but still unique on repeated
        // calls (v7 packs a ns-resolution timestamp + random bits);
        // two back-to-back mints must not collide.
        let a = super::mint_invocation_scope("wasmos.example", "default", None);
        let b = super::mint_invocation_scope("wasmos.example", "default", None);
        assert_ne!(a.invocation_id, b.invocation_id);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn invoke_with_scope_binds_then_clears_on_ok() {
        // Baseline happy path — scope is visible mid-body,
        // cleared afterwards. Uses a Store<HostState> so the
        // helper's real signature (not a HostState-only variant)
        // is exercised.
        let engine = engine_async();
        let mut store = wasmtime::Store::new(&engine, HostState::new());
        assert!(store.data().invocation_scope().is_none());

        let observed = super::invoke_with_scope(
            &mut store,
            scope(),
            async |s: &mut wasmtime::Store<HostState>| -> Result<String, wasmtime::Error> {
                Ok(s.data().invocation_scope().unwrap().producer.clone())
            },
        )
        .await
        .expect("body returned Ok");
        assert_eq!(observed, "wasmos.example");
        assert!(
            store.data().invocation_scope().is_none(),
            "invoke_with_scope MUST clear scope after body returns"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn invoke_with_scope_clears_on_err() {
        // Err path — clear MUST run even when body returns Err;
        // the ADR-0018 §Runtime obligation phrase "even on error"
        // is load-bearing (a runtime that clears only on success
        // would leak scope after any trap).
        let engine = engine_async();
        let mut store = wasmtime::Store::new(&engine, HostState::new());
        let result: Result<(), wasmtime::Error> = super::invoke_with_scope(
            &mut store,
            scope(),
            async |_s: &mut wasmtime::Store<HostState>| Err(wasmtime::Error::msg("simulated trap")),
        )
        .await;
        assert!(result.is_err(), "err propagates through wrapper");
        assert!(
            store.data().invocation_scope().is_none(),
            "invoke_with_scope MUST clear scope after body returns Err"
        );
    }

    #[test]
    fn invoke_with_scope_clears_on_panic() {
        // Panic path — the load-bearing invariant. A wasm-guest
        // panic (trap) must NOT leak the previous call's identity
        // into the next call. `catch_unwind` inside the wrapper
        // proves clear runs on the unwind path; `resume_unwind` on
        // the outside re-raises so the caller observes the panic
        // as if the wrapper weren't there.
        //
        // Not a `#[tokio::test]` — the test itself calls
        // `catch_unwind` around a `block_on(invoke_with_scope(...))`;
        // wrapping a tokio-driven `block_on` inside another
        // `#[tokio::test]` runtime trips the "Cannot start a
        // runtime from within a runtime" guard. A plain `#[test]`
        // owning its own runtime avoids that.
        use std::panic::{catch_unwind, AssertUnwindSafe};

        let engine = engine_async();
        let mut store = wasmtime::Store::new(&engine, HostState::new());
        // Bind a sentinel scope so we can distinguish "cleared"
        // from "was never bound".
        store.data_mut().bind_invocation_scope(InvocationScope::new(
            "previous.producer",
            "previous-iid",
            None,
            "default:audit:previous.producer",
        ));

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let store_ref = &mut store;
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            runtime.block_on(super::invoke_with_scope(
                store_ref,
                scope(),
                async |_s: &mut wasmtime::Store<HostState>| -> Result<(), wasmtime::Error> {
                    panic!("simulated guest trap");
                },
            ))
        }));
        assert!(outcome.is_err(), "panic must propagate to caller");
        assert!(
            store.data().invocation_scope().is_none(),
            "invoke_with_scope MUST clear scope on the unwind path — leaking previous-call \
             state (or, worse, the SIMULATED-scope we bound) into the next invocation is \
             strictly worse than empty (ADR-0018 §Runtime obligation)"
        );
    }

    // Helper — an async-enabled Engine for the wasmtime::Store<HostState>
    // tests. `HostState` needs an engine on Store::new; the tests here
    // don't instantiate anything on it, so a default async-support
    // config is enough.
    fn engine_async() -> wasmtime::Engine {
        let mut config = wasmtime::Config::new();
        config.async_support(true);
        wasmtime::Engine::new(&config).expect("engine")
    }
}
