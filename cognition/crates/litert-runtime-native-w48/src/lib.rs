//! `litert-runtime-native` — native implementation of the ADR-0004
//! Layer-1 primitive `host:litert-runtime/runtime@0.1.0`, wired
//! against the classical TensorFlow Lite C API
//! (`~/git/LiteRT/tflite/c/c_api.h`) through a `bindgen`-generated
//! FFI module. See `build.rs` for the surface-selection rationale.
//!
//! Fourth sibling to cognition's `wasmos-host-primitives::onnx`
//! (via `ort`) and `wasmos-host-primitives::tvm` (via
//! `inflect-tvm-kernel::HostSession`) modules, and the peer
//! `executorch-runtime-native` (via the `executorch` crate).
//!
//! ## Phase-2 surface coverage
//!
//! * `session::load`      — reads `.tflite` flatbuffer bytes, builds a
//!                          `TfLiteInterpreter`, applies the requested
//!                          delegate (CPU baseline or XNNPACK).
//! * `session::signature-names`, `input-names`, `output-names` — v0.1
//!                          exposes only the unnamed default signature
//!                          (empty string). TFLite's classical C API
//!                          doesn't expose SignatureDef enumeration
//!                          without pulling in the C++ headers; a
//!                          multi-signature v0.2 upgrade is tracked
//!                          in `docs/PHASE_2_FINDINGS.md` §"Open
//!                          questions for Phase 3".
//! * `session::run`       — validates named inputs against
//!                          `input-names`, copies bytes into
//!                          `TfLiteTensor`s via
//!                          `TfLiteTensorCopyFromBuffer`, invokes
//!                          `TfLiteInterpreterInvoke`, copies outputs
//!                          out via `TfLiteTensorCopyToBuffer`.
//!
//! ## Delegate arms
//!
//! * `cpu`      — CPU baseline. No delegate attached; interpreter
//!                walks the graph with built-in reference kernels.
//! * `xnnpack`  — Attaches the XNNPACK delegate at load time via
//!                `TfLiteInterpreterOptionsAddDelegate`. Default
//!                XNNPACK options (auto-thread-count).
//! * `gpu-auto` — Returns `unsupported`. Phase 5 (GPU wiring) task.
//! * `ml-drift` — Returns `unsupported`. Phase 5 task.
//!
//! ## Wasm target
//!
//! Compiles to an empty rlib. Everything below is gated by
//! `#[cfg(not(target_family = "wasm"))]`; a `cargo build --target
//! wasm32-wasip1 --workspace` from the wasi-nn component justfile
//! still succeeds.
//!
//! ## ADR-0029 migration note
//!
//! Session 2 of the cognition ADR-0029 arc (2026-10-11) migrated
//! this crate off `wasmtime::component::bindgen!` onto
//! `wasmos-runtime-api`'s `#[host_iface(sync)]` seam. The FFI
//! module and every TFLite-specific routine stays intact; only the
//! WIT wire-type carriers and the dispatch surface changed. See
//! `docs/design/runtime-abstraction/cognition-adr-0029-remaining-work.md`
//! for the arc frame; the ONNX/TVM Session-1 siblings
//! (`wasmos-host-primitives(-w48)/src/{onnx,tvm}.rs`) carry the
//! same shape.

#![cfg_attr(target_family = "wasm", allow(dead_code, unused_imports))]

// ── ffi module ───────────────────────────────────────────────────────
//
// bindgen output. Available only when the crate was built with
// `LITERT_LIB_DIR` set (build.rs emits `--cfg litert_linked` in that
// case). When the cfg is absent the ffi module is not compiled — the
// generated `bindings.rs` under `OUT_DIR` is still an empty file
// (build.rs emits a stub), which keeps `cargo doc` happy.

#[cfg(all(not(target_family = "wasm"), litert_linked))]
#[allow(
    non_upper_case_globals,
    non_camel_case_types,
    non_snake_case,
    dead_code,
    clippy::all
)]
pub mod ffi {
    include!(concat!(env!("OUT_DIR"), "/bindings.rs"));
}

#[cfg(not(target_family = "wasm"))]
pub mod native {

    use std::collections::HashMap;
    use std::sync::Mutex;

    use wasmos_runtime_api::{
        host_iface, HostCallContext, HostImports, HostResourceType, Resource, RuntimeResult,
        WitEnum, WitRecord, WitVariant,
    };
    // `RuntimeError` is only used on the live (`litert_linked`) path
    // to surface unknown-rep traps; silence the dead-import warning
    // on the stub build.
    #[cfg(litert_linked)]
    use wasmos_runtime_api::RuntimeError;

    /// Canonical interface name the guest imports and this handler
    /// registers under. Mirrors the ADR-0004 Layer-1 primitives'
    /// versioned-interface discipline (see `cognition-adr-0029-
    /// remaining-work.md` §2).
    pub const INTERFACE_NAME: &str = "host:litert-runtime/runtime@0.1.0";

    // ── WIT mirror types ─────────────────────────────────────────────
    //
    // Byte-identical layout to the sibling `host:onnx-runtime` /
    // `host:tvm-runtime` / `host:executorch-runtime` primitives.
    // Each type carries `#[derive(WitRecord)]` / `WitVariant` /
    // `WitEnum` so the `#[host_iface(sync)]` dispatch can lift/lower
    // them from the abstraction-level `Value` wire.

    /// Mirror of the WIT `tensor-data` variant. Six element-type
    /// arms matching the wire exactly.
    #[derive(Debug, Clone, PartialEq, WitVariant)]
    pub enum TensorData {
        Float32(Vec<f32>),
        /// WIT: `float16(list<u16>)` — bit-repr; no native f16.
        Float16(Vec<u16>),
        Int32(Vec<i32>),
        Int64(Vec<i64>),
        Uint8(Vec<u8>),
        Int8(Vec<i8>),
    }

    /// Mirror of the WIT `tensor` record. `shape` is batch-major
    /// little-endian; scalar tensors have `shape: []` and a
    /// one-element `data` list.
    #[derive(Debug, Clone, PartialEq, WitRecord)]
    pub struct Tensor {
        pub shape: Vec<u32>,
        pub data: TensorData,
    }

    /// Mirror of the WIT `named-tensor` record.
    #[derive(Debug, Clone, PartialEq, WitRecord)]
    pub struct NamedTensor {
        pub name: String,
        pub value: Tensor,
    }

    /// Mirror of the WIT `dim` variant.
    #[derive(Debug, Clone, PartialEq, WitVariant)]
    pub enum Dim {
        Fixed(u32),
        Symbolic,
    }

    /// Mirror of the WIT `element-type` enum.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, WitEnum)]
    pub enum ElementType {
        Float32,
        Float16,
        Int32,
        Int64,
        Uint8,
        Int8,
    }

    /// Mirror of the WIT `tensor-schema` record.
    #[derive(Debug, Clone, PartialEq, WitRecord)]
    pub struct TensorSchema {
        pub name: String,
        pub dtype: ElementType,
        pub shape: Vec<Dim>,
    }

    /// Mirror of the WIT `delegate` enum.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, WitEnum)]
    pub enum Delegate {
        Xnnpack,
        GpuAuto,
        MlDrift,
        Webgpu,
        Cpu,
    }

    /// Mirror of the WIT `runtime-error` variant. Same five arms as
    /// the ORT / TVM / ExecuTorch sibling primitives (joint contract
    /// — grow all four or none).
    #[derive(Debug, Clone, PartialEq, WitVariant)]
    pub enum LitertRuntimeError {
        InvalidModel(String),
        InvalidInput(String),
        ExecutionFailed(String),
        Unsupported(String),
        InternalError(String),
    }

    /// Legacy module alias so pre-migration call-sites referring to
    /// `litert_runtime_native::runtime::*` still find the types.
    /// The bindgen `with:` consumer path is retired — downstream
    /// bindgen calls drop the `with:` substitution and let the
    /// macro regenerate a typed interface that goes unused. See
    /// Session-1 TVM/ONNX for the same shape.
    pub mod runtime {
        pub use super::{
            Delegate, Dim, ElementType, LitertRuntimeError as RuntimeError, NamedTensor,
            Tensor, TensorData, TensorSchema,
        };
    }

    /// `HostResourceType` marker for the WIT `session` resource. The
    /// real session state (FFI pointers, Drop impl) lives in the
    /// handler's side table keyed by rep — matches the ONNX / TVM
    /// Session-1 pattern.
    #[derive(Debug, HostResourceType)]
    #[wit_resource(interface = "host:litert-runtime/runtime", name = "session")]
    pub struct LitertSessionResource;

    // ── session carrier ──────────────────────────────────────────────

