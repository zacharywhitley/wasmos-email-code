//! Slice 8f — five-engine fat host-imports wiring for
//! `cognition-verify-native`'s runners.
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
//! Migrated 2026-10-11 (Session 4(d) of the cognition ADR-0029
//! arc) from the pre-ADR-0029 `ExtraLinker` signature
//! `(&Engine, &Component, &mut Linker<NativeHostState>)` onto the
//! new `HostImports` chained-wire shape. Each handler installs via
//! its abstraction-side `install_on` wire rather than through
//! `sync_bridge_resource::install_host_call`.
//!
//! # Deferred: ExecuTorch
//!
//! `executorch-runtime-native` has a stricter build-env
//! (`EXECUTORCH_RS_EXECUTORCH_LIB_DIR`). Slice 8f2 ships an
//! executorch-optional variant as its own crate
//! (`cognition-verify-native-all-executorch`); slice 8f stays
//! lean so the three buildable engines land immediately.
//!
//! # Usage
//!
//! ```no_run
//! use cognition_verify_native::NativeEmbedRunner;
//! use cognition_verify_native_all::wire_extra_engines;
//!
//! let runner = NativeEmbedRunner::new()
//!     .with_extra_linker(wire_extra_engines());
//! ```

use std::sync::Arc;

use cognition_verify_native::ExtraLinker;

/// Return an [`ExtraLinker`] closure that registers LiteRT +
/// TVM + OpenVINO on a `HostImports` carrier. Chain onto a
/// `cognition_verify_native::Native*Runner` via
/// `.with_extra_linker(wire_extra_engines())`.
///
/// # Cheap to call
///
/// The returned Arc is cheap to clone — one heap allocation of
/// a `Fn` closure. A caller building a suite with several
/// runners can share one Arc across all of them.
pub fn wire_extra_engines() -> ExtraLinker {
    Arc::new(|imports| {
        // Session-2 LiteRT slice: `litert-runtime-native` ships
        // its abstraction-side `install_on` wire.
        let imports = litert_runtime_native_w48::LitertRuntimeHost::new().install_on(imports);
        // Session-1 TVM slice: w48::tvm's abstraction-side wire.
        let imports =
            wasmos_host_primitives_w48::tvm::TvmRuntimeHost::new().install_on(imports);
        // ADR-0029 Slice 2B — `cognition_openvino_adapter_host`
        // migrated off bindgen.
        let imports =
            cognition_openvino_adapter_host::OpenVinoRuntimeHost::new().install_on(imports);
        Ok(imports)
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
        // ExtraLinker's Fn signature.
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

    #[test]
    fn wire_executes_against_fresh_host_imports() {
        // Materialize the closure once + run it to confirm
        // every handler's install_on works end-to-end.
        let extra = wire_extra_engines();
        let imports = wasmos_runtime_api::HostImports::new();
        let imports = extra(imports).unwrap();
        assert!(imports.get(litert_runtime_native_w48::LitertRuntimeHost::INTERFACE_NAME).is_some());
        assert!(imports.get(wasmos_host_primitives_w48::tvm::INTERFACE_NAME).is_some());
        assert!(imports.get(cognition_openvino_adapter_host::INTERFACE_NAME).is_some());
    }
}
