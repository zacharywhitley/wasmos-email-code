//! `litert-runtime-component` — wasm component exporting
//! `host:litert-runtime/runtime@0.1.0` backed by the statically-linked
//! LiteRT wasi-sdk archives produced by
//! `scripts/build-wasi-sdk.sh`.
//!
//! Composed with `wasi-nn-litert-component.wasm` (and/or
//! `inference-provider-litert.wasm`) via `wac plug`, this component
//! satisfies the layer-1 LiteRT primitive without host-side linkage —
//! the "wasm inference all the way down" goal of Phase 4.5.
//!
//! ## Shape lineage
//!
//! Physical layout: mirrors `crates/tvm-runtime-component/` in
//! cognition — vendored/prebuilt C++ archives linked via `build.rs`
//! (which references `$LITERT_SRC/cmake_build_wasi_sdk/`
//! `libtensorflowlite_c.a`, `libtensorflow-lite.a`, and their Abseil
//! / Ruy / FlatBuffers / farmhash / fft2d / gemmlowp transitive deps).
//!
//! Code idiom: mirrors `crates/litert-runtime-native/src/lib.rs` (in
//! this repo) — same `Guest` / FFI extern shape, WIT-first error
//! mapping. The native crate is the wasmtime-side implementation of
//! the same primitive; this crate is the wasm-side implementation.
//!
//! ## Delegate arms in Phase 4.5
//!
//! * `cpu`      — CPU reference-kernels interpreter. Base build.
//! * `xnnpack`  — Returns `unsupported` in base build (Phase 5 lane
//!                adds the XNNPACK archive link and toggles this
//!                arm on via a build.rs cfg).
//! * `gpu-auto` — Returns `unsupported`. Phase 6+ (GPU-in-wasm).
//! * `ml-drift` — Returns `unsupported`. Phase 6+ (browser:webgpu).

// -- WasmOS provider-manifest custom section --------------------------
// Gated on `target_family = "wasm"` because `link_section` on macOS /
// ELF hosts wants a segment,section pair; the custom-section semantics
// only apply on the wasm target. Same shape as `tvm-runtime-component`.
#[cfg(target_family = "wasm")]
#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

// Wasm-target guest impl. Gated so `cargo build` on a native host
// (which doesn't run cargo-component and therefore has no generated
// `src/bindings.rs`) compiles the crate as an empty rlib.
#[cfg(target_family = "wasm")]
mod component {
    #[allow(warnings)]
    mod bindings {
        wit_bindgen::generate!({
            world: "litert-runtime-component",
            path: "wit",
            generate_all,
        });
    }

    use std::ffi::{c_char, c_void, CStr};

    use bindings::exports::host::litert_runtime::runtime::{
        Delegate, Guest, GuestSession, NamedTensor, RuntimeError, Session, Tensor, TensorData,
    };

    // ── TFLite C API types (subset the runtime uses) ────────────────
    //
    // Hand-transcribed from `tflite/c/c_api.h` and `tflite/c/common.h`.
    // Kept as opaque handles (`*mut c_void` typedefs) plus a small
    // `TfLiteStatus` / `TfLiteType` enum surface — the LiteRT native
    // crate uses bindgen output, but bindgen doesn't play well with
    // wasm targets (no libclang at wasm-cross-compile time), so we
    // hand-transcribe here. Same discipline as tvm-runtime-component
    // in cognition.
    //
    // ABI: opaque struct pointers, so field layout is irrelevant here.
    // Enums use i32 storage matching TFLite's C API convention.
    type TfLiteModel = c_void;
    type TfLiteInterpreter = c_void;
    type TfLiteInterpreterOptions = c_void;
    type TfLiteTensor = c_void;

    #[allow(non_camel_case_types, dead_code)]
    #[repr(i32)]
    #[derive(Copy, Clone, PartialEq, Eq, Debug)]
    enum TfLiteStatus {
        kTfLiteOk = 0,
        kTfLiteError = 1,
        kTfLiteDelegateError = 2,
        kTfLiteApplicationError = 3,
        kTfLiteDelegateDataNotFound = 4,
        kTfLiteDelegateDataWriteError = 5,
        kTfLiteDelegateDataReadError = 6,
        kTfLiteUnresolvedOps = 7,
        kTfLiteCancelled = 8,
        kTfLiteOutputShapeNotKnown = 9,
    }

