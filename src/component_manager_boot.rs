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

// -----------------------------------------------------------------
// ADR-0010 §Slice D.3 — RuntimeLaneDispatcher stub
//
// Runtime-side [`LaneDispatcher<HostState>`] impl. Native +
// Unresolved arms delegate to
// [`wasmos_component_manager::instantiate_component`] (matches the
// pre-D.2 native path). WasmCm arm errors with a clear
// "D.4 pending" diagnostic — the seam is in place; the actual
// dispatch through `wasmcm_cm_host::component_runtime::RuntimeGuest`
// lands with D.4.
//
// Why land the stub now: bootstrap can start wiring the dispatcher
// this session (see `bootstrap.rs` follow-up), and any embedder
// pointing at this crate observes the D.4-pending error rather than
// the null dispatcher's generic "not attached" message. The two
// messages differ so operators debugging can tell "runtime is
// installed" from "runtime is not installed".
// -----------------------------------------------------------------

use wasmos_component_manager::{
    instantiate_component, InstantiateResult, LaneDispatcher, LaneHint,
    LinkerBuilder as CmLinkerBuilder,
};
use wasmtime::component::Component;
use wasmtime::Engine;

/// [`LaneDispatcher<HostState>`] impl the bootstrap wires into
/// [`wasmos_component_manager::ComponentManager::new_with_lane_dispatcher`].
/// D.3 first landing: Native + Unresolved delegate; WasmCm errors
/// with a "D.4 pending" diagnostic (distinct from the null
/// dispatcher's "not attached"). D.4 replaces the WasmCm arm with a
/// real call through `wasmcm_cm_host::component_runtime::
/// RuntimeGuest::parse_component` / `instantiate_component`.
#[derive(Debug, Clone, Default)]
pub struct RuntimeLaneDispatcher {
    // Intentionally empty at D.3. D.4 will grow this into a real bag
    // holding the shared `Arc<Mutex<RuntimeGuest>>` (or equivalent)
    // the WasmCm arm forwards through.
    _reserved: (),
}

impl RuntimeLaneDispatcher {
    /// Fresh dispatcher. No allocation.
    #[must_use]
    pub fn new() -> Self {
        Self { _reserved: () }
    }

    /// Convenience — wrap in `Arc` for handing to
    /// [`wasmos_component_manager::ComponentManager::new_with_lane_dispatcher`].
    #[must_use]
    pub fn shared() -> std::sync::Arc<dyn LaneDispatcher<HostState>> {
        std::sync::Arc::new(Self::new())
    }
}

impl LaneDispatcher<HostState> for RuntimeLaneDispatcher {
    fn instantiate(
        &self,
        lane: LaneHint,
        engine: &Engine,
        compiled: &Component,
        builder: &dyn CmLinkerBuilder<HostState>,
    ) -> Result<InstantiateResult<HostState>, wasmos_component_manager::loader::LoaderError>
    {
        match lane {
            LaneHint::Native | LaneHint::Unresolved => {
                instantiate_component(engine, compiled, builder)
            }
            LaneHint::WasmCm => Err(
                wasmos_component_manager::loader::LoaderError::Instantiate(
                    "ADR-0010 §Slice D.4 — wasm-cm parse/instantiate wiring \
                     not yet landed. Runtime-side RuntimeLaneDispatcher \
                     recognizes LaneHint::WasmCm but the dispatch through \
                     wasmcm_cm_host::component_runtime::RuntimeGuest is \
                     pending. Drop the {\"engine\":\"wasmcm\"} override from \
                     the load's policy-json to route this component through \
                     the native lane instead."
                        .into(),
                ),
            ),
        }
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

    // ---- ADR-0010 §Slice D.3 — RuntimeLaneDispatcher stub tests ----

    #[test]
    fn runtime_lane_dispatcher_native_arm_delegates_to_wasmtime() {
        // Native arm must produce a live InstantiateResult without
        // requiring wasm-cm wiring. Uses the same RuntimeLinkerBuilder
        // the bootstrap wires; the compiled component is the trivial
        // (component) fixture that has zero imports.
        let e = engine();
        let bytes =
            wat::parse_str("(component)").expect("wat parses empty component");
        let compiled = wasmtime::component::Component::from_binary(&e, &bytes)
            .expect("component compiles");
        let dispatcher = RuntimeLaneDispatcher::new();
        let builder = RuntimeLinkerBuilder::new();
        let result = dispatcher
            .instantiate(LaneHint::Native, &e, &compiled, &builder)
            .expect("native arm must succeed on import-free fixture");
        // Live pair — store + instance both present. Drop closes cleanly.
        let _ = result;
    }

    #[test]
    fn runtime_lane_dispatcher_unresolved_arm_delegates_to_wasmtime() {
        // Unresolved is treated the same as Native — the fabricating
        // Slice-A load path today produces LaneHint::Unresolved and
        // must not error at instantiate.
        let e = engine();
        let bytes =
            wat::parse_str("(component)").expect("wat parses empty component");
        let compiled = wasmtime::component::Component::from_binary(&e, &bytes)
            .expect("component compiles");
        let dispatcher = RuntimeLaneDispatcher::new();
        let builder = RuntimeLinkerBuilder::new();
        let _ = dispatcher
            .instantiate(LaneHint::Unresolved, &e, &compiled, &builder)
            .expect("unresolved arm delegates to native");
    }

    #[test]
    fn runtime_lane_dispatcher_wasm_cm_arm_errors_with_d4_pending() {
        // WasmCm arm errors with the D.4-pending diagnostic. Distinct
        // from the null dispatcher's "not attached" message — operators
        // reading the error can tell "runtime is installed but wasm-cm
        // wiring is not yet landed" from "no runtime installed".
        let e = engine();
        let bytes =
            wat::parse_str("(component)").expect("wat parses empty component");
        let compiled = wasmtime::component::Component::from_binary(&e, &bytes)
            .expect("component compiles");
        let dispatcher = RuntimeLaneDispatcher::new();
        let builder = RuntimeLinkerBuilder::new();
        let err = dispatcher
            .instantiate(LaneHint::WasmCm, &e, &compiled, &builder)
            .expect_err("wasm-cm arm must error at D.3");
        let msg = format!("{err}");
        assert!(
            msg.contains("D.4"),
            "error must name the D.4-pending condition; got: {msg}"
        );
        assert!(
            msg.contains("wasmcm_cm_host"),
            "error should point operators at the pending wire-up; got: {msg}"
        );
    }

    #[test]
    fn runtime_lane_dispatcher_shared_yields_arc_dyn() {
        let b: Arc<dyn LaneDispatcher<HostState>> =
            RuntimeLaneDispatcher::shared();
        // Trait-object dispatch: the bootstrap-side call site hands
        // this to ComponentManager::new_with_linker_lane_and_audit.
        let e = engine();
        let bytes =
            wat::parse_str("(component)").expect("wat parses empty component");
        let compiled = wasmtime::component::Component::from_binary(&e, &bytes)
            .expect("component compiles");
        let builder = RuntimeLinkerBuilder::new();
        let _ = b
            .instantiate(LaneHint::Native, &e, &compiled, &builder)
            .expect("dyn dispatch on native arm");
    }
}
