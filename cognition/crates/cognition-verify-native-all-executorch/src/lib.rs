//! Slice 8f2 — sixth engine lane (host:executorch-runtime) for
//! cognition-verify-native.
//!
//! # What lands
//!
//! [`wire_executorch_engine`] — an [`ExtraLinker`] closure that
//! registers `host:executorch-runtime@0.1.0` on the shared
//! [`NativeHostState::llama_table`] via a process-wide
//! [`SharedTvmHost`] + [`SessionCache`] pair.
//!
//! # Why its own crate
//!
//! `executorch-runtime-native` transitively pulls
//! `executorch-sys`, which requires
//! `EXECUTORCH_RS_EXECUTORCH_LIB_DIR` at build time (a path to
//! ExecuTorch's static libs). Most workstations don't have that
//! set — a `cognition-verify-native-all` build with a Cargo
//! feature for ExecuTorch would fail on most machines even when
//! the feature is off (Cargo's feature unification effect on
//! the transitive graph). Splitting the ExecuTorch lane into
//! its own crate keeps `cognition-verify-native-all`
//! buildable-everywhere and makes the ExecuTorch dep an
//! explicit opt-in.
//!
//! # Composition with slice 8f
//!
//! An `ExtraLinker` can only be installed once per runner via
//! [`with_extra_linker`]. To combine the base slice-8f wiring
//! (LiteRT + TVM + OpenVINO) with slice-8f2's ExecuTorch,
//! callers use [`wire_extra_engines_with_executorch`], which
//! composes both into one closure. Callers who only want
//! ExecuTorch (without slice 8f's other engines) use
//! [`wire_executorch_engine`] alone.
//!
//! # Usage
//!
//! ```no_run
//! use cognition_verify_native::NativeEmbedRunner;
//! use cognition_verify_native_all::wire_extra_engines;
//! use cognition_verify_native_all_executorch::wire_extra_engines_with_executorch;
//! use wasmtime::Engine;
//!
//! let engine = Engine::default();
//!
//! // Only ExecuTorch:
//! let runner_a = NativeEmbedRunner::new(engine.clone())
//!     .with_extra_linker(
//!         cognition_verify_native_all_executorch::wire_executorch_engine()
//!     );
//!
//! // Slice 8f (LiteRT+TVM+OpenVINO) PLUS ExecuTorch:
//! let runner_b = NativeEmbedRunner::new(engine)
//!     .with_extra_linker(wire_extra_engines_with_executorch());
//! ```

use std::sync::{Arc, OnceLock};

use cognition_verify_native::{ExtraLinker, NativeHostState};
use executorch_runtime_native::{ExecutorchRuntimeHost, SessionCache};
use tvm_wasmtime::SharedTvmHost;

/// Process-wide `SharedTvmHost` + `SessionCache` pair the
/// ExecuTorch ctx borrows from. Both types are `Clone + Send +
/// Sync` and Arc-wrapped internally, so sharing across runners
/// / stores / threads is cheap + safe.
///
/// Kept in a `OnceLock` so the first `wire_executorch_engine`
/// call lazily initializes the pair; subsequent calls reuse
/// the same instance. This is the natural fit for
/// `ExecutorchRuntimeCtx { table, tvm_host: Some(_), cache:
/// Some(_) }` — the pair is process-lifetime state (`Module`
/// hydration cache + region-directory), not per-vector state.
static EXECUTORCH_SHARED: OnceLock<ExecutorchShared> = OnceLock::new();

struct ExecutorchShared {
    tvm_host: SharedTvmHost,
    session_cache: SessionCache,
}

fn executorch_shared() -> &'static ExecutorchShared {
    EXECUTORCH_SHARED.get_or_init(|| ExecutorchShared {
        tvm_host: SharedTvmHost::new(),
        session_cache: SessionCache::new(),
    })
}

fn install_executorch_bridge(
    engine: &wasmtime::Engine,
    component: &wasmtime::component::Component,
    linker: &mut wasmtime::component::Linker<NativeHostState>,
) -> Result<(), String> {
    let shared = executorch_shared();
    let handler: Arc<dyn wasmos_runtime_api::SyncHostCall> = Arc::new(
        ExecutorchRuntimeHost::with_tvm_and_cache(
            shared.tvm_host.clone(),
            shared.session_cache.clone(),
        ),
    );
    wasmos_runtime_select::sync_bridge_resource::install_host_call::<NativeHostState>(
        engine,
        linker,
        component,
        ExecutorchRuntimeHost::INTERFACE_NAME,
        handler,
    )
    .map(|_| ())
    .map_err(|e| format!("install host:executorch-runtime via bridge: {e:#}"))
}

/// Return an [`ExtraLinker`] closure that registers
/// `host:executorch-runtime@0.1.0` on a linker parameterized
/// by [`NativeHostState`]. Chain via
/// `.with_extra_linker(wire_executorch_engine())` on any of
/// the four Native* runners.
///
/// Cannot be combined with [`cognition_verify_native_all::
/// wire_extra_engines`] in a single `.with_extra_linker(...)`
/// call — one ExtraLinker per runner. Use
/// [`wire_extra_engines_with_executorch`] to get both.
pub fn wire_executorch_engine() -> ExtraLinker {
    Arc::new(|engine, component, linker| install_executorch_bridge(engine, component, linker))
}

/// Return an [`ExtraLinker`] closure that registers slice 8f's
/// three engines (LiteRT + TVM + OpenVINO) PLUS slice 8f2's
/// ExecuTorch. Combined so callers get all six lanes with
/// one `.with_extra_linker(...)` call.
pub fn wire_extra_engines_with_executorch() -> ExtraLinker {
    let base = cognition_verify_native_all::wire_extra_engines();
    Arc::new(move |engine, component, linker| {
        base(engine, component, linker)?;
        install_executorch_bridge(engine, component, linker)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_returns_an_arc_closure() {
        let extra = wire_executorch_engine();
        assert_eq!(Arc::strong_count(&extra), 1);
    }

    #[test]
    fn combined_variant_returns_arc_closure() {
        let extra = wire_extra_engines_with_executorch();
        assert_eq!(Arc::strong_count(&extra), 1);
    }

    #[test]
    fn shared_state_lazy_init() {
        let a = executorch_shared();
        let b = executorch_shared();
        // Same OnceLock init — pointer equality via Arc clone
        // count check would be fragile since the shared
        // fields are Arc-wrapped separately. The stability
        // guarantee is "same &'static reference".
        assert!(std::ptr::eq(a, b));
    }
}