    #[allow(non_camel_case_types, dead_code)]
    #[repr(i32)]
    #[derive(Copy, Clone, PartialEq, Eq, Debug)]
    enum TfLiteType {
        kTfLiteNoType = 0,
        kTfLiteFloat32 = 1,
        kTfLiteInt32 = 2,
        kTfLiteUInt8 = 3,
        kTfLiteInt64 = 4,
        kTfLiteString = 5,
        kTfLiteBool = 6,
        kTfLiteInt16 = 7,
        kTfLiteComplex64 = 8,
        kTfLiteInt8 = 9,
        kTfLiteFloat16 = 10,
        kTfLiteFloat64 = 11,
        kTfLiteComplex128 = 12,
        kTfLiteUInt64 = 13,
        kTfLiteResource = 14,
        kTfLiteVariant = 15,
        kTfLiteUInt32 = 16,
        kTfLiteUInt16 = 17,
        kTfLiteInt4 = 18,
        kTfLiteBFloat16 = 19,
    }

    // Extern declarations for the TFLite C API subset the guest calls.
    // Link directives live in build.rs (rustc-link-lib) with
    // `+whole-archive` on the tensorflowlite_c archive so wasm-ld
    // pulls every TU in.
    extern "C" {
        fn TfLiteModelCreate(model_data: *const c_void, model_size: usize) -> *mut TfLiteModel;
        fn TfLiteModelDelete(model: *mut TfLiteModel);

        fn TfLiteInterpreterOptionsCreate() -> *mut TfLiteInterpreterOptions;
        fn TfLiteInterpreterOptionsDelete(options: *mut TfLiteInterpreterOptions);
        // Phase 5.2 threaded lane. Number-of-threads controls the CPU-
        // reference / Ruy thread pool fan-out. TFLite's C API accepts
        // `num_threads = -1` for "runtime default" (which is 1 for
        // CPU-reference kernels); values > 1 fan Ruy's matmul/conv
        // across `std::thread`s on wasm32-wasip1-threads.
        fn TfLiteInterpreterOptionsSetNumThreads(
            options: *mut TfLiteInterpreterOptions,
            num_threads: i32,
        );

        fn TfLiteInterpreterCreate(
            model: *mut TfLiteModel,
            options: *const TfLiteInterpreterOptions,
        ) -> *mut TfLiteInterpreter;
        fn TfLiteInterpreterDelete(interpreter: *mut TfLiteInterpreter);
        fn TfLiteInterpreterAllocateTensors(interpreter: *mut TfLiteInterpreter) -> TfLiteStatus;
        fn TfLiteInterpreterInvoke(interpreter: *mut TfLiteInterpreter) -> TfLiteStatus;

        fn TfLiteInterpreterGetInputTensorCount(interpreter: *const TfLiteInterpreter) -> i32;
        fn TfLiteInterpreterGetInputTensor(
            interpreter: *const TfLiteInterpreter,
            input_index: i32,
        ) -> *mut TfLiteTensor;
        fn TfLiteInterpreterGetOutputTensorCount(interpreter: *const TfLiteInterpreter) -> i32;
        fn TfLiteInterpreterGetOutputTensor(
            interpreter: *const TfLiteInterpreter,
            output_index: i32,
        ) -> *const TfLiteTensor;

        fn TfLiteTensorType(tensor: *const TfLiteTensor) -> TfLiteType;
        fn TfLiteTensorByteSize(tensor: *const TfLiteTensor) -> usize;
        fn TfLiteTensorNumDims(tensor: *const TfLiteTensor) -> i32;
        fn TfLiteTensorDim(tensor: *const TfLiteTensor, dim_index: i32) -> i32;
        fn TfLiteTensorName(tensor: *const TfLiteTensor) -> *const c_char;
        fn TfLiteTensorCopyFromBuffer(
            tensor: *mut TfLiteTensor,
            input_data: *const c_void,
            input_data_size: usize,
        ) -> TfLiteStatus;
        fn TfLiteTensorCopyToBuffer(
            tensor: *const TfLiteTensor,
            output_data: *mut c_void,
            output_data_size: usize,
        ) -> TfLiteStatus;
    }