    /// Backing store for one imported
    /// `host:litert-runtime/runtime.session` resource. Owns the model
    /// bytes, the TFLite interpreter, the interpreter options object,
    /// and (optionally) an attached delegate — all of which must live
    /// exactly as long as the session because the interpreter borrows
    /// from every one of them.
    ///
    /// Dropping removes the entry from the handler's side table,
    /// which drops the fields in field-declaration order —
    /// `interpreter` first (releases per-op state), then `delegate`
    /// (releases delegate state), then `options`, then `model`, then
    /// `_model_bytes`. That order matches the TFLite C API's
    /// documented teardown order.
    #[cfg(litert_linked)]
    pub struct LitertSessionInner {
        // Interpreter owns per-op state; must be dropped first.
        interpreter: *mut crate::ffi::TfLiteInterpreter,
        // Delegate outlives the interpreter but is dropped before the
        // options struct.
        delegate: Option<DelegateHandle>,
        // Options struct: interpreter borrows from it during
        // construction, doesn't need it afterwards. TFLite API allows
        // freeing after `TfLiteInterpreterCreate`.
        options: *mut crate::ffi::TfLiteInterpreterOptions,
        // Model wraps the flatbuffer bytes.
        model: *mut crate::ffi::TfLiteModel,
        // The flatbuffer bytes. `TfLiteModelCreate` borrows this Vec's
        // storage for the interpreter's lifetime — dropping it before
        // the interpreter is UB.
        _model_bytes: Vec<u8>,
        // For diagnostics only.
        #[allow(dead_code)]
        requested_delegate: Option<Delegate>,
    }

    #[cfg(not(litert_linked))]
    pub struct LitertSessionInner {
        // Stub carrier — the linked crate never reaches here.
        _phantom: std::marker::PhantomData<()>,
    }

    // SAFETY: LitertSessionInner is Send + Sync in practice because
    // the handler's `Mutex` serializes access to its side-table, and
    // TFLite's C API does not internally register thread-local state
    // for the interpreter (each interpreter is single-threaded from
    // the caller's perspective). Marking Send+Sync explicitly because
    // the raw pointers make the compiler pessimistic by default.
    unsafe impl Send for LitertSessionInner {}
    unsafe impl Sync for LitertSessionInner {}

    #[cfg(litert_linked)]
    #[derive(Debug)]
    enum DelegateHandle {
        /// XNNPACK delegate handle. Kept owned so we can free it via
        /// `TfLiteXNNPackDelegateDelete` on session drop — TFLite's
        /// options object stores a raw pointer to the delegate, not
        /// an owning reference.
        Xnnpack(*mut crate::ffi::TfLiteDelegate),
        /// Cognition WebGPU delegate handle (Path E). Freed via
        /// `TfLiteGpuWebGpuDelegateDelete` — the delegate's own
        /// destructor, not `TfLiteXNNPackDelegateDelete`. Present
        /// only when the `litert-webgpu-delegate` C++ static
        /// archive is linked; if it is absent, `attach_delegate`
        /// returns `Unsupported` before construction so this arm
        /// is never populated.
        WebGpu(*mut crate::ffi::TfLiteDelegate),
    }

    #[cfg(litert_linked)]
    impl Drop for LitertSessionInner {
        fn drop(&mut self) {
            // SAFETY: We own each of these pointers. TFLite C API
            // documents that Delete may be called with nullptr as a
            // no-op, but we never store null here — this crate is
            // the sole owner from `load` through `drop`. Ordering
            // matches the C API's usage example (interpreter, then
            // delegate, then options, then model).
            unsafe {
                if !self.interpreter.is_null() {
                    crate::ffi::TfLiteInterpreterDelete(self.interpreter);
                }
                if let Some(d) = self.delegate.take() {
                    match d {
                        DelegateHandle::Xnnpack(p) => {
                            if !p.is_null() {
                                crate::ffi::TfLiteXNNPackDelegateDelete(p);
                            }
                        }
                        DelegateHandle::WebGpu(p) => {
                            if !p.is_null() {
                                webgpu_delegate::delete(p);
                            }
                        }
                    }
                }
                if !self.options.is_null() {
                    crate::ffi::TfLiteInterpreterOptionsDelete(self.options);
                }
                if !self.model.is_null() {
                    crate::ffi::TfLiteModelDelete(self.model);
                }
            }
            // _model_bytes drops normally.
        }
    }

    // ── error taxonomy ───────────────────────────────────────────────

    /// Map a TFLite C API `TfLiteStatus` onto the 5-arm joint
    /// `runtime-error` variant. The `ctx` string is a caller-supplied
    /// prefix used to disambiguate execution failures from load /
    /// invocation failures (matches the ExecuTorch peer's mapping
    /// discipline).
    #[cfg(litert_linked)]
    fn map_status(status: crate::ffi::TfLiteStatus, ctx: &str) -> LitertRuntimeError {
        use crate::ffi::TfLiteStatus as S;
        match status {
            S::kTfLiteOk => LitertRuntimeError::InternalError(format!(
                "{ctx}: mapped kTfLiteOk as error (bug in caller)"
            )),
            S::kTfLiteError => {
                if ctx.starts_with("execute ") || ctx.starts_with("invoke") {
                    LitertRuntimeError::ExecutionFailed(format!("{ctx}: kTfLiteError"))
                } else {
                    LitertRuntimeError::InternalError(format!("{ctx}: kTfLiteError"))
                }
            }
            S::kTfLiteDelegateError => {
                LitertRuntimeError::ExecutionFailed(format!("{ctx}: kTfLiteDelegateError"))
            }
            S::kTfLiteApplicationError => {
                LitertRuntimeError::InvalidInput(format!("{ctx}: kTfLiteApplicationError"))
            }
            S::kTfLiteDelegateDataNotFound
            | S::kTfLiteDelegateDataWriteError
            | S::kTfLiteDelegateDataReadError => {
                LitertRuntimeError::InternalError(format!("{ctx}: {status:?}"))
            }
            S::kTfLiteUnresolvedOps => {
                LitertRuntimeError::Unsupported(format!("{ctx}: kTfLiteUnresolvedOps"))
            }
            S::kTfLiteCancelled => {
                LitertRuntimeError::ExecutionFailed(format!("{ctx}: kTfLiteCancelled"))
            }
            S::kTfLiteOutputShapeNotKnown => {
                LitertRuntimeError::InvalidModel(format!("{ctx}: kTfLiteOutputShapeNotKnown"))
            }
        }
    }

    // ── delegate wiring ──────────────────────────────────────────────

    /// Attach the requested delegate to `options`, returning the
    /// delegate handle (for drop-time cleanup). CPU baseline returns
    /// `None`. GPU arms return `Err(unsupported)` in Phase 2.
    #[cfg(litert_linked)]
    fn attach_delegate(
        options: *mut crate::ffi::TfLiteInterpreterOptions,
        delegate: Option<Delegate>,
    ) -> Result<Option<DelegateHandle>, LitertRuntimeError> {
        let Some(d) = delegate else {
            // No delegate requested — CPU interpreter is the default.
            return Ok(None);
        };
        match d {
            Delegate::Cpu => Ok(None),
            Delegate::Xnnpack => {
                // SAFETY: `options` is a valid pointer allocated by
                // `TfLiteInterpreterOptionsCreate`. TFLite's XNNPACK
                // API takes a nullable options struct — passing null
                // asks for the default options
                // (`TfLiteXNNPackDelegateOptionsDefault`, which picks
                // a sensible thread count).
                unsafe {
                    let xnn_opts = crate::ffi::TfLiteXNNPackDelegateOptionsDefault();
                    let handle = crate::ffi::TfLiteXNNPackDelegateCreate(&xnn_opts);
                    if handle.is_null() {
                        return Err(LitertRuntimeError::InternalError(
                            "TfLiteXNNPackDelegateCreate returned null".into(),
                        ));
                    }
                    crate::ffi::TfLiteInterpreterOptionsAddDelegate(options, handle);
                    Ok(Some(DelegateHandle::Xnnpack(handle)))
                }
            }
            Delegate::GpuAuto => Err(LitertRuntimeError::Unsupported(
                "delegate::gpu-auto is Phase 5 (native GPU wiring)".into(),
            )),
            Delegate::MlDrift => Err(LitertRuntimeError::Unsupported(
                "delegate::ml-drift is Phase 5 (WebGPU wiring)".into(),
            )),
            Delegate::Webgpu => {
                // Cognition's own WebGPU delegate (Path E). The
                // creator + destructor come from the sibling
                // `litert-webgpu-delegate` crate's C++ static
                // archive; the `webgpu_delegate` module below
                // wraps them in `#[cfg(litert_webgpu_linked)]`
                // gates so this arm returns a clean `Unsupported`
                // when the C++ half of the plugin has not been
                // compiled into the binary.
                match webgpu_delegate::create() {
                    Ok(handle) => {
                        // SAFETY: `options` is valid (see Xnnpack
                        // arm). The delegate pointer must outlive
                        // the interpreter — the returned
                        // `DelegateHandle::WebGpu` value pins it
                        // into `LitertSessionInner::delegate`, and
                        // the Drop impl releases it in the correct
                        // teardown order.
                        unsafe {
                            crate::ffi::TfLiteInterpreterOptionsAddDelegate(options, handle);
                        }
                        Ok(Some(DelegateHandle::WebGpu(handle)))
                    }
                    Err(msg) => Err(LitertRuntimeError::Unsupported(msg)),
                }
            }
        }
    }

