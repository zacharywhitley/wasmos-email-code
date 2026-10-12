//! `wasi-nn-ort-component` — cognition's SECOND satisfier for the
//! standard `wasi:nn@0.2.0-rc-2024-10-28` machine-learning inference
//! interface, sibling to M16's `wasi-nn-tvm-component`. Backed by the
//! ADR-0004 Layer-1 `host:onnx-runtime` primitive (which `wac plug`
//! resolves onto the upstream ORT-in-wasm component produced by
//! `~/git/onnxruntime-wasm/`).
//!
//! Introduced by [`docs/milestone-17-plan.md`](../../docs/milestone-17-plan.md)
//! as the second browser-side `wasi:nn` implementation. Where M16
//! proved a *shape* — that wasi:nn can be satisfied by a wasm
//! component riding the M14/M15 WebGPU compute path — M17 proves
//! *cross-backend portability*: two independent satisfiers behind one
//! interface. Consumers pick backend by composition; source code
//! stays identical.
//!
//! ## Shape and lineage
//!
//! Sibling in shape to `crates/wasi-nn-tvm-component/`: same physical
//! layout, same wasm-gated `Guest` impl idiom, same WIT-first error
//! mapping discipline. The two crates differ in the *seam* they
//! satisfy at the compute side:
//!
//!   * `wasi-nn-tvm-component` imports `host:tvm-runtime/runtime` —
//!     compile-first (pre-lowered Relax-IR `.tar` artifacts). Its
//!     wasi:nn encoding-arm decision (M16 §5.1 Option C) repurposes
//!     `autodetect` + a JSON bundle envelope pointing at `.tar` files
//!     on a WASI preopen.
//!
//!   * `wasi-nn-ort-component` imports `host:onnx-runtime/runtime` —
//!     runtime-graph-load-shaped. It satisfies wasi:nn's `onnx`
//!     encoding arm spec-natively: `load(onnx-bytes, onnx, gpu)`
//!     hands bytes straight to the ORT-wasm session-load path.
//!     No preopen touch, no bundle envelope, no sidecar parsing.
//!     The two backends' compile-vs-load axes surface as an
//!     asymmetric encoding-arm choice consumers make explicitly
//!     (or defer via `autodetect`).
//!
//! Both crates export the same four `wasi:nn` interfaces. A wasi:nn
//! consumer's source code is identical against either satisfier — the
//! backend choice lives in the composition, not the code.
//!
//! ## Encoding-arm decision (plan §2 gate 4)
//!
//! wasi:nn's `graph-encoding` enum has an `onnx` arm; ORT is native
//! for it. Two arms are accepted:
//!
//!   * `onnx` — raw ONNX bytes. Passed straight to
//!     `host:onnx-runtime.session::load`.
//!   * `autodetect` — first-byte peek dispatches to the ONNX path
//!     if the bytes look like ONNX (starts with protobuf-varint
//!     `0x08` for the model_version tag), otherwise
//!     `invalid-encoding`. `autodetect` support is deliberate: it
//!     gives a consumer that wants backend-neutral code a single
//!     encoding to pass regardless of whether the composed satisfier
//!     is TVM or ORT.
//!
//! All other encoding arms (`tensorflow`, `pytorch`, `openvino`,
//! `tensorflowlite`, `ggml`) return `unsupported-operation` with a
//! per-arm message. Multi-element `graph-builder` lists reject with
//! `invalid-argument` — ORT accepts a single blob per model.
//!
//! ## Session lifetime + coexistence
//!
//! Each `graph::load` call resolves to one `AdapterGraph` wrapping
//! one `host:onnx-runtime.session`. Graph state lives inside an
//! `Rc<GraphInner>` — the `GraphExecutionContext` shares the same
//! `Rc` so `compute()` can reach the session without exposing the
//! resource-rep pointer through unstable wit-bindgen APIs. Same
//! ownership pattern as M16.
//!
//! Unlike M16 there is NO session cache and NO canonical load-order
//! enforcement: ORT's `session::load` is self-contained (each session
//! encapsulates the loaded graph without cross-session prefix
//! routing), so a wasi:nn consumer that only wants one model can
//! `graph::load` it directly. Multi-model bundles are still handled
//! naturally — one `graph::load` per model.
//!
//! ## Native input/output names — no sidecar
//!
//! Where M16 parsed a `graph-io.json` sidecar to resolve
//! `named-tensor` names into TVM's positional inputs, M17 gets the
//! names natively from ORT: `session::input-names()` /
//! `session::output-names()` return the declared names in the
//! graph's declared order. This is a significant simplification vs
//! the M16 shape — no filesystem touch, no schema parsing, no
//! runtime-input-schema override sidecar.
//!
//! ## Variant tagging
//!
//! The `WASI_NN_ORT_VARIANT=webgpu|cpu` env var at build time emits
//! `cfg(wasi_nn_variant_webgpu)` or `cfg(wasi_nn_variant_cpu)` — see
//! `build.rs`. No code branches on these gates today; they exist so
//! future variant-specific behavior (e.g. per-variant manifest
//! enhancement tags) can land additively.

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
    // wit-bindgen macro replaces the cargo-component-generated
    // `bindings.rs`. See `[[cargo-component-migration-recipe]]`.
    #[allow(warnings)]
    mod bindings {
        wit_bindgen::generate!({
            world: "wasi-nn-ort-component",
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

    // host:onnx-runtime import (the Layer-1 ORT primitive `wac plug`
    // fans out to the composed ORT-wasm runtime component at compose
    // time).
    use bindings::host::onnx_runtime::runtime as ort;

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

    /// Map `host:onnx-runtime.runtime-error` variants onto wasi:nn's
    /// `error-code` per docs/milestone-17-api-mapping.md §3e. Same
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
    fn ort_err_to_adapter(context: &str, e: ort::RuntimeError) -> AdapterError {
        match e {
            ort::RuntimeError::InvalidModel(s) => {
                AdapterError::invalid_encoding(format!("{context}: ort invalid-model: {s}"))
            }
            ort::RuntimeError::InvalidInput(s) => {
                AdapterError::invalid_argument(format!("{context}: ort invalid-input: {s}"))
            }
            ort::RuntimeError::ExecutionFailed(s) => {
                AdapterError::runtime_error(format!("{context}: ort execution-failed: {s}"))
            }
            ort::RuntimeError::Unsupported(s) => {
                AdapterError::unsupported_operation(format!("{context}: ort unsupported: {s}"))
            }
            ort::RuntimeError::InternalError(s) => {
                AdapterError::unknown(format!("{context}: ort internal-error: {s}"))
            }
        }
    }

    // ── tensor helpers ────────────────────────────────────────────────
    //
    // The wasi:nn `tensor-data` is a raw `list<u8>` — the element
    // interpretation is carried by the sibling `tensor-type` enum.
    // Every conversion between wasi:nn's byte payload and
    // `host:onnx-runtime.tensor-data` (a typed variant of `list<T>`)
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

    /// Reinterpret a `&[u8]` slice as a typed element list.
    ///
    /// wasm32 is exclusively little-endian, so `from_le_bytes` is a
    /// no-op reinterpret — the whole decode collapses to one
    /// `memcpy`. Earlier iterations used `chunks_exact + copy_from_slice
    /// + from_le_bytes + push` inside a per-element loop, which the
    /// wasm codegen does NOT reliably fuse to a bulk copy — for a
    /// MobileNetV2 f32 input (150,528 elements) that loop runs
    /// ~150K times of push+bounds-check overhead. The explicit
    /// `ptr::copy_nonoverlapping` is one instruction the wasm backend
    /// lowers to `memory.copy`.
    ///
    /// SAFETY: we allocate a `Vec<$ty>` of exact capacity `n = bytes.len() / $chunk`,
    /// copy exactly `n * $chunk` bytes from the source slice into its
    /// backing storage, and then set the length to `n`. The source
    /// slice is the caller's owned `list<u8>` payload; the byte
    /// layout of a wasi:nn tensor is the platform-native little-
    /// endian encoding of $ty (see the wasi:nn spec's tensor-data
    /// docstring), which matches the wasm32 target.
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
    /// endian, row-major. Symmetric memcpy to `le_decode!` above; see
    /// its SAFETY note.
    macro_rules! le_encode {
        ($values:expr, $chunk:expr) => {{
            let values = $values;
            let n = values.len();
            let mut out: Vec<u8> = Vec::with_capacity(n * $chunk);
            // SAFETY: matches le_decode! in the reverse direction.
            // $chunk MUST equal size_of::<element type of $values>() at
            // every call site — enforced by inspection (the ORT satisfier
            // passes 2/4/8 matching Float16/Float32/Int32/Int64/Uint8/Int8).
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
    /// verbatim; the translation to `host:onnx-runtime.tensor`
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
    // `ort::Session` without exposing wit-bindgen's resource-rep
    // pointer. `ort::Session` itself is a wit-bindgen imported
    // resource — not Clone — so any shared access has to route
    // through `Rc<GraphInner>`.

    pub struct GraphInner {
        pub session: ort::Session,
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

    fn load_onnx_bytes(
        bytes: &[u8],
        target: ExecutionTarget,
    ) -> Result<AdapterGraph, AdapterError> {
        let session = ort::Session::load(bytes)
            .map_err(|e| ort_err_to_adapter("session::load", e))?;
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

    fn build_ort_input(
        name: &str,
        wasi: AdapterTensor,
    ) -> Result<ort::NamedTensor, AdapterError> {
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
        let ort_data = match ty {
            TensorType::Fp32 => ort::TensorData::Float32(le_decode!(&data, f32, 4)),
            TensorType::Fp16 => ort::TensorData::Float16(le_decode!(&data, u16, 2)),
            TensorType::I32 => ort::TensorData::Int32(le_decode!(&data, i32, 4)),
            TensorType::I64 => ort::TensorData::Int64(le_decode!(&data, i64, 8)),
            TensorType::U8 => ort::TensorData::Uint8(data),
            TensorType::Fp64 | TensorType::Bf16 => {
                return Err(AdapterError::invalid_argument(format!(
                    "input '{name}': tensor-type {} not supported by \
                     wasi-nn-ort satisfier (host:onnx-runtime.tensor-data has \
                     no float64/bfloat16 arm)",
                    ty_tag(ty)
                )));
            }
        };

        Ok(ort::NamedTensor {
            name: name.to_string(),
            value: ort::Tensor {
                shape: dims,
                data: ort_data,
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
        ort_tensor: ort::Tensor,
    ) -> Result<(String, AdapterTensor), AdapterError> {
        let ort::Tensor { shape, data } = ort_tensor;
        let (ty, bytes) = match data {
            ort::TensorData::Float32(v) => (TensorType::Fp32, le_encode!(v, 4)),
            ort::TensorData::Float16(v) => (TensorType::Fp16, le_encode!(v, 2)),
            ort::TensorData::Int32(v) => (TensorType::I32, le_encode!(v, 4)),
            ort::TensorData::Int64(v) => (TensorType::I64, le_encode!(v, 8)),
            ort::TensorData::Uint8(v) => (TensorType::U8, v),
            ort::TensorData::Int8(v) => {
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
    // Compared to M16.6 this is much thinner: ORT tracks input and
    // output names natively (no graph-io.json sidecar), so name
    // resolution is a straight pass-through of the caller's wasi:nn
    // `named-tensor.name` into `host:onnx-runtime.named-tensor.name`.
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

        // Build the ort::NamedTensor list. Note: ORT's `run` is
        // order-insensitive on the input side (per host-onnx-runtime
        // WIT: "Order in either list is not significant") — the ORT
        // session does its own name-based lookup — so we pass inputs
        // through in caller order. Missing / duplicate names surface
        // as ORT-side invalid-input which maps to wasi:nn
        // invalid-argument via ort_err_to_adapter.
        let mut ort_inputs: Vec<ort::NamedTensor> = Vec::with_capacity(inputs.len());
        for (name, wasi_tensor_res) in inputs {
            let wasi_tensor: AdapterTensor = wasi_tensor_res.into_inner::<AdapterTensor>();
            ort_inputs.push(build_ort_input(&name, wasi_tensor)?);
        }

        let ort_outputs = graph
            .session
            .run(&ort_inputs)
            .map_err(|e| ort_err_to_adapter("session::run", e))?;

        // Marshal outputs back to wasi:nn named-tensors. Names come
        // directly from ORT — no positional fallback needed since
        // the ORT session always returns names natively.
        let mut named: Vec<NamedTensor> = Vec::with_capacity(ort_outputs.len());
        for (pos, ort::NamedTensor { name, value }) in ort_outputs.into_iter().enumerate() {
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
                    "wasi-nn-ort satisfier accepts single-element graph-builder list; \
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
                    "encoding {:?} not supported by wasi-nn-ort satisfier; \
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
                "load-by-name not implemented by wasi-nn-ort satisfier; use load(...) with \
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