    // ── XNNPACK delegate C API (Phase 5.1) ──────────────────────────
    //
    // Gated on `litert_xnnpack_linked` — the cfg emitted by build.rs
    // when the wasi-sdk build was produced with `--with-xnnpack` and
    // the resulting libXNNPACK.a / libxnnpack-delegate.a archives are
    // present. Without it, these extern refs are absent and wasm-ld
    // elides `TfLiteXNNPackDelegate*` from libtensorflow-lite.a's
    // `tflite_with_xnnpack_optional.cc.obj` (dead code — no strong
    // reference from the guest side).
    //
    // Mirrors `crates/litert-runtime-native/src/ffi.rs` extern block
    // (the wasmtime-side implementation of the same primitive).
    // Hand-transcribed from `tflite/delegates/xnnpack/xnnpack_delegate.h`:
    // opaque delegate pointer, options struct opaque here (we obtain
    // a fully-populated value via `TfLiteXNNPackDelegateOptionsDefault`
    // and hand it back to `TfLiteXNNPackDelegateCreate`).
    #[cfg(litert_xnnpack_linked)]
    #[repr(C)]
    #[derive(Copy, Clone)]
    struct TfLiteXNNPackDelegateOptions {
        // Padded opaque buffer sized generously for wasm32 (24
        // pointer-sized fields matches xnnpack_delegate.h @ pin
        // 8388bd7869; buffer at 128 bytes for slack in case the pin
        // moves minor).
        _opaque: [u8; 128],
    }

    #[cfg(litert_xnnpack_linked)]
    extern "C" {
        fn TfLiteXNNPackDelegateOptionsDefault() -> TfLiteXNNPackDelegateOptions;
        fn TfLiteXNNPackDelegateCreate(
            options: *const TfLiteXNNPackDelegateOptions,
        ) -> *mut c_void;
        fn TfLiteXNNPackDelegateDelete(delegate: *mut c_void);
        fn TfLiteInterpreterOptionsAddDelegate(
            options: *mut TfLiteInterpreterOptions,
            delegate: *mut c_void,
        );
    }

    // ── Session carrier ─────────────────────────────────────────────
    //
    // One `Session` resource maps to one interpreter + one owned
    // model + one owned options struct + owned model bytes. Drop
    // order matches TFLite's documented teardown: interpreter first
    // (releases per-op state), then options, then model, then bytes.
    pub struct LitertSession {
        interpreter: *mut TfLiteInterpreter,
        options: *mut TfLiteInterpreterOptions,
        model: *mut TfLiteModel,
        _model_bytes: Vec<u8>,
        /// Phase 5.1 XNNPACK delegate handle. Non-null iff
        /// `delegate::xnnpack` was requested AND the crate was built
        /// against a wasi-sdk that includes XNNPACK archives
        /// (cfg `litert_xnnpack_linked`). Owned — freed via
        /// `TfLiteXNNPackDelegateDelete` after the interpreter is
        /// destroyed (TFLite drops its ref to the delegate on
        /// interpreter delete).
        #[cfg(litert_xnnpack_linked)]
        xnnpack_delegate: *mut c_void,
    }

    impl Drop for LitertSession {
        fn drop(&mut self) {
            unsafe {
                // Order: interpreter first (releases per-op state,
                // including its ref to any attached delegate), then
                // delegate, then options, then model, then bytes (Vec
                // drop when the struct drops).
                if !self.interpreter.is_null() {
                    TfLiteInterpreterDelete(self.interpreter);
                }
                #[cfg(litert_xnnpack_linked)]
                if !self.xnnpack_delegate.is_null() {
                    TfLiteXNNPackDelegateDelete(self.xnnpack_delegate);
                }
                if !self.options.is_null() {
                    TfLiteInterpreterOptionsDelete(self.options);
                }
                if !self.model.is_null() {
                    TfLiteModelDelete(self.model);
                }
            }
        }
    }

    // ── Guest impl ──────────────────────────────────────────────────

    struct Component;
    #[cfg(target_family = "wasm")]
    bindings::export!(Component with_types_in bindings);

    impl Guest for Component {
        type Session = LitertSession;
    }