    /// Wrapper around the sibling `litert-webgpu-delegate` C ABI.
    /// When the C++ static archive is linked (build.rs discovered
    /// LiteRT sources), `create()` calls the real factory; when
    /// not, `create()` returns an actionable error message so the
    /// `Delegate::Webgpu` arm reports `Unsupported` cleanly at
    /// session load and the CPU / XNNPACK legs stay unaffected.
    ///
    /// Keep-alive reference: the C archive at
    /// LITERT_WEBGPU_DELEGATE_LIB_DIR imports `litert_wgsl_compile_op`
    /// + `litert_wgsl_free_string` from the sibling
    /// `litert-webgpu-delegate` crate's `#[no_mangle]` FFI. Rust's
    /// linker would DCE those symbols without a live reference from
    /// this crate — the static from the C archive is embedded into
    /// litert-runtime-native's rlib, so the reverse-dep chain the
    /// linker sees is "static archive .o wants symbol X, no Rust code
    /// visibly references X, therefore drop the sibling crate's rlib
    /// export of X". This use-statement forces the sibling crate's
    /// ffi module into the dep graph.
    #[cfg(all(litert_linked, litert_webgpu_linked))]
    #[allow(unused_imports)]
    use litert_webgpu_delegate::ffi as _keep_webgpu_delegate_ffi;

    #[cfg(litert_linked)]
    mod webgpu_delegate {
        // SAFETY: The two extern "C" declarations mirror
        // `crates/litert-webgpu-delegate/csrc/webgpu_delegate.h`
        // exactly. When `litert_webgpu_linked` is set, the
        // sibling crate's build.rs emits an archive containing
        // these symbols; when unset the arm below returns Err
        // and no call ever reaches these declarations.
        #[cfg(litert_webgpu_linked)]
        extern "C" {
            fn TfLiteGpuWebGpuDelegateCreate(
                options: *const std::ffi::c_void,
            ) -> *mut crate::ffi::TfLiteDelegate;
            fn TfLiteGpuWebGpuDelegateDelete(delegate: *mut crate::ffi::TfLiteDelegate);
        }

        #[cfg(litert_webgpu_linked)]
        pub(super) fn create() -> Result<*mut crate::ffi::TfLiteDelegate, String> {
            // SAFETY: The default-options path is documented as
            // taking a null pointer; the C wrapper materializes
            // the default option struct itself.
            let handle = unsafe { TfLiteGpuWebGpuDelegateCreate(std::ptr::null()) };
            if handle.is_null() {
                Err("TfLiteGpuWebGpuDelegateCreate returned null".into())
            } else {
                Ok(handle)
            }
        }

        #[cfg(litert_webgpu_linked)]
        pub(super) fn delete(handle: *mut crate::ffi::TfLiteDelegate) {
            // SAFETY: Called from LitertSessionInner::drop with a
            // pointer previously returned by `create()`; the
            // C wrapper accepts null as a no-op.
            unsafe { TfLiteGpuWebGpuDelegateDelete(handle) }
        }

        #[cfg(not(litert_webgpu_linked))]
        pub(super) fn create() -> Result<*mut crate::ffi::TfLiteDelegate, String> {
            Err(
                "delegate::webgpu requires the litert-webgpu-delegate C++ archive; \
                 rebuild with LITERT_ROOT set (see litert-webgpu-delegate/build.rs)"
                    .into(),
            )
        }

        #[cfg(not(litert_webgpu_linked))]
        pub(super) fn delete(_handle: *mut crate::ffi::TfLiteDelegate) {
            // Unreachable — no `WebGpu(handle)` ever constructed.
        }
    }

    // ── tensor-data → TfLiteTensor mapping ───────────────────────────

    /// Byte length of a `TensorData` payload — the raw buffer size
    /// the guest handed us, independent of any shape vector the
    /// guest may have paired with it.  Used by the resize pass to
    /// decide whether a genuine reshape is needed (payload bytes ≠
    /// tensor bytes) vs. a labelling artifact (payload bytes =
    /// tensor bytes, model's shape wins).
    #[cfg(litert_linked)]
    pub(super) fn tensor_data_byte_len(data: &TensorData) -> usize {
        use std::mem::size_of;
        match data {
            TensorData::Float32(v) => v.len() * size_of::<f32>(),
            TensorData::Float16(v) => v.len() * 2,
            TensorData::Int32(v) => v.len() * size_of::<i32>(),
            TensorData::Int64(v) => v.len() * size_of::<i64>(),
            TensorData::Uint8(v) => v.len(),
            TensorData::Int8(v) => v.len(),
        }
    }

    /// Copy the WIT `tensor-data` payload into `dst_tensor`. Validates
    /// the byte-size matches what `TfLiteTensor` expects for the
    /// tensor's declared dtype + shape.
    #[cfg(litert_linked)]
    fn copy_into_tensor(
        dst: *mut crate::ffi::TfLiteTensor,
        data: &TensorData,
        input_name: &str,
    ) -> Result<(), LitertRuntimeError> {
        use crate::ffi::TfLiteType as T;
        // Byte view over the payload.
        let (bytes, expected_ty): (&[u8], T) = match data {
            TensorData::Float32(v) => (bytes_of(v.as_slice()), T::kTfLiteFloat32),
            TensorData::Float16(v) => (bytes_of(v.as_slice()), T::kTfLiteFloat16),
            TensorData::Int32(v) => (bytes_of(v.as_slice()), T::kTfLiteInt32),
            TensorData::Int64(v) => (bytes_of(v.as_slice()), T::kTfLiteInt64),
            TensorData::Uint8(v) => (bytes_of(v.as_slice()), T::kTfLiteUInt8),
            TensorData::Int8(v) => (bytes_of(v.as_slice()), T::kTfLiteInt8),
        };

        // SAFETY: `dst` is non-null (checked by caller). TFLite's
        // getters don't mutate the tensor and are safe to call before
        // `TfLiteTensorCopyFromBuffer`.
        let actual_ty = unsafe { crate::ffi::TfLiteTensorType(dst) };
        if actual_ty != expected_ty {
            return Err(LitertRuntimeError::InvalidInput(format!(
                "input '{input_name}': dtype mismatch — WIT payload is {expected_ty:?}, \
                 TfLite tensor is {actual_ty:?}"
            )));
        }
        let expected_bytes = unsafe { crate::ffi::TfLiteTensorByteSize(dst) };
        if bytes.len() != expected_bytes {
            return Err(LitertRuntimeError::InvalidInput(format!(
                "input '{input_name}': byte-size mismatch — WIT payload is {} bytes, \
                 TfLite tensor expects {} bytes",
                bytes.len(),
                expected_bytes
            )));
        }

        let status = unsafe {
            crate::ffi::TfLiteTensorCopyFromBuffer(
                dst,
                bytes.as_ptr() as *const std::ffi::c_void,
                bytes.len(),
            )
        };
        if status != crate::ffi::TfLiteStatus::kTfLiteOk {
            return Err(map_status(status, "TfLiteTensorCopyFromBuffer"));
        }
        Ok(())
    }

    /// Snapshot a `TfLiteTensor` output into a mirror `Tensor`. Reads
    /// the tensor's dtype + shape, copies its buffer.
    #[cfg(litert_linked)]
    fn snapshot_tensor(
        src: *const crate::ffi::TfLiteTensor,
        output_name: &str,
    ) -> Result<Tensor, LitertRuntimeError> {
        use crate::ffi::TfLiteType as T;

        // SAFETY: `src` is non-null and points at a tensor owned by
        // the interpreter (which is still alive because the caller
        // holds the side-table lock through the whole run).
        let ty = unsafe { crate::ffi::TfLiteTensorType(src as *mut _) };
        let n_dims = unsafe { crate::ffi::TfLiteTensorNumDims(src as *mut _) };
        if n_dims < 0 {
            return Err(LitertRuntimeError::InternalError(format!(
                "output '{output_name}': TfLiteTensorNumDims returned {n_dims} (dynamic \
                 shape not yet supported by v0.1)"
            )));
        }
        let shape: Vec<u32> = (0..n_dims)
            .map(|i| unsafe { crate::ffi::TfLiteTensorDim(src as *mut _, i) } as u32)
            .collect();
        let byte_size = unsafe { crate::ffi::TfLiteTensorByteSize(src as *mut _) };

        macro_rules! extract {
            ($elem_ty:ty, $arm:ident) => {{
                let elem_size = std::mem::size_of::<$elem_ty>();
                if byte_size % elem_size != 0 {
                    return Err(LitertRuntimeError::InternalError(format!(
                        "output '{output_name}': byte-size {byte_size} not a multiple of \
                         element size {elem_size}"
                    )));
                }
                let numel = byte_size / elem_size;
                let mut buf: Vec<$elem_ty> = vec![Default::default(); numel];
                let status = unsafe {
                    crate::ffi::TfLiteTensorCopyToBuffer(
                        src,
                        buf.as_mut_ptr() as *mut std::ffi::c_void,
                        byte_size,
                    )
                };
                if status != crate::ffi::TfLiteStatus::kTfLiteOk {
                    return Err(map_status(status, "TfLiteTensorCopyToBuffer"));
                }
                TensorData::$arm(buf)
            }};
        }

        let data = match ty {
            T::kTfLiteFloat32 => extract!(f32, Float32),
            T::kTfLiteFloat16 => extract!(u16, Float16),
            T::kTfLiteInt32 => extract!(i32, Int32),
            T::kTfLiteInt64 => extract!(i64, Int64),
            T::kTfLiteUInt8 => extract!(u8, Uint8),
            T::kTfLiteInt8 => extract!(i8, Int8),
            other => {
                return Err(LitertRuntimeError::Unsupported(format!(
                    "output '{output_name}': tensor dtype {other:?} not in the six-arm \
                     joint tensor-data contract"
                )));
            }
        };

        Ok(Tensor { shape, data })
    }

