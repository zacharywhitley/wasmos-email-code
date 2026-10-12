//! `wasi-nn-openvino-component` — cognition's FIFTH satisfier for
//! the standard `wasi:nn@0.2.0-rc-2024-10-28` machine-learning
//! inference interface (siblings: `wasi-nn-tvm-component`,
//! `wasi-nn-ort-component`, `wasi-nn-executorch-component`,
//! `wasi-nn-litert-component`). Backed by the Phase 2N Layer-1
//! `host:openvino-runtime` primitive
//! (`wit-packages/host-openvino-runtime/`) which `wac plug`
//! resolves onto the browser-lane `openvino-runtime-wasm-component`
//! (wasi-sdk-built OpenVINO C++ inside a wasm component) or the
//! native-lane `cognition-openvino-adapter-host` satisfier.
//!
//! Phase 2N slice 3 of the OpenVINO integration (see
//! `docs/spec/cognition-openvino.md` §0.3 + §65.2).
//!
//! ## Shape and lineage
//!
//! Sibling in shape to `crates/wasi-nn-ort-component/`: same
//! physical layout, same wasm-gated `Guest` impl idiom, same
//! WIT-first error mapping discipline. Differs only in the seam
//! it satisfies at the compute side:
//!
//!   * `wasi-nn-ort-component` imports `host:onnx-runtime`.
//!   * `wasi-nn-openvino-component` imports
//!     `host:openvino-runtime` — this crate.
//!
//! Both accept `onnx` graph bytes and dispatch to their respective
//! runtime's session-load path. A wasi:nn consumer's source code
//! is identical against either satisfier — the backend choice
//! lives in the composition, not the code.
//!
//! ## Encoding-arm decision
//!
//! wasi:nn's `graph-encoding` enum has an `onnx` arm; OpenVINO's
//! `ov_core_read_model_from_memory_buffer` parses ONNX natively.
//! Two arms are accepted:
//!
//!   * `onnx` — raw ONNX bytes. Passed straight to
//!     `host:openvino-runtime.session::load`.
//!   * `autodetect` — first-byte peek dispatches to the ONNX path
//!     if the bytes look like ONNX (protobuf-varint `0x08` for
//!     `model_version`), otherwise `invalid-encoding`. `autodetect`
//!     lets a backend-neutral consumer pass a single encoding
//!     regardless of the composed satisfier.
//!
//! All other encoding arms (`tensorflow`, `pytorch`, `openvinoir`,
//! `tensorflowlite`, `ggml`, `autoencoder`) return
//! `unsupported-operation` with a per-arm message. OpenVINO IR
//! support (`.xml` + `.bin`) is a follow-on that would need the
//! multi-file `graph-builder` list to pass through as-is; this
//! first cut accepts single-blob loads only.
//!
//! ## Session lifetime
//!
//! Each `graph::load` call resolves to one `AdapterGraph` wrapping
//! one `host:openvino-runtime.session`. Graph state lives inside
//! an `Rc<GraphInner>`; the `GraphExecutionContext` shares the
//! same `Rc` so `compute()` reaches the session without exposing
//! the resource-rep pointer through unstable wit-bindgen APIs.
//!
//! No session cache and no canonical load-order enforcement:
//! OpenVINO's `session::load` is self-contained (each session
//! encapsulates the compiled model without cross-session prefix
//! routing).
//!
//! ## Native input/output names — no sidecar
//!
//! `session::input-names()` / `session::output-names()` return
//! the declared graph I/O in the declared order — no
//! `graph-io.json` sidecar needed.
//!
//! ## Variant tagging
//!
//! The `WASI_NN_OPENVINO_VARIANT=cpu|gpu|npu|auto` env var at
//! build time emits `cfg(wasi_nn_variant_cpu)` / etc. — see
//! `build.rs`. No code branches on these gates today; they exist
//! so future variant-specific behavior (device string selection,
//! per-variant manifest enhancement tags) can land additively.