    impl GuestSession for LitertSession {
        fn load(
            program_bytes: Vec<u8>,
            delegate: Option<Delegate>,
        ) -> Result<Session, RuntimeError> {
            if program_bytes.is_empty() {
                return Err(RuntimeError::InvalidModel(
                    "program-bytes is empty".into(),
                ));
            }

            // Phase 5.1: `cpu` (base reference kernels) always works.
            // `xnnpack` works when the crate was built against a
            // wasi-sdk that includes libXNNPACK.a + friends (build.rs
            // emits `cfg(litert_xnnpack_linked)` when it finds them);
            // absent that, we return `unsupported`. GPU arms are
            // Phase 6+. Actual attachment happens after
            // TfLiteInterpreterOptionsCreate below.
            match delegate {
                None | Some(Delegate::Cpu) => {}
                Some(Delegate::Xnnpack) => {
                    #[cfg(not(litert_xnnpack_linked))]
                    return Err(RuntimeError::Unsupported(
                        "delegate::xnnpack requires the crate to be built against a \
                         wasi-sdk that includes libXNNPACK.a — rebuild via \
                         `bash scripts/build-wasi-sdk.sh --with-xnnpack` then \
                         `cargo component build -p litert-runtime-component`."
                            .into(),
                    ));
                }
                Some(Delegate::GpuAuto) => {
                    return Err(RuntimeError::Unsupported(
                        "delegate::gpu-auto is Phase 6+ (GPU-in-wasm decision)".into(),
                    ));
                }
                Some(Delegate::MlDrift) => {
                    return Err(RuntimeError::Unsupported(
                        "delegate::ml-drift is Phase 6+ (browser:webgpu wiring)".into(),
                    ));
                }
                Some(Delegate::Webgpu) => {
                    // The cognition-authored WebGPU delegate is a
                    // HOST-side downstream plugin — it hangs off
                    // the native `litert-runtime-native`'s
                    // `attach_delegate` via
                    // `TfLiteInterpreterOptionsAddDelegate`.  The
                    // wasm-static runtime cannot attach it: the
                    // delegate archive is a native (x86_64 / arm64)
                    // static library, not a wasm one.  Callers who
                    // want the WebGPU plugin path use
                    // `litert-native-host` (native LiteRT dylib on
                    // the host) with `LITERT_DELEGATE=webgpu`, not
                    // this static-in-wasm runtime.
                    return Err(RuntimeError::Unsupported(
                        "delegate::webgpu is host-side only — use litert-native-host \
                         (LITERT_DELEGATE=webgpu) rather than the wasm-static runtime"
                            .into(),
                    ));
                }
            }

            // SAFETY: model bytes live in the Vec, TfLiteModelCreate
            // borrows the buffer for the interpreter's lifetime.
            let model = unsafe {
                TfLiteModelCreate(program_bytes.as_ptr() as *const c_void, program_bytes.len())
            };
            if model.is_null() {
                return Err(RuntimeError::InvalidModel(
                    "TfLiteModelCreate returned null — bytes not a valid .tflite flatbuffer"
                        .into(),
                ));
            }

            let options = unsafe { TfLiteInterpreterOptionsCreate() };
            if options.is_null() {
                unsafe { TfLiteModelDelete(model) };
                return Err(RuntimeError::InternalError(
                    "TfLiteInterpreterOptionsCreate returned null".into(),
                ));
            }

            // Phase 5.2. Read LITERT_NUM_THREADS from the wasi
            // environment (populated by wasmtime --env or the
            // adapter's environ_get bridge). Default 1 preserves
            // Phase 4.5 base-build behaviour (single-threaded Ruy)
            // byte-for-byte. Values > 1 fan Ruy's CPU-reference
            // matmul/conv across std::thread instances — real
            // pthread_create fanout under wasm32-wasip1-threads,
            // silent no-op fallback on single-threaded targets where
            // libc++'s std::thread has no pthread backing.
            //
            // Reading via std::env::var routes through wasi-libc's
            // `getenv`, which the wasi_snapshot_preview1 `environ_get`
            // + `environ_sizes_get` imports back; those are furnished
            // by the p1->p2 adapter under wasmtime preview2 and by
            // wasmtime's native preview1 layer under `-S threads=y
            // -S preview2=n`. Both wire the process environment
            // through unchanged.
            let num_threads = std::env::var("LITERT_NUM_THREADS")
                .ok()
                .and_then(|s| s.parse::<i32>().ok())
                .filter(|n| *n >= 1)
                .unwrap_or(1);
            unsafe {
                TfLiteInterpreterOptionsSetNumThreads(options, num_threads);
            }

            // Phase 5.1 XNNPACK delegate attach. Only fires when both:
            //   1. `Delegate::Xnnpack` was requested at load
            //   2. build.rs found libXNNPACK.a and emitted
            //      cfg(litert_xnnpack_linked)
            // (Case where 1 without 2 was rejected in the `match delegate`
            // arm above; case where 2 without 1 skips delegate attach and
            // uses CPU-reference / Ruy kernels.)
            //
            // Mirrors `crates/litert-runtime-native/src/lib.rs`
            // attach_delegate() ordering.
            #[cfg(litert_xnnpack_linked)]
            let xnnpack_delegate: *mut c_void = if matches!(delegate, Some(Delegate::Xnnpack)) {
                unsafe {
                    let xnn_opts = TfLiteXNNPackDelegateOptionsDefault();
                    let handle = TfLiteXNNPackDelegateCreate(&xnn_opts);
                    if handle.is_null() {
                        TfLiteInterpreterOptionsDelete(options);
                        TfLiteModelDelete(model);
                        return Err(RuntimeError::InternalError(
                            "TfLiteXNNPackDelegateCreate returned null".into(),
                        ));
                    }
                    TfLiteInterpreterOptionsAddDelegate(options, handle);
                    handle
                }
            } else {
                std::ptr::null_mut()
            };

            let interpreter = unsafe { TfLiteInterpreterCreate(model, options) };
            if interpreter.is_null() {
                unsafe {
                    #[cfg(litert_xnnpack_linked)]
                    if !xnnpack_delegate.is_null() {
                        TfLiteXNNPackDelegateDelete(xnnpack_delegate);
                    }
                    TfLiteInterpreterOptionsDelete(options);
                    TfLiteModelDelete(model);
                }
                return Err(RuntimeError::InvalidModel(
                    "TfLiteInterpreterCreate returned null".into(),
                ));
            }

            let status = unsafe { TfLiteInterpreterAllocateTensors(interpreter) };
            if status != TfLiteStatus::kTfLiteOk {
                unsafe {
                    TfLiteInterpreterDelete(interpreter);
                    #[cfg(litert_xnnpack_linked)]
                    if !xnnpack_delegate.is_null() {
                        TfLiteXNNPackDelegateDelete(xnnpack_delegate);
                    }
                    TfLiteInterpreterOptionsDelete(options);
                    TfLiteModelDelete(model);
                }
                return Err(map_status(status, "TfLiteInterpreterAllocateTensors"));
            }

            Ok(Session::new(LitertSession {
                interpreter,
                options,
                model,
                _model_bytes: program_bytes,
                #[cfg(litert_xnnpack_linked)]
                xnnpack_delegate,
            }))
        }