    /// Reinterpret a `&[T]` as `&[u8]`. Sound for POD-like element
    /// types (all six tensor-data payloads).
    #[cfg(litert_linked)]
    fn bytes_of<T: Copy>(slice: &[T]) -> &[u8] {
        // SAFETY: T is `Copy` and the six element types used here
        // (f32/u16/i32/i64/u8/i8) are all POD with no padding.
        unsafe {
            std::slice::from_raw_parts(
                slice.as_ptr() as *const u8,
                std::mem::size_of_val(slice),
            )
        }
    }

    /// TfLite tensor names are optional (a plain flatbuffer may or
    /// may not carry them). Falls back to `input_N` / `output_N` when
    /// the underlying `TfLiteTensorName` returns null or empty —
    /// matches the ExecuTorch peer's naming discipline so cross-target
    /// callers see the same convention.
    #[cfg(litert_linked)]
    fn tensor_name_or_synth(
        tensor: *const crate::ffi::TfLiteTensor,
        kind: &str,
        idx: usize,
    ) -> String {
        if tensor.is_null() {
            return format!("{kind}_{idx}");
        }
        // SAFETY: valid pointer; TfLiteTensorName returns a
        // NUL-terminated C string owned by the interpreter (lifetime
        // >= tensor lifetime).
        let cstr = unsafe { crate::ffi::TfLiteTensorName(tensor) };
        if cstr.is_null() {
            return format!("{kind}_{idx}");
        }
        let s = unsafe { std::ffi::CStr::from_ptr(cstr) };
        let owned = s.to_string_lossy().into_owned();
        if owned.is_empty() {
            format!("{kind}_{idx}")
        } else {
            owned
        }
    }

    // ── Handler struct + side-table ──────────────────────────────────

    struct HostInner {
        /// Monotonic rep allocator — starts at 1 so rep 0 can be
        /// treated as a sentinel if anything ever needs one. Only
        /// mutated on the live (`litert_linked`) path from
        /// `push_session`; dead on the stub build.
        #[cfg_attr(not(litert_linked), allow(dead_code))]
        next_rep: u32,
        #[cfg_attr(not(litert_linked), allow(dead_code))]
        sessions: HashMap<u32, LitertSessionInner>,
    }

    /// Abstraction-side satisfier for [`INTERFACE_NAME`]. Owns the
    /// per-instance side table of loaded sessions. `Send + Sync`
    /// because `SyncHostCall` requires it; the `Mutex` scopes lock
    /// coverage so unrelated sessions don't contend.
    ///
    /// Construct with [`Self::new`] (or `Default::default()`), then
    /// register via [`Self::install_on`] in the standard chained-
    /// imports style; raw-wasmtime consumers bridge via
    /// `wasmos_runtime_select::sync_bridge_resource::install_host_call`
    /// — same shape as the ONNX / TVM Session-1 handlers.
    pub struct LitertRuntimeHost {
        inner: Mutex<HostInner>,
    }

    impl LitertRuntimeHost {
        /// Canonical interface name mirror of the module-level
        /// [`INTERFACE_NAME`] constant.  Associated-const form for
        /// callers that already have a `LitertRuntimeHost` type path
        /// in scope.
        pub const INTERFACE_NAME: &'static str = INTERFACE_NAME;

        /// Fresh handler with an empty session side-table.
        pub fn new() -> Self {
            Self {
                inner: Mutex::new(HostInner {
                    next_rep: 1,
                    sessions: HashMap::new(),
                }),
            }
        }

        /// Register `self` on `imports` under [`INTERFACE_NAME`].
        /// Mirrors the ONNX / TVM `install_on` shape.
        pub fn install_on(self, imports: HostImports) -> HostImports {
            imports.register_sync(INTERFACE_NAME, self)
        }
    }

    impl Default for LitertRuntimeHost {
        fn default() -> Self {
            Self::new()
        }
    }

    impl LitertRuntimeHost {
        #[cfg(litert_linked)]
        fn push_session(&self, inner: LitertSessionInner) -> Resource<LitertSessionResource> {
            let mut g = self.inner.lock().unwrap();
            let rep = g.next_rep;
            g.next_rep = g.next_rep.wrapping_add(1);
            g.sessions.insert(rep, inner);
            Resource::<LitertSessionResource>::from_raw(rep, true)
        }
    }

    // ── Host dispatch surface ────────────────────────────────────────

    #[host_iface(sync)]
    impl LitertRuntimeHost {
        /// `[static]session.load(program-bytes, delegate)
        ///   -> result<session, runtime-error>`.
        #[method("[static]session.load")]
        fn session_load(
            &self,
            _ctx: &mut HostCallContext<'_>,
            program_bytes: Vec<u8>,
            delegate: Option<Delegate>,
        ) -> RuntimeResult<Result<Resource<LitertSessionResource>, LitertRuntimeError>>
        {
            #[cfg(not(litert_linked))]
            {
                let _ = (program_bytes, delegate);
                return Ok(Err(LitertRuntimeError::InternalError(
                    "litert-runtime-native built as stub (LITERT_LIB_DIR unset at build time). \
                     See docs/PHASE_2_FINDINGS.md."
                        .into(),
                )));
            }
            #[cfg(litert_linked)]
            {
                if program_bytes.is_empty() {
                    return Ok(Err(LitertRuntimeError::InvalidModel(
                        "program-bytes is empty".into(),
                    )));
                }

                // SAFETY: `program_bytes.as_ptr()` is valid for
                // `program_bytes.len()` bytes; TfLiteModelCreate does
                // NOT copy — the buffer must outlive the model.
                // LitertSessionInner keeps the Vec alive.
                let model = unsafe {
                    crate::ffi::TfLiteModelCreate(
                        program_bytes.as_ptr() as *const std::ffi::c_void,
                        program_bytes.len(),
                    )
                };
                if model.is_null() {
                    return Ok(Err(LitertRuntimeError::InvalidModel(
                        "TfLiteModelCreate returned null — bytes not a valid .tflite \
                         flatbuffer"
                            .into(),
                    )));
                }

                // SAFETY: options is heap-allocated by TFLite; we own it.
                let options = unsafe { crate::ffi::TfLiteInterpreterOptionsCreate() };
                if options.is_null() {
                    unsafe { crate::ffi::TfLiteModelDelete(model) };
                    return Ok(Err(LitertRuntimeError::InternalError(
                        "TfLiteInterpreterOptionsCreate returned null".into(),
                    )));
                }

                let delegate_handle = match attach_delegate(options, delegate) {
                    Ok(h) => h,
                    Err(e) => {
                        unsafe {
                            crate::ffi::TfLiteInterpreterOptionsDelete(options);
                            crate::ffi::TfLiteModelDelete(model);
                        }
                        return Ok(Err(e));
                    }
                };

                let interpreter =
                    unsafe { crate::ffi::TfLiteInterpreterCreate(model, options) };
                if interpreter.is_null() {
                    // Delegate destroy happens in Drop path below.
                    // Manually free here since LitertSessionInner never
                    // took ownership.
                    unsafe {
                        match delegate_handle {
                            Some(DelegateHandle::Xnnpack(p)) if !p.is_null() => {
                                crate::ffi::TfLiteXNNPackDelegateDelete(p);
                            }
                            Some(DelegateHandle::WebGpu(p)) if !p.is_null() => {
                                webgpu_delegate::delete(p);
                            }
                            _ => {}
                        }
                        crate::ffi::TfLiteInterpreterOptionsDelete(options);
                        crate::ffi::TfLiteModelDelete(model);
                    }
                    return Ok(Err(LitertRuntimeError::InvalidModel(
                        "TfLiteInterpreterCreate returned null — model built but interpreter \
                         setup failed (likely a delegate-init failure)"
                            .into(),
                    )));
                }

                let status =
                    unsafe { crate::ffi::TfLiteInterpreterAllocateTensors(interpreter) };
                if status != crate::ffi::TfLiteStatus::kTfLiteOk {
                    let err = map_status(status, "TfLiteInterpreterAllocateTensors");
                    unsafe {
                        crate::ffi::TfLiteInterpreterDelete(interpreter);
                        match delegate_handle {
                            Some(DelegateHandle::Xnnpack(p)) if !p.is_null() => {
                                crate::ffi::TfLiteXNNPackDelegateDelete(p);
                            }
                            Some(DelegateHandle::WebGpu(p)) if !p.is_null() => {
                                webgpu_delegate::delete(p);
                            }
                            _ => {}
                        }
                        crate::ffi::TfLiteInterpreterOptionsDelete(options);
                        crate::ffi::TfLiteModelDelete(model);
                    }
                    return Ok(Err(err));
                }

                let session = LitertSessionInner {
                    interpreter,
                    delegate: delegate_handle,
                    options,
                    model,
                    _model_bytes: program_bytes,
                    requested_delegate: delegate,
                };
                Ok(Ok(self.push_session(session)))
            }
        }

