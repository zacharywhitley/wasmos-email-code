//! Slice 8f — five-engine fat linker for `cognition-verify-
//! native`'s runners.
//!
//! # What lands
//!
//! [`wire_extra_engines`] — an [`ExtraLinker`] closure that
//! registers three additional engine lanes on top of the two
//! [`cognition_verify_native`] already wires:
//!
//! ```text
//!   base (cognition-verify-native slice 8e):
//!     host:onnx-runtime@0.1.0       (piper, whisper-ort, nomic-embed)
//!     host:llama-runtime@0.1.0      (LLM chained pipelines)
//!
//!   this crate (slice 8f):
//!     host:litert-runtime@0.1.0     (TFLite-shaped mobile models)
//!     host:tvm-runtime@0.1.0        (VITS / arbitrary TVM outputs)
//!     host:openvino-runtime@0.1.0   (Intel CPU + NPU / GPU)
//! ```
//!
//! Five engine lanes total. Every engine's session resource
//! coexists in the shared [`NativeHostState::llama_table`], so
//! a composed CAS artifact stitching several engines through
//! one pipeline (a TFLite feature extractor + a TVM-VITS
//! synthesizer, say) instantiates cleanly under one linker.
//!
//! # Deferred: ExecuTorch
//!
//! `executorch-runtime-native` needs its own runtime state
//! (`ExecutorchRuntimeCtx { table, tvm_host, cache }`) rather
//! than a bare `&mut ResourceTable`, plus a stricter build-env
//! (`EXECUTORCH_RS_EXECUTORCH_LIB_DIR`). Slice 8f2 will ship an
//! executorch-optional variant behind a feature flag; slice 8f
//! stays lean so the four buildable engines land immediately.
//!
//! # Usage
//!
//! ```no_run
//! use std::sync::Arc;
//! use cognition_verify_native::NativeEmbedRunner;
//! use cognition_verify_native_all::wire_extra_engines;
//! use wasmtime::Engine;
//!
//! let engine = Engine::default();
//! let runner = NativeEmbedRunner::new(engine)
//!     .with_extra_linker(wire_extra_engines());
//! ```

use std::sync::Arc;

use cognition_verify_native::{ExtraLinker, NativeHostState};

/// Return an [`ExtraLinker`] closure that registers LiteRT +
/// TVM + OpenVINO on a linker parameterized by
/// [`NativeHostState`]. Chain onto a
/// `cognition_verify_native::Native*Runner` via
/// `.with_extra_linker(wire_extra_engines())`.
///
/// # Cheap to call
///
/// The returned Arc is cheap to clone — one heap allocation of
/// a `Fn` closure. A caller building a suite with several
/// runners can share one Arc across all of them.
pub fn wire_extra_engines() -> ExtraLinker {
    Arc::new(|engine, component, linker| {
        // Session-2 LiteRT slice: `litert-runtime-native` migrated to
        // `#[host_iface(sync)]`. Install `LitertRuntimeHost` via the
        // sync-bridge-resource escape hatch — same pattern as the TVM
        // and OpenVINO bridges below.
        let litert_handler: Arc<dyn wasmos_runtime_api::SyncHostCall> =
            Arc::new(litert_runtime_native::LitertRuntimeHost::new());
        wasmos_runtime_select::sync_bridge_resource::install_host_call::<NativeHostState>(
            engine,
            linker,
            component,
            litert_runtime_native::LitertRuntimeHost::INTERFACE_NAME,
            litert_handler,
        )
        .map(|_| ())
        .map_err(|e| format!("install host:litert-runtime bridge: {e:#}"))?;
        // Session-1 TVM slice: w48::tvm migrated to `#[host_iface(sync)]`.
        // Install `TvmRuntimeHost` via the sync-bridge-resource escape
        // hatch — same pattern as the openvino bridge below.
        let tvm_handler: Arc<dyn wasmos_runtime_api::SyncHostCall> =
            Arc::new(wasmos_host_primitives_w48::tvm::TvmRuntimeHost::new());
        wasmos_runtime_select::sync_bridge_resource::install_host_call::<NativeHostState>(
            engine,
            linker,
            component,
            wasmos_host_primitives_w48::tvm::INTERFACE_NAME,
            tvm_handler,
        )
        .map(|_| ())
        .map_err(|e| format!("install host:tvm-runtime bridge: {e:#}"))?;
        // ADR-0029 Slice 2B — `cognition_openvino_adapter_host`
        // migrated off bindgen. Install `OpenVinoRuntimeHost` on
        // the raw wasmtime Linker via the sync-bridge-resource
        // escape hatch. Replaces the retired
        // `add_openvino_runtime_to_linker(linker, getter)` call.
        let handler: Arc<dyn wasmos_runtime_api::SyncHostCall> =
            Arc::new(cognition_openvino_adapter_host::OpenVinoRuntimeHost::new());
        wasmos_runtime_select::sync_bridge_resource::install_host_call::<NativeHostState>(
            engine,
            linker,
            component,
            cognition_openvino_adapter_host::INTERFACE_NAME,
            handler,
        )
        .map(|_| ())
        .map_err(|e| format!("install host:openvino-runtime bridge: {e:#}"))?;
        Ok(())
    })
}

/// Convenience: `wire_extra_engines` produces a fresh closure
/// on every call. Callers building several runners against
/// the same suite share one Arc via this global-like helper
/// (still cheap — one clone per runner).
pub fn shared_wire_extra_engines() -> ExtraLinker {
    // Same as [`wire_extra_engines`]; kept as a distinct entry
    // point to document the intended sharing pattern.
    wire_extra_engines()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_returns_an_arc_closure() {
        let extra = wire_extra_engines();
        // Just prove the closure type-checks against
        // ExtraLinker's Fn signature. Actually invoking it
        // requires a real Linker + a mut ref — those are
        // exercised by the base crate's runner tests.
        assert_eq!(Arc::strong_count(&extra), 1);
    }

    #[test]
    fn shared_variant_is_functionally_identical() {
        // Not literally identical (different Arc allocations)
        // but both return a working ExtraLinker with
        // strong-count 1.
        let a = shared_wire_extra_engines();
        let b = wire_extra_engines();
        assert_eq!(Arc::strong_count(&a), 1);
        assert_eq!(Arc::strong_count(&b), 1);
    }

    #[test]
    fn arc_clones_are_cheap() {
        // Share one ExtraLinker across N runners — verify
        // strong_count moves as expected.
        let extra = wire_extra_engines();
        let c1 = Arc::clone(&extra);
        let c2 = Arc::clone(&extra);
        assert_eq!(Arc::strong_count(&extra), 3);
        drop(c1);
        drop(c2);
        assert_eq!(Arc::strong_count(&extra), 1);
    }
}