        fn signature_names(&self) -> Vec<String> {
            // v0.1 exposes only the unnamed default signature — same
            // as litert-runtime-native. Multi-signature enumeration
            // requires reaching into the C++ side.
            vec![String::new()]
        }

        fn input_names(&self, signature: String) -> Result<Vec<String>, RuntimeError> {
            if !signature.is_empty() {
                return Err(RuntimeError::InvalidInput(format!(
                    "signature '{signature}' unknown (v0.1 only exposes the default signature)"
                )));
            }
            let count = unsafe { TfLiteInterpreterGetInputTensorCount(self.interpreter) };
            let mut out = Vec::with_capacity(count.max(0) as usize);
            for i in 0..count {
                let tensor = unsafe { TfLiteInterpreterGetInputTensor(self.interpreter, i) };
                if tensor.is_null() {
                    return Err(RuntimeError::InternalError(format!(
                        "TfLiteInterpreterGetInputTensor({i}) returned null"
                    )));
                }
                out.push(tensor_name_or_synth(tensor, "input", i as usize));
            }
            Ok(out)
        }

        fn output_names(&self, signature: String) -> Result<Vec<String>, RuntimeError> {
            if !signature.is_empty() {
                return Err(RuntimeError::InvalidInput(format!(
                    "signature '{signature}' unknown (v0.1 only exposes the default signature)"
                )));
            }
            let count = unsafe { TfLiteInterpreterGetOutputTensorCount(self.interpreter) };
            let mut out = Vec::with_capacity(count.max(0) as usize);
            for i in 0..count {
                let tensor: *const TfLiteTensor =
                    unsafe { TfLiteInterpreterGetOutputTensor(self.interpreter, i) };
                if tensor.is_null() {
                    return Err(RuntimeError::InternalError(format!(
                        "TfLiteInterpreterGetOutputTensor({i}) returned null"
                    )));
                }
                out.push(tensor_name_or_synth(tensor, "output", i as usize));
            }
            Ok(out)
        }