        /// `[method]session.signature-names() -> list<string>`.
        #[method("[method]session.signature-names")]
        fn session_signature_names(
            &self,
            _ctx: &mut HostCallContext<'_>,
            self_: Resource<LitertSessionResource>,
        ) -> RuntimeResult<Vec<String>> {
            #[cfg(not(litert_linked))]
            {
                let _ = self_;
                Ok(Vec::new())
            }
            #[cfg(litert_linked)]
            {
                let rep = self_.handle();
                let g = self.inner.lock().unwrap();
                if !g.sessions.contains_key(&rep) {
                    return Err(RuntimeError::msg(format!(
                        "litert-runtime: signature-names on unknown session rep {rep}"
                    )));
                }
                // v0.1 exposes only the unnamed default signature.
                // Multi-signature enumeration requires reaching into
                // the C++ side (`Interpreter::signature_keys()`),
                // which the classical C API does not expose. Multi-
                // signature v0.2 tracked in PHASE_2_FINDINGS.
                Ok(vec![String::new()])
            }
        }

        /// `[method]session.input-names(signature)
        ///   -> result<list<string>, runtime-error>`.
        #[method("[method]session.input-names")]
        fn session_input_names(
            &self,
            _ctx: &mut HostCallContext<'_>,
            self_: Resource<LitertSessionResource>,
            signature: String,
        ) -> RuntimeResult<Result<Vec<String>, LitertRuntimeError>> {
            #[cfg(not(litert_linked))]
            {
                let _ = (self_, signature);
                Ok(Err(LitertRuntimeError::InternalError(
                    "litert-runtime-native built as stub".into(),
                )))
            }
            #[cfg(litert_linked)]
            {
                if !signature.is_empty() {
                    return Ok(Err(LitertRuntimeError::InvalidInput(format!(
                        "signature '{signature}' unknown (v0.1 only exposes the default \
                         unnamed signature)"
                    ))));
                }
                let rep = self_.handle();
                let g = self.inner.lock().unwrap();
                let entry = match g.sessions.get(&rep) {
                    Some(e) => e,
                    None => {
                        return Err(RuntimeError::msg(format!(
                            "litert-runtime: input-names on unknown session rep {rep}"
                        )));
                    }
                };
                let interp = entry.interpreter;
                let count =
                    unsafe { crate::ffi::TfLiteInterpreterGetInputTensorCount(interp) };
                let mut out = Vec::with_capacity(count as usize);
                for i in 0..count {
                    let tensor = unsafe {
                        crate::ffi::TfLiteInterpreterGetInputTensor(interp, i)
                    };
                    if tensor.is_null() {
                        return Ok(Err(LitertRuntimeError::InternalError(format!(
                            "TfLiteInterpreterGetInputTensor({i}) returned null"
                        ))));
                    }
                    out.push(tensor_name_or_synth(tensor, "input", i as usize));
                }
                Ok(Ok(out))
            }
        }

        /// `[method]session.output-names(signature)
        ///   -> result<list<string>, runtime-error>`.
        #[method("[method]session.output-names")]
        fn session_output_names(
            &self,
            _ctx: &mut HostCallContext<'_>,
            self_: Resource<LitertSessionResource>,
            signature: String,
        ) -> RuntimeResult<Result<Vec<String>, LitertRuntimeError>> {
            #[cfg(not(litert_linked))]
            {
                let _ = (self_, signature);
                Ok(Err(LitertRuntimeError::InternalError(
                    "litert-runtime-native built as stub".into(),
                )))
            }
            #[cfg(litert_linked)]
            {
                if !signature.is_empty() {
                    return Ok(Err(LitertRuntimeError::InvalidInput(format!(
                        "signature '{signature}' unknown (v0.1 only exposes the default \
                         unnamed signature)"
                    ))));
                }
                let rep = self_.handle();
                let g = self.inner.lock().unwrap();
                let entry = match g.sessions.get(&rep) {
                    Some(e) => e,
                    None => {
                        return Err(RuntimeError::msg(format!(
                            "litert-runtime: output-names on unknown session rep {rep}"
                        )));
                    }
                };
                let interp = entry.interpreter;
                let count =
                    unsafe { crate::ffi::TfLiteInterpreterGetOutputTensorCount(interp) };
                let mut out = Vec::with_capacity(count as usize);
                for i in 0..count {
                    let tensor = unsafe {
                        crate::ffi::TfLiteInterpreterGetOutputTensor(interp, i)
                    };
                    if tensor.is_null() {
                        return Ok(Err(LitertRuntimeError::InternalError(format!(
                            "TfLiteInterpreterGetOutputTensor({i}) returned null"
                        ))));
                    }
                    out.push(tensor_name_or_synth(
                        tensor as *mut _,
                        "output",
                        i as usize,
                    ));
                }
                Ok(Ok(out))
            }
        }

        /// `[method]session.input-schemas(signature)
        ///   -> result<list<tensor-schema>, runtime-error>` — slice-1a
        /// stub matching the ORT / OpenVINO landings. Returns
        /// `Ok([])` today; guests treat empty as "no schema info from
        /// host — assume any shape". Slice-1b wires the real
        /// extraction via `TfLiteInterpreterGetInputTensor` +
        /// `TfLiteTensorType` + `TfLiteTensorDim`.
        #[method("[method]session.input-schemas")]
        fn session_input_schemas(
            &self,
            _ctx: &mut HostCallContext<'_>,
            _self_: Resource<LitertSessionResource>,
            signature: String,
        ) -> RuntimeResult<Result<Vec<TensorSchema>, LitertRuntimeError>> {
            if !signature.is_empty() {
                return Ok(Err(LitertRuntimeError::InvalidInput(format!(
                    "signature '{signature}' unknown (v0.1 only exposes the default \
                     unnamed signature)"
                ))));
            }
            Ok(Ok(Vec::new()))
        }

        /// `[method]session.output-schemas(signature)
        ///   -> result<list<tensor-schema>, runtime-error>` — stub
        /// sibling of `input-schemas`.
        #[method("[method]session.output-schemas")]
        fn session_output_schemas(
            &self,
            _ctx: &mut HostCallContext<'_>,
            _self_: Resource<LitertSessionResource>,
            signature: String,
        ) -> RuntimeResult<Result<Vec<TensorSchema>, LitertRuntimeError>> {
            if !signature.is_empty() {
                return Ok(Err(LitertRuntimeError::InvalidInput(format!(
                    "signature '{signature}' unknown (v0.1 only exposes the default \
                     unnamed signature)"
                ))));
            }
            Ok(Ok(Vec::new()))
        }

