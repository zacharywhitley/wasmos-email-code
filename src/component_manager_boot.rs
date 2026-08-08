//! ADR-0021 Slice C.2b — [`RuntimeLinkerBuilder`], the runtime's
//! [`wasmos_component_manager::LinkerBuilder<HostState>`] impl.
//!
//! The component-manager crate deliberately does not depend on
//! `wasmos-runtime` (see ADR-0021 §Rationale — "Cycle avoidance stays
//! intact"), so the trait lives on the CM side and the impl that
//! reaches for `HostState` + `caps::*` lives here. The bootstrap
//! wires this builder into
//! [`wasmos_component_manager::ComponentManager::new_with_linker`] so
//! the fresh `Linker<HostState>` every `wasmos.components.instantiate`
//! CALL builds already has the Layer-1 capability set registered.
//!
//! # Registered surface
//!
//! ADR-0021 §Rollout §C.2c — the full Layer-1 set. The builder
//! now delegates to [`crate::add_all_to_linker`], which registers:
//!
//! - Every `host:wasmtime/*` interface (types, trap, config, engine,
//!   store, module, instance, linker, refs, cache, threads, gc,
//!   gc-heap) plus `host:bootstrap/bootstrap`, `host:caps/caps`,
//!   `host:grants/grants` — the wasmtime-in-wasm surface a guest
//!   that reifies its own runtime would import.
//! - Every ADR-0004 Layer-1 host primitive — `wasmos:host/timers`
//!   (retained from C.2b), `wasmos:host/http`,
//!   `wasmos:host/http-streaming`, `wasmos:host/websocket`,
//!   `wasmos:host/kv`.
//! - The Layer-2 continuity surface — `wasmos:continuity/substrate`,
//!   `wasmos:continuity/kv`.
//! - `wasip2:host/primitives` + `wasmos:runtime/timers` for
//!   componentized wasi-p3 adapters.
//! - ADR-0018 runtime-attested surfaces —
//!   `wasmos:host/invocation-context`, `wasmos:host/audit-scope`.
//!
//! It also registers `wasmos:host/network` on top (ADR-0025 §S1c),
//! which `add_all_to_linker` does not know about — the network cap
//! ships as opt-in wiring so pre-ADR-0025 embedders keep working
//! unchanged, and folding it in here is the ADR-0021 boot-side
//! answer to "how does the standard wasmos boot bring identity-
//! addressed transport?"
//!
//! Ctx-less caps (`host_kv` / `continuity` / `host_network`) return
//! documented `internal` errors when the corresponding
//! [`HostState`] field is `None` — the C.2c wiring makes the linker
//! surface complete without changing the runtime attach story.
//!
//! # Fresh state per instance
//!
//! [`Self::build_store_state`] returns a fresh [`HostState::new()`]
//! per CM instantiate call — matching the wasmtime invariant that
//! each `Store<S>` owns its own `S`. Embedders that need to plumb
//! per-boot ctx into the state (an audit tenant, a preopens list,
//! etc.) should either wrap this builder or subclass at the boot
//! layer; the C.2b landing keeps the default minimal so the wiring
//! path is obvious.

#![allow(deprecated)]

use std::sync::Arc;

use wasmos_component_manager::LinkerBuilder;
use wasmtime::component::Linker;

use crate::caps;
use crate::HostState;

/// [`LinkerBuilder<HostState>`] impl the CM's `new_with_linker`
/// path consumes at boot. Registers exactly `wasmos:host/timers`.
///
/// Zero-sized: no per-boot ctx is required today because
/// [`caps::host_timers`] backs both `wait-for-nanos` and
/// `monotonic-now-nanos` with process-wide state (a `tokio` spawn
/// handle and a `SystemTime`-anchored `Instant` cache). Future
/// caps that need boot-scoped inputs (e.g. `wasmos:host/network`'s
/// [`crate::host_network::HostNetworkCtx`]) will grow this struct
/// into a real bag of `Arc<...>` fields when they land.
#[derive(Debug, Clone, Default)]
pub struct RuntimeLinkerBuilder {
    // Intentionally empty at C.2b. See the struct-level doc for the
    // ctx-plumbing follow-up.
    _reserved: (),
}

impl RuntimeLinkerBuilder {
    /// Fresh builder. No allocation; construction is a bare struct
    /// literal today.
    #[must_use]
    pub fn new() -> Self {
        Self { _reserved: () }
    }

    /// Convenience — wrap in `Arc` for handing to
    /// [`wasmos_component_manager::ComponentManager::new_with_linker`].
    /// Kept as a helper so the bootstrap-side call site does not
    /// repeat the trait-object dance.
    #[must_use]
    pub fn shared() -> Arc<dyn LinkerBuilder<HostState>> {
        Arc::new(Self::new())
    }
}

impl LinkerBuilder<HostState> for RuntimeLinkerBuilder {
    /// Register the full Layer-1 set on `linker`. Delegates to
    /// [`crate::add_all_to_linker`] (the identity getter `|s| s`
    /// matches the shape the outer store uses), then folds in
    /// `wasmos:host/network` from ADR-0025 §S1c which
    /// `add_all_to_linker` does not know about.
    fn add_to_linker(
        &self,
        linker: &mut Linker<HostState>,
    ) -> wasmtime::Result<()> {
        crate::add_all_to_linker(linker, |s| s)?;
        caps::host_network(linker, |s| s)?;
        Ok(())
    }

    /// Fresh empty [`HostState`] per instantiate call. Matches
    /// wasmtime's one-`S`-per-`Store` invariant.
    fn build_store_state(&self) -> HostState {
        HostState::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasmtime::component::Linker;
    use wasmtime::Engine;

    fn engine() -> Engine {
        let mut cfg = wasmtime::Config::new();
        cfg.wasm_component_model(true);
        Engine::new(&cfg).expect("engine")
    }

    #[test]
    fn registers_without_error_on_fresh_linker() {
        // Bare wiring smoke — instantiating a component that imports
        // `wasmos:host/timers` is exercised by the sibling
        // `tests/adr_0021_timers_wiring.rs` integration test; here we
        // just assert `add_to_linker` returns Ok on a fresh linker.
        let e = engine();
        let mut linker: Linker<HostState> = Linker::new(&e);
        RuntimeLinkerBuilder::new()
            .add_to_linker(&mut linker)
            .expect("host_timers registers cleanly");
    }

    #[test]
    fn build_store_state_produces_fresh_hoststate() {
        let s = RuntimeLinkerBuilder::new().build_store_state();
        // HostState::new() lands with empty per-cap ctx bags. The
        // audit tenant defaults to `default`; guard against a silent
        // regression where the ctor forgets to set it.
        assert_eq!(s.audit_tenant(), crate::audit_boot::DEFAULT_AUDIT_TENANT);
    }

    #[test]
    fn shared_yields_arc_dyn_linkerbuilder() {
        // The shared() helper is what bootstrap hands into
        // `ComponentManager::new_with_linker`; check the trait-object
        // upcast compiles + the vtable dispatch works.
        let b: Arc<dyn LinkerBuilder<HostState>> = RuntimeLinkerBuilder::shared();
        let e = engine();
        let mut linker: Linker<HostState> = Linker::new(&e);
        b.add_to_linker(&mut linker).expect("dyn add_to_linker");
    }
}