        fn run(
            &self,
            signature: String,
            inputs: Vec<NamedTensor>,
        ) -> Result<Vec<NamedTensor>, RuntimeError> {
            if !signature.is_empty() {
                return Err(RuntimeError::InvalidInput(format!(
                    "signature '{signature}' unknown (v0.1 only exposes the default signature)"
                )));
            }

            let count = unsafe { TfLiteInterpreterGetInputTensorCount(self.interpreter) };
            let count_usize = count.max(0) as usize;

            // Name→index resolution.
            let mut name_to_index: std::collections::HashMap<String, usize> =
                std::collections::HashMap::with_capacity(count_usize);
            for i in 0..count {
                let tensor = unsafe { TfLiteInterpreterGetInputTensor(self.interpreter, i) };
                let name = tensor_name_or_synth(tensor, "input", i as usize);
                name_to_index.insert(name, i as usize);
            }

            let mut filled = vec![false; count_usize];
            for nt in &inputs {
                let idx = match name_to_index.get(&nt.name) {
                    Some(&i) => i,
                    None => {
                        return Err(RuntimeError::InvalidInput(format!(
                            "unknown input name '{}' (expected one of {:?})",
                            nt.name,
                            name_to_index.keys().collect::<Vec<_>>()
                        )));
                    }
                };
                if filled[idx] {
                    return Err(RuntimeError::InvalidInput(format!(
                        "input '{}' supplied twice",
                        nt.name
                    )));
                }
                let dst = unsafe { TfLiteInterpreterGetInputTensor(self.interpreter, idx as i32) };
                if dst.is_null() {
                    return Err(RuntimeError::InternalError(format!(
                        "TfLiteInterpreterGetInputTensor({idx}) returned null"
                    )));
                }
                copy_into_tensor(dst, &nt.value.data, &nt.name)?;
                filled[idx] = true;
            }
            for (i, ok) in filled.iter().enumerate() {
                if !*ok {
                    return Err(RuntimeError::InvalidInput(format!(
                        "missing input at index {i}"
                    )));
                }
            }

            let status = unsafe { TfLiteInterpreterInvoke(self.interpreter) };
            if status != TfLiteStatus::kTfLiteOk {
                return Err(map_status(status, "invoke"));
            }

            let out_count = unsafe { TfLiteInterpreterGetOutputTensorCount(self.interpreter) };
            let mut out: Vec<NamedTensor> = Vec::with_capacity(out_count.max(0) as usize);
            for i in 0..out_count {
                let tensor: *const TfLiteTensor =
                    unsafe { TfLiteInterpreterGetOutputTensor(self.interpreter, i) };
                if tensor.is_null() {
                    return Err(RuntimeError::InternalError(format!(
                        "TfLiteInterpreterGetOutputTensor({i}) returned null"
                    )));
                }
                let name = tensor_name_or_synth(tensor, "output", i as usize);
                let value = snapshot_tensor(tensor, &name)?;
                out.push(NamedTensor { name, value });
            }
            Ok(out)
        }
    }

    // ── helpers ─────────────────────────────────────────────────────

    fn map_status(status: TfLiteStatus, ctx: &str) -> RuntimeError {
        use TfLiteStatus as S;
        match status {
            S::kTfLiteOk => RuntimeError::InternalError(format!(
                "{ctx}: mapped kTfLiteOk as error (bug in caller)"
            )),
            S::kTfLiteError => {
                if ctx.starts_with("execute ") || ctx.starts_with("invoke") {
                    RuntimeError::ExecutionFailed(format!("{ctx}: kTfLiteError"))
                } else {
                    RuntimeError::InternalError(format!("{ctx}: kTfLiteError"))
                }
            }
            S::kTfLiteDelegateError => {
                RuntimeError::ExecutionFailed(format!("{ctx}: kTfLiteDelegateError"))
            }
            S::kTfLiteApplicationError => {
                RuntimeError::InvalidInput(format!("{ctx}: kTfLiteApplicationError"))
            }
            S::kTfLiteUnresolvedOps => {
                RuntimeError::Unsupported(format!("{ctx}: kTfLiteUnresolvedOps"))
            }
            S::kTfLiteCancelled => {
                RuntimeError::ExecutionFailed(format!("{ctx}: kTfLiteCancelled"))
            }
            S::kTfLiteOutputShapeNotKnown => {
                RuntimeError::InvalidModel(format!("{ctx}: kTfLiteOutputShapeNotKnown"))
            }
            other => RuntimeError::InternalError(format!("{ctx}: {other:?}")),
        }
    }