        /// `[method]session.run(signature, inputs)
        ///   -> result<list<named-tensor>, runtime-error>`.
        #[method("[method]session.run")]
        fn session_run(
            &self,
            _ctx: &mut HostCallContext<'_>,
            self_: Resource<LitertSessionResource>,
            signature: String,
            inputs: Vec<NamedTensor>,
        ) -> RuntimeResult<Result<Vec<NamedTensor>, LitertRuntimeError>> {
            #[cfg(not(litert_linked))]
            {
                let _ = (self_, signature, inputs);
                Ok(Err(LitertRuntimeError::InternalError(
                    "litert-runtime-native built as stub".into(),
                )))
            }
            #[cfg(litert_linked)]
            {
                if !signature.is_empty() {
                    return Ok(Err(LitertRuntimeError::InvalidInput(format!(
                        "signature '{signature}' unknown (v0.1 only exposes the default \
                         unnamed signature)"
                    ))));
                }
                let rep = self_.handle();
                // Hold the side-table lock for the duration of the
                // call. The underlying TFLite interpreter is single-
                // threaded from the caller's perspective; serializing
                // sessions under the handler's `Mutex` matches the
                // ORT / TVM pattern and keeps the FFI pointers alive
                // for the duration of the invocation.
                let mut g = self.inner.lock().unwrap();
                let entry = match g.sessions.get_mut(&rep) {
                    Some(e) => e,
                    None => {
                        return Err(RuntimeError::msg(format!(
                            "litert-runtime: run on unknown session rep {rep}"
                        )));
                    }
                };
                let interp = entry.interpreter;
                let count =
                    unsafe { crate::ffi::TfLiteInterpreterGetInputTensorCount(interp) };
                let count_usize = count as usize;

                // Resolve caller-supplied names to indices via the
                // interpreter's declared input names. Missing / extra
                // inputs are invalid-input.
                let mut name_to_index: HashMap<String, usize> =
                    HashMap::with_capacity(count_usize);
                for i in 0..count {
                    let tensor = unsafe {
                        crate::ffi::TfLiteInterpreterGetInputTensor(interp, i)
                    };
                    let name = tensor_name_or_synth(tensor, "input", i as usize);
                    name_to_index.insert(name, i as usize);
                }

                // Resize pass: ask TFLite to resize an input tensor
                // when — and only when — the caller-supplied payload
                // would not fit the current tensor's byte budget.
                // Deferred AllocateTensors until AFTER all resizes so
                // a multi-input model gets its graph re-planned
                // exactly once.
                //
                // Motivating driver: BERT-family embed models exported
                // with fixed [1, SEQ_LEN] shape but the caller wants
                // to feed variable seq_len — without a resize the
                // `byte-size mismatch` trap in copy_into_tensor fires.
                //
                // Gating on payload byte-count (not shape equality)
                // avoids a second bug: image-classify callers who
                // pass a mislabelled `[1, 3, 224, 224]` NCHW-shape
                // for an NHWC MobileNetV2 model whose declared input
                // is `[1, 224, 224, 3]`. Both shapes have the same
                // total byte count (602112) — the raw bytes fit the
                // tensor as-is, and the guest's shape hint is a
                // labelling artifact we drop rather than a semantic
                // reshape we honor.  Forcing a resize there swaps
                // the model's channel dim into a spatial dim and
                // CONV_2D's `input_channel % filter_input_channel`
                // check fails at Prepare time.
                let mut needs_realloc = false;
                for nt in &inputs {
                    let Some(&idx) = name_to_index.get(&nt.name) else { continue };
                    let dst = unsafe {
                        crate::ffi::TfLiteInterpreterGetInputTensor(interp, idx as i32)
                    };
                    if dst.is_null() { continue }
                    let cur_bytes = unsafe { crate::ffi::TfLiteTensorByteSize(dst) };
                    let payload_bytes = tensor_data_byte_len(&nt.value.data);
                    if payload_bytes == cur_bytes {
                        // Payload fits — trust the model's declared
                        // shape, ignore the guest's shape hint.
                        continue;
                    }
                    let want: Vec<i32> = nt.value.shape.iter().map(|d| *d as i32).collect();
                    let status = unsafe {
                        crate::ffi::TfLiteInterpreterResizeInputTensor(
                            interp,
                            idx as i32,
                            want.as_ptr(),
                            want.len() as i32,
                        )
                    };
                    if status != crate::ffi::TfLiteStatus::kTfLiteOk {
                        return Ok(Err(map_status(status, "ResizeInputTensor")));
                    }
                    needs_realloc = true;
                }
                if needs_realloc {
                    let status = unsafe {
                        crate::ffi::TfLiteInterpreterAllocateTensors(interp)
                    };
                    if status != crate::ffi::TfLiteStatus::kTfLiteOk {
                        return Ok(Err(map_status(status, "AllocateTensors after resize")));
                    }
                }

                let mut filled = vec![false; count_usize];
                for nt in &inputs {
                    let Some(&idx) = name_to_index.get(&nt.name) else {
                        return Ok(Err(LitertRuntimeError::InvalidInput(format!(
                            "unknown input name '{}' (expected one of {:?})",
                            nt.name,
                            name_to_index.keys().collect::<Vec<_>>()
                        ))));
                    };
                    if filled[idx] {
                        return Ok(Err(LitertRuntimeError::InvalidInput(format!(
                            "input '{}' supplied twice",
                            nt.name
                        ))));
                    }
                    let dst = unsafe {
                        crate::ffi::TfLiteInterpreterGetInputTensor(interp, idx as i32)
                    };
                    if dst.is_null() {
                        return Ok(Err(LitertRuntimeError::InternalError(format!(
                            "TfLiteInterpreterGetInputTensor({idx}) returned null"
                        ))));
                    }
                    if let Err(e) = copy_into_tensor(dst, &nt.value.data, &nt.name) {
                        return Ok(Err(e));
                    }
                    filled[idx] = true;
                }
                for (i, ok) in filled.iter().enumerate() {
                    if !*ok {
                        return Ok(Err(LitertRuntimeError::InvalidInput(format!(
                            "missing input at index {i}"
                        ))));
                    }
                }

                // Invoke.
                let status = unsafe { crate::ffi::TfLiteInterpreterInvoke(interp) };
                if status != crate::ffi::TfLiteStatus::kTfLiteOk {
                    return Ok(Err(map_status(status, "invoke")));
                }

                // Collect outputs.
                let out_count =
                    unsafe { crate::ffi::TfLiteInterpreterGetOutputTensorCount(interp) };
                let mut out: Vec<NamedTensor> = Vec::with_capacity(out_count as usize);
                for i in 0..out_count {
                    let tensor = unsafe {
                        crate::ffi::TfLiteInterpreterGetOutputTensor(interp, i)
                    };
                    if tensor.is_null() {
                        return Ok(Err(LitertRuntimeError::InternalError(format!(
                            "TfLiteInterpreterGetOutputTensor({i}) returned null"
                        ))));
                    }
                    let name = tensor_name_or_synth(tensor as *mut _, "output", i as usize);
                    let value = match snapshot_tensor(tensor, &name) {
                        Ok(v) => v,
                        Err(e) => return Ok(Err(e)),
                    };
                    out.push(NamedTensor { name, value });
                }
                Ok(Ok(out))
            }
        }

        /// `[resource-drop]session(rep)` — release the side-table
        /// entry. The stashed `LitertSessionInner` drops here, which
        /// releases the TFLite interpreter + delegate + options +
        /// model + bytes in the documented teardown order.
        #[method("[resource-drop]session")]
        fn session_drop(
            &self,
            _ctx: &mut HostCallContext<'_>,
            rep: Resource<LitertSessionResource>,
        ) -> RuntimeResult<()> {
            let mut g = self.inner.lock().unwrap();
            g.sessions.remove(&rep.handle());
            Ok(())
        }
    }

    // ── convenience API for the bench crate ──────────────────────────

    /// Load a `.tflite` program, run it once against the supplied
    /// float32 input, and return the first output tensor's f32
    /// payload + shape. Used by `litert-bench-native`. This is a thin
    /// convenience — it bypasses the WIT surface, going straight to
    /// the FFI, so the bench numbers are not contaminated by the WIT
    /// bytes-in / bytes-out copy on either side.
    ///
    /// Returns an error when the crate is a stub build.
    #[cfg(litert_linked)]
    pub fn bench_load_and_run_once(
        model_bytes: &[u8],
        input_f32: &[f32],
        delegate: BenchDelegate,
    ) -> Result<BenchOutput, String> {
        bench::load_and_run_once(model_bytes, input_f32, delegate)
    }

    #[cfg(not(litert_linked))]
    pub fn bench_load_and_run_once(
        _model_bytes: &[u8],
        _input_f32: &[f32],
        _delegate: BenchDelegate,
    ) -> Result<BenchOutput, String> {
        Err(
            "litert-runtime-native built as stub (LITERT_LIB_DIR unset at build time)"
                .into(),
        )
    }

    /// Delegate selector used by the bench-only convenience API.
    /// Only the wired-in Phase-2 arms.
    #[derive(Copy, Clone, Debug)]
    pub enum BenchDelegate {
        Cpu,
        Xnnpack,
    }

    /// Reusable bench session that keeps the interpreter alive across
    /// iterations. Runtime-mutable so callers can zero-copy overwrite
    /// the input tensor between invocations (no per-iter model /
    /// interpreter allocation).
    #[cfg(litert_linked)]
    pub struct BenchSession {
        inner: bench::Session,
    }

    /// Stub carrier for the disabled build. Same public surface, all
    /// methods return the stub error.
    #[cfg(not(litert_linked))]
    pub struct BenchSession {
        _phantom: std::marker::PhantomData<()>,
    }