// -- WasmOS provider-manifest custom section --------------------------
// ADR-0001 (Decided #3): WasmOS's resolver reads a
// `wasmos-provider-manifest` blob from whichever carrier a component
// ships it in. For a `.wasm` component that carrier is a Wasm custom
// section of the same name. Gated on `target_family = "wasm"` because
// `link_section` on macOS / ELF hosts wants a segment,section pair;
// the custom-section semantics only apply on the wasm target. Same
// shape as `wasi-nn-tvm-component/src/lib.rs`.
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
            world: "wasi-nn-openvino-component",
            path: "wit",
            generate_all,
        });
    }

    use std::rc::Rc;

    // wasi:nn export surfaces. The four interfaces (`tensor`, `graph`,
    // `inference`, `errors`) each own a `Guest` trait the satisfier
    // implements plus resource `GuestX` traits for the resources they
    // declare.
    use bindings::exports::wasi::nn::errors::{
        Error as ErrorRes, ErrorCode, Guest as ErrorsGuest, GuestError,
    };
    use bindings::exports::wasi::nn::graph::{
        ExecutionTarget, Graph as GraphRes, GraphBuilder, GraphEncoding, Guest as GraphGuest,
        GuestGraph,
    };
    use bindings::exports::wasi::nn::inference::{
        GraphExecutionContext as GraphExecutionContextRes, Guest as InferenceGuest,
        GuestGraphExecutionContext, NamedTensor,
    };
    use bindings::exports::wasi::nn::tensor::{
        Guest as TensorGuest, GuestTensor, Tensor as TensorRes, TensorData, TensorDimensions,
        TensorType,
    };

    // host:openvino-runtime import (the Phase 2N Layer-1 OpenVINO
    // primitive `wac plug` fans out to the composed openvino-
    // runtime-wasm-component at compose time on the browser lane,
    // or the native cognition-openvino-adapter-host satisfier on
    // the native lane).
    use bindings::host::openvino_runtime::runtime as ov;

    // ── errors ────────────────────────────────────────────────────────
    //
    // Adapter-owned error struct. Constructed via `AdapterError::*`
    // named constructors from every failure site in the crate; the
    // wasi:nn `error` resource wraps this and its `code()` / `data()`
    // methods return the fields directly.
    //
    // Full mapping table between ORT failure classes and wasi:nn
    // arms: docs/milestone-17-api-mapping.md §3e.

    pub struct AdapterError {
        code: ErrorCode,
        data: String,
    }

    impl AdapterError {
        fn new(code: ErrorCode, data: impl Into<String>) -> Self {
            Self {
                code,
                data: data.into(),
            }
        }

        fn invalid_argument(msg: impl Into<String>) -> Self {
            Self::new(ErrorCode::InvalidArgument, msg)
        }

        fn invalid_encoding(msg: impl Into<String>) -> Self {
            Self::new(ErrorCode::InvalidEncoding, msg)
        }

        fn unsupported_operation(msg: impl Into<String>) -> Self {
            Self::new(ErrorCode::UnsupportedOperation, msg)
        }

        fn not_found(msg: impl Into<String>) -> Self {
            Self::new(ErrorCode::NotFound, msg)
        }

        fn runtime_error(msg: impl Into<String>) -> Self {
            Self::new(ErrorCode::RuntimeError, msg)
        }

        #[allow(dead_code)] // reserved for a future panic-catch path.
        fn unknown(msg: impl Into<String>) -> Self {
            Self::new(ErrorCode::Unknown, msg)
        }

        fn into_wasi(self) -> ErrorRes {
            ErrorRes::new(self)
        }
    }

    /// Map `host:openvino-runtime.runtime-error` variants onto
    /// wasi:nn's `error-code` per docs/milestone-17-api-mapping.md §3e. Same
    /// arms as `host:tvm-runtime.runtime-error` (both were designed
    /// against the same portable-runtime shape); the coercion table
    /// is identical to M16's.
    ///
    ///   * `InvalidModel(msg)` → `invalid-encoding` — ORT couldn't
    ///     parse the bytes as an ONNX graph. Encoding-level failure.
    ///   * `InvalidInput(msg)` → `invalid-argument` — ORT rejected
    ///     the input tensor shape/dtype/name.
    ///   * `ExecutionFailed(msg)` → `runtime-error` — graph parsed and
    ///     dispatched but a kernel raised during execution.
    ///   * `Unsupported(msg)` → `unsupported-operation` — the composed
    ///     ORT-wasm variant doesn't ship the required kernel or op.
    ///   * `InternalError(msg)` → `unknown` — host-side allocation /
    ///     I/O / unexpected state.
    fn ov_err_to_adapter(context: &str, e: ov::RuntimeError) -> AdapterError {
        match e {
            ov::RuntimeError::InvalidModel(s) => {
                AdapterError::invalid_encoding(format!("{context}: ov invalid-model: {s}"))
            }
            ov::RuntimeError::InvalidInput(s) => {
                AdapterError::invalid_argument(format!("{context}: ov invalid-input: {s}"))
            }
            ov::RuntimeError::ExecutionFailed(s) => {
                AdapterError::runtime_error(format!("{context}: ov execution-failed: {s}"))
            }
            ov::RuntimeError::Unsupported(s) => {
                AdapterError::unsupported_operation(format!("{context}: ov unsupported: {s}"))
            }
            ov::RuntimeError::InternalError(s) => {
                AdapterError::unknown(format!("{context}: ov internal-error: {s}"))
            }
        }
    }

    // ── tensor helpers ────────────────────────────────────────────────
    //
    // The wasi:nn `tensor-data` is a raw `list<u8>` — the element
    // interpretation is carried by the sibling `tensor-type` enum.
    // Every conversion between wasi:nn's byte payload and
    // `host:openvino-runtime.tensor-data` (a typed variant of `list<T>`)
    // funnels through this module.
    //
    // Byte-count invariant per docs/milestone-17-api-mapping.md §3a:
    // `wasi_tensor.data.len() == product(wasi_tensor.dimensions) *
    // sizeof(wasi_tensor.ty)`.

    /// Element byte width for each wasi:nn tensor-type arm.
    fn sizeof_ty(ty: TensorType) -> usize {
        match ty {
            TensorType::Fp16 | TensorType::Bf16 => 2,
            TensorType::Fp32 | TensorType::I32 => 4,
            TensorType::Fp64 | TensorType::I64 => 8,
            TensorType::U8 => 1,
        }
    }

    /// Debug tag for a wasi:nn tensor-type — used in error messages so
    /// consumers can see the offending type in text.
    fn ty_tag(ty: TensorType) -> &'static str {
        match ty {
            TensorType::Fp16 => "FP16",
            TensorType::Fp32 => "FP32",
            TensorType::Fp64 => "FP64",
            TensorType::Bf16 => "BF16",
            TensorType::U8 => "U8",
            TensorType::I32 => "I32",
            TensorType::I64 => "I64",
        }
    }

    /// `product(dims) * sizeof(ty)` — expected byte payload length for
    /// a wasi:nn tensor with the given dimensions and element type.
    fn expected_byte_len(dims: &[u32], ty: TensorType) -> Option<usize> {
        let mut prod: usize = 1;
        for &d in dims {
            prod = prod.checked_mul(d as usize)?;
        }
        prod.checked_mul(sizeof_ty(ty))
    }

    /// Reinterpret a `&[u8]` slice as a typed element list. wasm32
    /// is exclusively little-endian, so from_le_bytes is a no-op
    /// reinterpret; the whole decode collapses to one memcpy.
    /// Mirrors the wasi-nn-ort-component optimization; same SAFETY
    /// argument (capacity derived from exact byte count, set_len
    /// only after the copy completes).
    macro_rules! le_decode {
        ($bytes:expr, $ty:ty, $chunk:expr) => {{
            let bytes: &[u8] = $bytes;
            debug_assert_eq!(std::mem::size_of::<$ty>(), $chunk);
            let n = bytes.len() / $chunk;
            let mut out: Vec<$ty> = Vec::with_capacity(n);
            // SAFETY: see the docstring on le_decode!.
            unsafe {
                std::ptr::copy_nonoverlapping(
                    bytes.as_ptr(),
                    out.as_mut_ptr() as *mut u8,
                    n * $chunk,
                );
                out.set_len(n);
            }
            out
        }};
    }

    /// Serialize a `&[T]` back to the wasi:nn byte payload — little-
    /// endian, row-major. Symmetric memcpy to le_decode! above.
    macro_rules! le_encode {
        ($values:expr, $chunk:expr) => {{
            let values = $values;
            let n = values.len();
            let mut out: Vec<u8> = Vec::with_capacity(n * $chunk);
            // SAFETY: matches le_decode! in the reverse direction;
            // $chunk MUST equal size_of::<element type of $values>()
            // at every call site.
            unsafe {
                std::ptr::copy_nonoverlapping(
                    values.as_ptr() as *const u8,
                    out.as_mut_ptr(),
                    n * $chunk,
                );
                out.set_len(n * $chunk);
            }
            out
        }};
    }

    /// Adapter-owned wasi:nn `tensor` state. wasi:nn tensors are
    /// *value-shaped* — dimensions + type + raw byte data are held
    /// verbatim; the translation to `host:openvino-runtime.tensor`
    /// happens inside `compute()`, not at tensor construction time.
    pub struct AdapterTensor {
        dims: TensorDimensions,
        ty: TensorType,
        data: TensorData,
    }

    // ── loaded graph state ────────────────────────────────────────────
    //
    // Split into inner state + `Rc` handle so the `AdapterGraph`
    // resource (owned by the wasi:nn `graph` resource) and the
    // `AdapterExecContext` resource (owned by the wasi:nn
    // `graph-execution-context` resource) can share the same
    // `ov::Session` without exposing wit-bindgen's resource-rep
    // pointer. `ov::Session` itself is a wit-bindgen imported
    // resource — not Clone — so any shared access has to route
    // through `Rc<GraphInner>`.

    pub struct GraphInner {
        pub session: ov::Session,
        /// The `execution-target` the caller passed at `load` time.
        /// Bound per-graph per plan §5.13 (wasi:nn does not allow
        /// hot-swap on a live graph).
        #[allow(dead_code)]
        pub target: ExecutionTarget,
    }

    /// The wasi:nn `graph` resource body. Wraps an `Rc<GraphInner>`
    /// so `init-execution-context()` can hand the session off to the
    /// new context without cloning it (the imported resource is not
    /// Clone).
    pub struct AdapterGraph {
        pub inner: Rc<GraphInner>,
    }

    /// The wasi:nn `graph-execution-context` resource body. Shares
    /// state with the parent graph via `Rc<GraphInner>`; per-context
    /// frame state (input/output buffers) is transient — allocated
    /// per `compute()` call, dropped after return.
    pub struct AdapterExecContext {
        pub graph: Rc<GraphInner>,
    }

    // ── encoding dispatch ─────────────────────────────────────────────
    //
    // Per docs/milestone-17-api-mapping.md §4. Two arms accepted:
    //   * `onnx` — raw ONNX bytes; hand to session::load directly.
    //   * `autodetect` — first-byte peek. ONNX serialized models start
    //     with `0x08` (protobuf varint tag `1 << 3 | 0` for the
    //     `ir_version` field in ModelProto). Other bytes → invalid-
    //     encoding.
    //
    // All other encoding arms → unsupported-operation with a message.

    /// True if the bytes look like an ONNX serialized model.
    ///
    /// ONNX ModelProto is protobuf; the first field (`ir_version`,
    /// tag 1, wire-type VARINT) serializes to `0x08` as the first
    /// byte — protobuf field tags are `(field_number << 3) |
    /// wire_type` = `(1 << 3) | 0` = `0x08`. This is deterministic
    /// for any well-formed ONNX file. If a producer emits fields out
    /// of tag-number order the header still starts with the smallest
    /// tag byte first in practice (protobuf recommends serializing
    /// in tag order); the fast-path assumption is that ONNX files
    /// canonically start with `0x08`.
    fn looks_like_onnx(bytes: &[u8]) -> bool {
        bytes.first() == Some(&0x08)
    }

    /// Device string handed to `ov::Session::load` on every load
    /// call.  Read from `COGNITION_WASI_NN_OPENVINO_DEVICE`; default
    /// `"CPU"`.  Values pass through opaque to the Layer-1 primitive
    /// — `"CPU"` / `"GPU"` / `"GPU.0"` / `"NPU"` / `"AUTO"` /
    /// `"HETERO:GPU,CPU"` are all valid.  Cognition's planner
    /// picks the string upstream; this crate is passthrough.
    fn device_string() -> String {
        std::env::var("COGNITION_WASI_NN_OPENVINO_DEVICE")
            .unwrap_or_else(|_| "CPU".into())
    }

    fn load_onnx_bytes(
        bytes: &[u8],
        target: ExecutionTarget,
    ) -> Result<AdapterGraph, AdapterError> {
        // OpenVINO's session::load takes the device string
        // alongside the model bytes — that's the primary shape
        // difference vs the ORT sibling's single-arg load.
        let session = ov::Session::load(bytes, &device_string())
            .map_err(|e| ov_err_to_adapter("session::load", e))?;
        Ok(AdapterGraph {
            inner: Rc::new(GraphInner { session, target }),
        })
    }

    // ── input marshaling (wasi:nn tensor → ort tensor) ────────────────
    //
    // Per docs/milestone-17-api-mapping.md §3b + §6a. Compared to
    // M16's TVM adapter this is significantly simpler: ORT accepts
    // the same dtype set wasi:nn declares (FP16/FP32/I32/I64/U8) with
    // no coercion needed. FP64 and BF16 are not in the ORT variant
    // enum so they fast-reject as unsupported. int8 has no wasi:nn
    // arm and no bridge is possible here.

    fn build_ov_input(
        name: &str,
        wasi: AdapterTensor,
    ) -> Result<ov::NamedTensor, AdapterError> {
        let AdapterTensor { dims, ty, data } = wasi;

        // Byte-length invariant.
        let expected = expected_byte_len(&dims, ty).ok_or_else(|| {
            AdapterError::invalid_argument(format!(
                "input '{name}': dimension product overflow"
            ))
        })?;
        if data.len() != expected {
            return Err(AdapterError::invalid_argument(format!(
                "input '{name}': data length {} != product(dims) * sizeof({}) = {expected}",
                data.len(),
                ty_tag(ty)
            )));
        }

        // Fast-reject unsupported dtypes: ORT variant enum has no
        // FP64/BF16 arms.
        let ov_data = match ty {
            TensorType::Fp32 => ov::TensorData::Float32(le_decode!(&data, f32, 4)),
            TensorType::Fp16 => ov::TensorData::Float16(le_decode!(&data, u16, 2)),
            TensorType::I32 => ov::TensorData::Int32(le_decode!(&data, i32, 4)),
            TensorType::I64 => ov::TensorData::Int64(le_decode!(&data, i64, 8)),
            TensorType::U8 => ov::TensorData::Uint8(data),
            TensorType::Fp64 | TensorType::Bf16 => {
                return Err(AdapterError::invalid_argument(format!(
                    "input '{name}': tensor-type {} not supported by \
                     wasi-nn-openvino satisfier (host:openvino-runtime.tensor-data has \
                     no float64/bfloat16 arm)",
                    ty_tag(ty)
                )));
            }
        };

        Ok(ov::NamedTensor {
            name: name.to_string(),
            value: ov::Tensor {
                shape: dims,
                data: ov_data,
            },
        })
    }

    // ── output marshaling (ort tensor → wasi:nn tensor) ───────────────
    //
    // Per docs/milestone-17-api-mapping.md §6c. ORT's `tensor-data`
    // variants map onto wasi:nn's `tensor-type` enum one-to-one for
    // the arms that both share; int8 has no wasi:nn arm and returns
    // runtime-error (defensive — cognition's expected models emit
    // float32 / int64 outputs).

    fn build_wasi_output(
        pos: usize,
        name: &str,
        ov_tensor: ov::Tensor,
    ) -> Result<(String, AdapterTensor), AdapterError> {
        let ov::Tensor { shape, data } = ov_tensor;
        let (ty, bytes) = match data {
            ov::TensorData::Float32(v) => (TensorType::Fp32, le_encode!(v, 4)),
            ov::TensorData::Float16(v) => (TensorType::Fp16, le_encode!(v, 2)),
            ov::TensorData::Int32(v) => (TensorType::I32, le_encode!(v, 4)),
            ov::TensorData::Int64(v) => (TensorType::I64, le_encode!(v, 8)),
            ov::TensorData::Uint8(v) => (TensorType::U8, v),
            ov::TensorData::Int8(v) => {
                return Err(AdapterError::runtime_error(format!(
                    "output '{name}' (position {pos}): dtype int8 has no \
                     wasi:nn/tensor.tensor-type arm; graph list length {}",
                    v.len()
                )));
            }
        };
        Ok((
            name.to_string(),
            AdapterTensor {
                dims: shape,
                ty,
                data: bytes,
            },
        ))
    }

    // ── compute inner loop ────────────────────────────────────────────
    //
    // Full mechanism at docs/milestone-17-api-mapping.md §6.
    //
    // Compared to M16.6 this is much thinner: OpenVINO tracks input
    // and output names natively (no graph-io.json sidecar), so name
    // resolution is a straight pass-through of the caller's wasi:nn
    // `named-tensor.name` into `host:openvino-runtime.named-tensor.name`.
    // The ORT session then does its own name-based lookup at
    // `run()`.
    //
    // NOTE on the input side: wasi:nn's `named-tensor = tuple<string,
    // tensor>` on the compute input path is an owned tensor resource.
    // wit-bindgen exposes owned exported resources with an
    // `.into_inner::<T>()` accessor that consumes the resource and
    // returns the `T` the guest owned. We use that to pull the
    // `AdapterTensor` out of each wasi:nn `tensor` resource in the
    // input list.

    fn compute_inner(
        graph: &GraphInner,
        inputs: Vec<NamedTensor>,
    ) -> Result<Vec<NamedTensor>, AdapterError> {
        // Ask ORT for the graph's declared input count so we can
        // reject count mismatches early with a clear message. ORT
        // will also reject at `session::run` if names don't match —
        // but a pre-flight count check gives a better error class.
        let expected_input_names: Vec<String> = graph.session.input_names();
        let expected_input_count = expected_input_names.len();

        if inputs.len() != expected_input_count {
            return Err(AdapterError::invalid_argument(format!(
                "expected {expected_input_count} inputs (graph declares: {:?}), got {}",
                expected_input_names,
                inputs.len()
            )));
        }

        // Build the ov::NamedTensor list. Note: ORT's `run` is
        // order-insensitive on the input side (per host-onnx-runtime
        // WIT: "Order in either list is not significant") — the ORT
        // session does its own name-based lookup — so we pass inputs
        // through in caller order. Missing / duplicate names surface
        // as ORT-side invalid-input which maps to wasi:nn
        // invalid-argument via ov_err_to_adapter.
        let mut ov_inputs: Vec<ov::NamedTensor> = Vec::with_capacity(inputs.len());
        for (name, wasi_tensor_res) in inputs {
            let wasi_tensor: AdapterTensor = wasi_tensor_res.into_inner::<AdapterTensor>();
            ov_inputs.push(build_ov_input(&name, wasi_tensor)?);
        }

        let ov_outputs = graph
            .session
            .run(&ov_inputs)
            .map_err(|e| ov_err_to_adapter("session::run", e))?;

        // Marshal outputs back to wasi:nn named-tensors. Names come
        // directly from ORT — no positional fallback needed since
        // the ORT session always returns names natively.
        let mut named: Vec<NamedTensor> = Vec::with_capacity(ov_outputs.len());
        for (pos, ov::NamedTensor { name, value }) in ov_outputs.into_iter().enumerate() {
            let (out_name, adapter) = build_wasi_output(pos, &name, value)?;
            named.push((out_name, TensorRes::new(adapter)));
        }

        Ok(named)
    }

    // ── satisfier ─────────────────────────────────────────────────────

    struct Component;

    // wasi:nn/tensor exports
    impl TensorGuest for Component {
        type Tensor = AdapterTensor;
    }

    impl GuestTensor for AdapterTensor {
        fn new(dimensions: TensorDimensions, ty: TensorType, data: TensorData) -> Self {
            AdapterTensor {
                dims: dimensions,
                ty,
                data,
            }
        }

        fn dimensions(&self) -> TensorDimensions {
            self.dims.clone()
        }

        fn ty(&self) -> TensorType {
            self.ty
        }

        fn data(&self) -> TensorData {
            self.data.clone()
        }
    }

    // wasi:nn/errors exports
    impl ErrorsGuest for Component {
        type Error = AdapterError;
    }

    impl GuestError for AdapterError {
        fn code(&self) -> ErrorCode {
            self.code
        }

        fn data(&self) -> String {
            self.data.clone()
        }
    }

    // wasi:nn/graph exports
    impl GraphGuest for Component {
        type Graph = AdapterGraph;

        fn load(
            builder: Vec<GraphBuilder>,
            encoding: GraphEncoding,
            target: ExecutionTarget,
        ) -> Result<GraphRes, ErrorRes> {
            // 1. Reject Tpu fast — cognition has no TPU pipeline.
            if matches!(target, ExecutionTarget::Tpu) {
                return Err(AdapterError::unsupported_operation(
                    "execution-target::tpu not supported; cognition has no TPU pipeline"
                        .to_string(),
                )
                .into_wasi());
            }

            // 2. Multi-graph-builder rejection — ORT accepts a single
            //    blob per model.
            if builder.len() != 1 {
                return Err(AdapterError::invalid_argument(format!(
                    "wasi-nn-openvino satisfier accepts single-element graph-builder list; \
                     got {}",
                    builder.len()
                ))
                .into_wasi());
            }
            let bytes: &[u8] = &builder[0];

            // 3. Encoding switch — `onnx` and `autodetect` continue.
            match encoding {
                GraphEncoding::Onnx => match load_onnx_bytes(bytes, target) {
                    Ok(adapter_graph) => Ok(GraphRes::new(adapter_graph)),
                    Err(e) => Err(e.into_wasi()),
                },
                GraphEncoding::Autodetect => {
                    if looks_like_onnx(bytes) {
                        match load_onnx_bytes(bytes, target) {
                            Ok(adapter_graph) => Ok(GraphRes::new(adapter_graph)),
                            Err(e) => Err(e.into_wasi()),
                        }
                    } else {
                        Err(AdapterError::invalid_encoding(
                            "autodetect: first byte does not match ONNX ModelProto \
                             protobuf tag (expected 0x08 for ir_version field); \
                             use the sibling wasi-nn-tvm satisfier for TVM-shape bundles"
                                .to_string(),
                        )
                        .into_wasi())
                    }
                }
                GraphEncoding::Tensorflow
                | GraphEncoding::Pytorch
                | GraphEncoding::Openvino
                | GraphEncoding::Tensorflowlite
                | GraphEncoding::Ggml => Err(AdapterError::unsupported_operation(format!(
                    "encoding {:?} not supported by wasi-nn-openvino satisfier; \
                     pass encoding 'onnx' with raw ONNX bytes (or 'autodetect' \
                     for backend-neutral consumer code) — see \
                     docs/milestone-17-api-mapping.md §4",
                    encoding
                ))
                .into_wasi()),
            }
        }

        fn load_by_name(name: String) -> Result<GraphRes, ErrorRes> {
            let _ = name;
            Err(AdapterError::not_found(
                "load-by-name not implemented by wasi-nn-openvino satisfier; use load(...) with \
                 encoding 'onnx' (or 'autodetect') and raw ONNX bytes — see \
                 docs/milestone-17-api-mapping.md §4"
                    .to_string(),
            )
            .into_wasi())
        }
    }

    impl GuestGraph for AdapterGraph {
        fn init_execution_context(&self) -> Result<GraphExecutionContextRes, ErrorRes> {
            Ok(GraphExecutionContextRes::new(AdapterExecContext {
                graph: Rc::clone(&self.inner),
            }))
        }
    }

    // wasi:nn/inference exports
    impl InferenceGuest for Component {
        type GraphExecutionContext = AdapterExecContext;
    }

    impl GuestGraphExecutionContext for AdapterExecContext {
        fn compute(&self, inputs: Vec<NamedTensor>) -> Result<Vec<NamedTensor>, ErrorRes> {
            compute_inner(&self.graph, inputs).map_err(|e| e.into_wasi())
        }
    }

    // ── bindings export ───────────────────────────────────────────────
    #[cfg(target_family = "wasm")]
    bindings::export!(Component with_types_in bindings);
}