    fn copy_into_tensor(
        dst: *mut TfLiteTensor,
        data: &TensorData,
        input_name: &str,
    ) -> Result<(), RuntimeError> {
        use TfLiteType as T;
        let (bytes, expected_ty): (&[u8], T) = match data {
            TensorData::Float32(v) => (bytes_of(v.as_slice()), T::kTfLiteFloat32),
            TensorData::Float16(v) => (bytes_of(v.as_slice()), T::kTfLiteFloat16),
            TensorData::Int32(v) => (bytes_of(v.as_slice()), T::kTfLiteInt32),
            TensorData::Int64(v) => (bytes_of(v.as_slice()), T::kTfLiteInt64),
            TensorData::Uint8(v) => (bytes_of(v.as_slice()), T::kTfLiteUInt8),
            TensorData::Int8(v) => (bytes_of(v.as_slice()), T::kTfLiteInt8),
        };

        let actual_ty = unsafe { TfLiteTensorType(dst) };
        if actual_ty != expected_ty {
            return Err(RuntimeError::InvalidInput(format!(
                "input '{input_name}': dtype mismatch — WIT payload is {expected_ty:?}, \
                 TfLite tensor is {actual_ty:?}"
            )));
        }
        let expected_bytes = unsafe { TfLiteTensorByteSize(dst) };
        if bytes.len() != expected_bytes {
            return Err(RuntimeError::InvalidInput(format!(
                "input '{input_name}': byte-size mismatch — WIT payload is {} bytes, \
                 TfLite tensor expects {} bytes",
                bytes.len(),
                expected_bytes
            )));
        }
        let status = unsafe {
            TfLiteTensorCopyFromBuffer(dst, bytes.as_ptr() as *const c_void, bytes.len())
        };
        if status != TfLiteStatus::kTfLiteOk {
            return Err(map_status(status, "TfLiteTensorCopyFromBuffer"));
        }
        Ok(())
    }

    fn snapshot_tensor(
        src: *const TfLiteTensor,
        output_name: &str,
    ) -> Result<Tensor, RuntimeError> {
        use TfLiteType as T;
        let ty = unsafe { TfLiteTensorType(src) };
        let n_dims = unsafe { TfLiteTensorNumDims(src) };
        if n_dims < 0 {
            return Err(RuntimeError::InternalError(format!(
                "output '{output_name}': TfLiteTensorNumDims returned {n_dims}"
            )));
        }
        let shape: Vec<u32> = (0..n_dims)
            .map(|i| unsafe { TfLiteTensorDim(src, i) } as u32)
            .collect();
        let byte_size = unsafe { TfLiteTensorByteSize(src) };

        macro_rules! extract {
            ($elem_ty:ty, $arm:ident) => {{
                let elem_size = std::mem::size_of::<$elem_ty>();
                if byte_size % elem_size != 0 {
                    return Err(RuntimeError::InternalError(format!(
                        "output '{output_name}': byte-size {byte_size} not multiple of {elem_size}"
                    )));
                }
                let numel = byte_size / elem_size;
                let mut buf: Vec<$elem_ty> = vec![Default::default(); numel];
                let status = unsafe {
                    TfLiteTensorCopyToBuffer(src, buf.as_mut_ptr() as *mut c_void, byte_size)
                };
                if status != TfLiteStatus::kTfLiteOk {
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
                return Err(RuntimeError::Unsupported(format!(
                    "output '{output_name}': tensor dtype {other:?} not in the six-arm \
                     joint tensor-data contract"
                )));
            }
        };

        Ok(Tensor { shape, data })
    }

    fn bytes_of<T: Copy>(slice: &[T]) -> &[u8] {
        unsafe {
            std::slice::from_raw_parts(
                slice.as_ptr() as *const u8,
                std::mem::size_of_val(slice),
            )
        }
    }

    fn tensor_name_or_synth(
        tensor: *const TfLiteTensor,
        kind: &str,
        idx: usize,
    ) -> String {
        if tensor.is_null() {
            return format!("{kind}_{idx}");
        }
        let cstr = unsafe { TfLiteTensorName(tensor) };
        if cstr.is_null() {
            return format!("{kind}_{idx}");
        }
        let s = unsafe { CStr::from_ptr(cstr) };
        let owned = s.to_string_lossy().into_owned();
        if owned.is_empty() {
            format!("{kind}_{idx}")
        } else {
            owned
        }
    }
}