    #[cfg(litert_linked)]
    impl BenchSession {
        pub fn open(
            model_bytes: &[u8],
            delegate: BenchDelegate,
        ) -> Result<Self, String> {
            bench::Session::open(model_bytes, delegate).map(|inner| Self { inner })
        }
        /// Zero-copy path load — TFLite mmaps the file directly via
        /// `TfLiteModelCreateFromFile`, skipping the byte-copy the
        /// `open` path takes.  Caller owns the file's lifetime; the
        /// interpreter's mapping stays alive independent of the on-
        /// disk file on macOS/Linux (mmap semantics), but the file
        /// SHOULD exist for the interpreter's lifetime to be safe
        /// against loaders that lazy-page.
        pub fn open_from_path(
            path: &std::path::Path,
            delegate: BenchDelegate,
        ) -> Result<Self, String> {
            bench::Session::open_from_path(path, delegate).map(|inner| Self { inner })
        }
        pub fn input_shape(&self) -> Vec<usize> {
            self.inner.input_shape()
        }
        pub fn input_numel(&self) -> usize {
            self.inner.input_numel()
        }
        pub fn run(&mut self, input_f32: &[f32]) -> Result<BenchOutput, String> {
            self.inner.run(input_f32)
        }
    }

    #[cfg(not(litert_linked))]
    impl BenchSession {
        pub fn open(_: &[u8], _: BenchDelegate) -> Result<Self, String> {
            Err(
                "litert-runtime-native built as stub (LITERT_LIB_DIR unset at build time)"
                    .into(),
            )
        }
        pub fn open_from_path(
            _: &std::path::Path,
            _: BenchDelegate,
        ) -> Result<Self, String> {
            Err(
                "litert-runtime-native built as stub (LITERT_LIB_DIR unset at build time)"
                    .into(),
            )
        }
        pub fn input_shape(&self) -> Vec<usize> {
            Vec::new()
        }
        pub fn input_numel(&self) -> usize {
            0
        }
        pub fn run(&mut self, _: &[f32]) -> Result<BenchOutput, String> {
            Err("stub build".into())
        }
    }

    /// The bench's single-output snapshot — first output tensor only.
    #[derive(Debug, Clone)]
    pub struct BenchOutput {
        pub shape: Vec<usize>,
        pub data: Vec<f32>,
    }

    // ── bench submodule ──────────────────────────────────────────────
    //
    // Kept as a nested module to keep the FFI incantations close to
    // the other unsafe surfaces and away from the WIT-facing Host
    // impl. Not `pub` — external callers use
    // `BenchSession::{open,run,...}` above.
    #[cfg(litert_linked)]
    mod bench {
        use super::BenchDelegate;
        use super::BenchOutput;

        pub fn load_and_run_once(
            model_bytes: &[u8],
            input_f32: &[f32],
            delegate: BenchDelegate,
        ) -> Result<BenchOutput, String> {
            let mut s = Session::open(model_bytes, delegate)?;
            s.run(input_f32)
        }

        pub struct Session {
            interpreter: *mut crate::ffi::TfLiteInterpreter,
            options: *mut crate::ffi::TfLiteInterpreterOptions,
            model: *mut crate::ffi::TfLiteModel,
            delegate_handle: Option<*mut crate::ffi::TfLiteDelegate>,
            /// Owned model bytes when the session was constructed
            /// via [`Self::open`] (byte-in path).  `None` when
            /// constructed via [`Self::open_from_path`] — TFLite
            /// mmaps the caller-supplied file directly, and the
            /// caller owns the file's lifetime.
            _model_bytes: Option<Vec<u8>>,
        }

        impl Session {
            pub fn open(
                model_bytes: &[u8],
                delegate: BenchDelegate,
            ) -> Result<Self, String> {
                if model_bytes.is_empty() {
                    return Err("empty model bytes".into());
                }
                // Copy bytes into a Vec owned by the session — TFLite
                // borrows for the interpreter's lifetime.
                let owned = model_bytes.to_vec();
                let model = unsafe {
                    crate::ffi::TfLiteModelCreate(
                        owned.as_ptr() as *const std::ffi::c_void,
                        owned.len(),
                    )
                };
                if model.is_null() {
                    return Err("TfLiteModelCreate returned null".into());
                }
                let options = unsafe { crate::ffi::TfLiteInterpreterOptionsCreate() };
                if options.is_null() {
                    unsafe { crate::ffi::TfLiteModelDelete(model) };
                    return Err("TfLiteInterpreterOptionsCreate returned null".into());
                }
                let mut delegate_handle: Option<*mut crate::ffi::TfLiteDelegate> = None;
                match delegate {
                    BenchDelegate::Cpu => {}
                    BenchDelegate::Xnnpack => unsafe {
                        let xnn_opts = crate::ffi::TfLiteXNNPackDelegateOptionsDefault();
                        let handle = crate::ffi::TfLiteXNNPackDelegateCreate(&xnn_opts);
                        if handle.is_null() {
                            crate::ffi::TfLiteInterpreterOptionsDelete(options);
                            crate::ffi::TfLiteModelDelete(model);
                            return Err(
                                "TfLiteXNNPackDelegateCreate returned null".into()
                            );
                        }
                        crate::ffi::TfLiteInterpreterOptionsAddDelegate(options, handle);
                        delegate_handle = Some(handle);
                    },
                }
                let interpreter =
                    unsafe { crate::ffi::TfLiteInterpreterCreate(model, options) };
                if interpreter.is_null() {
                    unsafe {
                        if let Some(h) = delegate_handle {
                            if !h.is_null() {
                                crate::ffi::TfLiteXNNPackDelegateDelete(h);
                            }
                        }
                        crate::ffi::TfLiteInterpreterOptionsDelete(options);
                        crate::ffi::TfLiteModelDelete(model);
                    }
                    return Err("TfLiteInterpreterCreate returned null".into());
                }
                let status =
                    unsafe { crate::ffi::TfLiteInterpreterAllocateTensors(interpreter) };
                if status != crate::ffi::TfLiteStatus::kTfLiteOk {
                    unsafe {
                        crate::ffi::TfLiteInterpreterDelete(interpreter);
                        if let Some(h) = delegate_handle {
                            if !h.is_null() {
                                crate::ffi::TfLiteXNNPackDelegateDelete(h);
                            }
                        }
                        crate::ffi::TfLiteInterpreterOptionsDelete(options);
                        crate::ffi::TfLiteModelDelete(model);
                    }
                    return Err(format!("AllocateTensors failed: {status:?}"));
                }
                Ok(Session {
                    interpreter,
                    options,
                    model,
                    delegate_handle,
                    _model_bytes: Some(owned),
                })
            }

            /// Zero-copy path load — TFLite mmaps the file via
            /// `TfLiteModelCreateFromFile`, skipping the byte-
            /// copy `open` takes.  The caller owns the file's
            /// lifetime.
            pub fn open_from_path(
                path: &std::path::Path,
                delegate: BenchDelegate,
            ) -> Result<Self, String> {
                // TfLiteModelCreateFromFile takes a nul-terminated
                // C string; construct a CString from the path.  On
                // Unix this is UTF-8-then-lossy; on Windows the
                // TFLite C API only accepts UTF-8 paths.
                let c_path = std::ffi::CString::new(path.to_string_lossy().as_bytes())
                    .map_err(|e| format!("path contains interior NUL: {e}"))?;
                let model = unsafe {
                    crate::ffi::TfLiteModelCreateFromFile(c_path.as_ptr())
                };
                if model.is_null() {
                    return Err(format!(
                        "TfLiteModelCreateFromFile returned null for {}",
                        path.display()
                    ));
                }
                let options = unsafe { crate::ffi::TfLiteInterpreterOptionsCreate() };
                if options.is_null() {
                    unsafe { crate::ffi::TfLiteModelDelete(model) };
                    return Err("TfLiteInterpreterOptionsCreate returned null".into());
                }
                let mut delegate_handle: Option<*mut crate::ffi::TfLiteDelegate> = None;
                match delegate {
                    BenchDelegate::Cpu => {}
                    BenchDelegate::Xnnpack => unsafe {
                        let xnn_opts = crate::ffi::TfLiteXNNPackDelegateOptionsDefault();
                        let handle = crate::ffi::TfLiteXNNPackDelegateCreate(&xnn_opts);
                        if handle.is_null() {
                            crate::ffi::TfLiteInterpreterOptionsDelete(options);
                            crate::ffi::TfLiteModelDelete(model);
                            return Err(
                                "TfLiteXNNPackDelegateCreate returned null".into()
                            );
                        }
                        crate::ffi::TfLiteInterpreterOptionsAddDelegate(options, handle);
                        delegate_handle = Some(handle);
                    },
                }
                let interpreter =
                    unsafe { crate::ffi::TfLiteInterpreterCreate(model, options) };
                if interpreter.is_null() {
                    unsafe {
                        if let Some(h) = delegate_handle {
                            if !h.is_null() {
                                crate::ffi::TfLiteXNNPackDelegateDelete(h);
                            }
                        }
                        crate::ffi::TfLiteInterpreterOptionsDelete(options);
                        crate::ffi::TfLiteModelDelete(model);
                    }
                    return Err("TfLiteInterpreterCreate returned null".into());
                }
                let status =
                    unsafe { crate::ffi::TfLiteInterpreterAllocateTensors(interpreter) };
                if status != crate::ffi::TfLiteStatus::kTfLiteOk {
                    unsafe {
                        crate::ffi::TfLiteInterpreterDelete(interpreter);
                        if let Some(h) = delegate_handle {
                            if !h.is_null() {
                                crate::ffi::TfLiteXNNPackDelegateDelete(h);
                            }
                        }
                        crate::ffi::TfLiteInterpreterOptionsDelete(options);
                        crate::ffi::TfLiteModelDelete(model);
                    }
                    return Err(format!("AllocateTensors failed: {status:?}"));
                }
                Ok(Session {
                    interpreter,
                    options,
                    model,
                    delegate_handle,
                    // Caller owns the on-disk file; no owned bytes.
                    _model_bytes: None,
                })
            }

