//! Slice 8f2 — sixth engine lane (host:executorch-runtime) for
//! cognition-verify-native.
//!
//! # What lands
//!
//! [`wire_executorch_engine`] — an [`ExtraLinker`] closure that
//! registers `host:executorch-runtime@0.1.0` via a process-wide
//! [`SharedTvmHost`] + [`SessionCache`] pair.
//!
//! # Why its own crate
//!
//! `executorch-runtime-native` transitively pulls `executorch-sys`,
//! which requires `EXECUTORCH_RS_EXECUTORCH_LIB_DIR` at build time
//! (a path to ExecuTorch's static libs). Splitting the ExecuTorch
//! lane into its own crate keeps `cognition-verify-native-all`
//! buildable-everywhere and makes the ExecuTorch dep an explicit
//! opt-in.
//!
//! # Composition with slice 8f
//!
//! An `ExtraLinker` can only be installed once per runner via
//! [`with_extra_linker`]. To combine the base slice-8f wiring
//! (LiteRT + TVM + OpenVINO) with slice-8f2's ExecuTorch,
//! callers use [`wire_extra_engines_with_executorch`], which
//! composes both into one closure.
//!
//! Migrated 2026-10-11 (Session 4(d) of the cognition ADR-0029
//! arc) from the pre-ADR-0029 `ExtraLinker` signature
//! `(&Engine, &Component, &mut Linker<NativeHostState>)` onto the
//! new `HostImports` chained-wire shape. ExecuTorch installs via
//! its `install_on` wire rather than through
//! `sync_bridge_resource::install_host_call`.
//!
//! # Usage
//!
//! ```no_run
//! use cognition_verify_native::NativeEmbedRunner;
//! use cognition_verify_native_all_executorch::wire_extra_engines_with_executorch;
//!
//! // Slice 8f (LiteRT+TVM+OpenVINO) PLUS ExecuTorch:
//! let runner = NativeEmbedRunner::new()
//!     .with_extra_linker(wire_extra_engines_with_executorch());
//! ```

use std::sync::{Arc, OnceLock};

use cognition_verify_native::ExtraLinker;
use executorch_runtime_native_w48::{ExecutorchRuntimeHost, SessionCache};
use tvm_wasmtime::SharedTvmHost;
use wasmos_runtime_api::HostImports;

/// Process-wide `SharedTvmHost` + `SessionCache` pair the
/// ExecuTorch handler borrows from. Both types are `Clone + Send +
/// Sync` and Arc-wrapped internally, so sharing across runners
/// / threads is cheap + safe.
///
/// Kept in a `OnceLock` so the first `wire_executorch_engine`
/// call lazily initializes the pair; subsequent calls reuse
/// the same instance. The pair is process-lifetime state
/// (`Module` hydration cache + region-directory), not per-vector
/// state.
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

fn install_executorch(imports: HostImports) -> HostImports {
    let shared = executorch_shared();
    ExecutorchRuntimeHost::with_tvm_and_cache(
        shared.tvm_host.clone(),
        shared.session_cache.clone(),
    )
    .install_on(imports)
}

/// Return an [`ExtraLinker`] closure that registers
/// `host:executorch-runtime@0.1.0` on a `HostImports` carrier.
/// Chain via `.with_extra_linker(wire_executorch_engine())` on
/// any of the Native* runners.
///
/// Cannot be combined with [`cognition_verify_native_all::
/// wire_extra_engines`] in a single `.with_extra_linker(...)`
/// call — one ExtraLinker per runner. Use
/// [`wire_extra_engines_with_executorch`] to get both.
pub fn wire_executorch_engine() -> ExtraLinker {
    Arc::new(|imports| Ok(install_executorch(imports)))
}

/// Return an [`ExtraLinker`] closure that registers slice 8f's
/// three engines (LiteRT + TVM + OpenVINO) PLUS slice 8f2's
/// ExecuTorch. Combined so callers get all four extra lanes
/// with one `.with_extra_linker(...)` call.
pub fn wire_extra_engines_with_executorch() -> ExtraLinker {
    let base = cognition_verify_native_all::wire_extra_engines();
    Arc::new(move |imports| {
        let imports = base(imports)?;
        Ok(install_executorch(imports))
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
        assert!(std::ptr::eq(a, b));
    }

    #[test]
    fn wire_executorch_installs_handler() {
        let extra = wire_executorch_engine();
        let imports = HostImports::new();
        let imports = extra(imports).unwrap();
        assert!(imports.get(ExecutorchRuntimeHost::INTERFACE_NAME).is_some());
    }

    #[test]
    fn combined_wire_installs_executorch_handler() {
        // The three base engines come from the slice-8f sibling
        // crate — its own tests assert their presence. Here just
        // confirm the combined wire adds ExecuTorch on top.
        let extra = wire_extra_engines_with_executorch();
        let imports = HostImports::new();
        let imports = extra(imports).unwrap();
        assert!(imports.get(ExecutorchRuntimeHost::INTERFACE_NAME).is_some());
    }
}