            pub fn input_shape(&self) -> Vec<usize> {
                let interp = self.interpreter;
                let t = unsafe { crate::ffi::TfLiteInterpreterGetInputTensor(interp, 0) };
                if t.is_null() {
                    return Vec::new();
                }
                let n = unsafe { crate::ffi::TfLiteTensorNumDims(t) };
                (0..n)
                    .map(|i| unsafe { crate::ffi::TfLiteTensorDim(t, i) } as usize)
                    .collect()
            }

            pub fn input_numel(&self) -> usize {
                self.input_shape().iter().product()
            }

            pub fn run(&mut self, input_f32: &[f32]) -> Result<BenchOutput, String> {
                let interp = self.interpreter;
                let in_tensor =
                    unsafe { crate::ffi::TfLiteInterpreterGetInputTensor(interp, 0) };
                if in_tensor.is_null() {
                    return Err("no input tensor 0".into());
                }
                let expected_bytes =
                    unsafe { crate::ffi::TfLiteTensorByteSize(in_tensor) };
                let provided_bytes = std::mem::size_of_val(input_f32);
                if expected_bytes != provided_bytes {
                    return Err(format!(
                        "input byte-size mismatch: model expects {expected_bytes}, \
                         caller provided {provided_bytes}"
                    ));
                }
                let ty = unsafe { crate::ffi::TfLiteTensorType(in_tensor) };
                if ty != crate::ffi::TfLiteType::kTfLiteFloat32 {
                    return Err(format!(
                        "bench harness only handles fp32 input, model wants {ty:?}"
                    ));
                }
                let status = unsafe {
                    crate::ffi::TfLiteTensorCopyFromBuffer(
                        in_tensor,
                        input_f32.as_ptr() as *const std::ffi::c_void,
                        provided_bytes,
                    )
                };
                if status != crate::ffi::TfLiteStatus::kTfLiteOk {
                    return Err(format!("CopyFromBuffer failed: {status:?}"));
                }
                let status = unsafe { crate::ffi::TfLiteInterpreterInvoke(interp) };
                if status != crate::ffi::TfLiteStatus::kTfLiteOk {
                    return Err(format!("Invoke failed: {status:?}"));
                }
                let out =
                    unsafe { crate::ffi::TfLiteInterpreterGetOutputTensor(interp, 0) };
                if out.is_null() {
                    return Err("no output tensor 0".into());
                }
                let out_ty = unsafe { crate::ffi::TfLiteTensorType(out as *mut _) };
                if out_ty != crate::ffi::TfLiteType::kTfLiteFloat32 {
                    return Err(format!(
                        "bench harness only reads fp32 output, model has {out_ty:?}"
                    ));
                }
                let out_bytes = unsafe { crate::ffi::TfLiteTensorByteSize(out as *mut _) };
                let out_numel = out_bytes / std::mem::size_of::<f32>();
                let mut out_buf: Vec<f32> = vec![0.0; out_numel];
                let status = unsafe {
                    crate::ffi::TfLiteTensorCopyToBuffer(
                        out,
                        out_buf.as_mut_ptr() as *mut std::ffi::c_void,
                        out_bytes,
                    )
                };
                if status != crate::ffi::TfLiteStatus::kTfLiteOk {
                    return Err(format!("CopyToBuffer failed: {status:?}"));
                }
                let n_dims = unsafe { crate::ffi::TfLiteTensorNumDims(out as *mut _) };
                let shape: Vec<usize> = (0..n_dims)
                    .map(|i| {
                        (unsafe { crate::ffi::TfLiteTensorDim(out as *mut _, i) }) as usize
                    })
                    .collect();
                Ok(BenchOutput { shape, data: out_buf })
            }
        }

        impl Drop for Session {
            fn drop(&mut self) {
                unsafe {
                    if !self.interpreter.is_null() {
                        crate::ffi::TfLiteInterpreterDelete(self.interpreter);
                    }
                    if let Some(h) = self.delegate_handle.take() {
                        if !h.is_null() {
                            crate::ffi::TfLiteXNNPackDelegateDelete(h);
                        }
                    }
                    if !self.options.is_null() {
                        crate::ffi::TfLiteInterpreterOptionsDelete(self.options);
                    }
                    if !self.model.is_null() {
                        crate::ffi::TfLiteModelDelete(self.model);
                    }
                }
            }
        }

        // SAFETY: same reasoning as the WIT-facing session — the raw
        // pointers are exclusively owned by this Session and TFLite's
        // interpreter is single-threaded from the caller's viewpoint.
        unsafe impl Send for Session {}
        unsafe impl Sync for Session {}
    }
}

#[cfg(not(target_family = "wasm"))]
pub use native::{
    bench_load_and_run_once, runtime, BenchDelegate, BenchOutput, BenchSession,
    LitertRuntimeHost, LitertSessionResource, INTERFACE_NAME as LITERT_RUNTIME_IFACE,
};

// ── wasm target: empty crate ─────────────────────────────────────────
//
// Everything above is target-gated. On wasm, this crate is an empty
// rlib — a `cargo build --target wasm32-wasip1 --workspace` from the
// justfile still succeeds. See Cargo.toml for the deps-side gate.

#[cfg(test)]
#[cfg(not(target_family = "wasm"))]
mod tests {
    use super::native::runtime;

    #[test]
    fn runtime_error_arms_match_wit_contract() {
        // Smoke — just that the derive-generated types compile and
        // the five arms are what we expect.
        let _ = runtime::RuntimeError::InvalidModel("x".into());
        let _ = runtime::RuntimeError::InvalidInput("x".into());
        let _ = runtime::RuntimeError::ExecutionFailed("x".into());
        let _ = runtime::RuntimeError::Unsupported("x".into());
        let _ = runtime::RuntimeError::InternalError("x".into());
    }

    #[test]
    fn delegate_enum_has_five_arms() {
        let _ = runtime::Delegate::Xnnpack;
        let _ = runtime::Delegate::GpuAuto;
        let _ = runtime::Delegate::MlDrift;
        let _ = runtime::Delegate::Webgpu;
        let _ = runtime::Delegate::Cpu;
    }

    #[cfg(litert_linked)]
    #[test]
    fn tensor_data_byte_len_matches_bytes_of_payload() {
        // The resize gate compares `tensor_data_byte_len(payload)`
        // with `TfLiteTensorByteSize(dst)` — the former must
        // return exactly `payload.len() * size_of::<elem>()` for
        // every WIT arm, or the resize decision drifts and either
        // (a) resizes when it shouldn't (image-classify NCHW
        // mislabel bug) or (b) fails to resize when it should
        // (BERT variable seq_len).  Lock the invariant here.
        use super::native::tensor_data_byte_len;
        assert_eq!(tensor_data_byte_len(&runtime::TensorData::Float32(vec![0.0f32; 10])), 40);
        assert_eq!(tensor_data_byte_len(&runtime::TensorData::Float16(vec![0u16; 10])), 20);
        assert_eq!(tensor_data_byte_len(&runtime::TensorData::Int32(vec![0i32; 10])), 40);
        assert_eq!(tensor_data_byte_len(&runtime::TensorData::Int64(vec![0i64; 10])), 80);
        assert_eq!(tensor_data_byte_len(&runtime::TensorData::Uint8(vec![0u8; 10])), 10);
        assert_eq!(tensor_data_byte_len(&runtime::TensorData::Int8(vec![0i8; 10])), 10);

        // Realistic image-classify payload: 1x224x224x3 fp32 =
        // 602112 bytes, regardless of whether the guest labels
        // the shape as NHWC or NCHW.  The resize gate reads
        // ONLY this number; the shape vector is a hint that gets
        // ignored when the byte count already matches the model
        // tensor.
        assert_eq!(
            tensor_data_byte_len(&runtime::TensorData::Float32(vec![0.0f32; 1 * 3 * 224 * 224])),
            602_112
        );
    }

    #[test]
    fn host_registers_under_interface_name() {
        use wasmos_runtime_api::HostImports;
        let imports = super::native::LitertRuntimeHost::new().install_on(HostImports::new());
        assert!(
            imports.get(super::native::INTERFACE_NAME).is_some(),
            "LitertRuntimeHost should register under {}",
            super::native::INTERFACE_NAME,
        );
    }
}
