//! `wasi-nn-tvm-component` — cognition's satisfier for the standard
//! `wasi:nn@0.2.0-rc-2024-10-28` machine-learning inference interface,
//! backed by the ADR-0004 Layer-1 `host:tvm-runtime` primitive.
//!
//! Introduced by [`docs/milestone-16-plan.md`](../../docs/milestone-16-plan.md)
//! as the first *browser-side* `wasi:nn` implementation — every
//! upstream reference implementation (OpenVINO, ONNX Runtime, PyTorch,
//! TensorFlow-Lite) lives inside wasmtime as a host-linked native
//! library. Cognition's satisfier lives inside the wasm graph itself
//! and rides atop the M14/M15 WebGPU compute path via
//! `tvm-runtime-component`.
//!
//! ## Shape and lineage
//!
//! Sibling in shape to `crates/inference-provider-tvm/`: same physical
//! layout, same wasm-gated `Guest` impl idiom, same WIT-first error
//! mapping discipline. The two crates differ in the *seam* they
//! satisfy:
//!
//!   * `inference-provider-tvm` exports the tegmentum-vocab
//!     `tegmentum:ai/inference` capability — cognition's portable
//!     abstraction that owns bundle-shape autodetect, metadata
//!     sidecars, and shape-generality reconciliation (padding +
//!     y_mask truncation).
//!
//!   * `wasi-nn-tvm-component` exports the standard `wasi:nn` set —
//!     `tensor`, `graph`, `inference`, `errors` — that every
//!     non-cognition wasm-ML consumer already imports. Bundle-shape
//!     autodetect is expressed through the wasi:nn `graph-encoding::autodetect`
//!     arm plus a JSON bundle envelope; shape-generality reconciliation
//!     is not carried at this seam (wasi:nn's `compute` is single-call
//!     and tensor-typed; consumers who want the tegmentum reconciliation
//!     use `tegmentum:ai/inference` directly).
//!
//! Both crates import `host:tvm-runtime/runtime@0.1.0` — the same
//! Layer-1 primitive M15's composed pipeline satisfies via the
//! `tvm-runtime-component` wasm.
//!
//! ## Encoding-arm decision (plan §5.1 Option C)
//!
//! wasi:nn's `graph-encoding` enum is closed. TVM's model surface is
//! compile-first (pre-lowered Relax-IR `.tar` bundles). The plan lands
//! on Option C: repurpose the spec-lawful `autodetect` arm, dispatching
//! on a first-byte peek of the first `graph-builder`:
//!
//!   * `0x7B` (`{`) — JSON bundle envelope (v1 schema below); resolve
//!     bundle bytes off the WASI preopen the M7 pattern established.
//!   * POSIX ustar magic at offset 257 — raw compiled `.tar`; hand
//!     directly to `host:tvm-runtime.session::load`. Requires the
//!     caller to name inputs positionally (`input_0`, `input_1`, …)
//!     since no sidecar metadata is available.
//!   * anything else — `error-code::invalid-encoding`.
//!
//! All non-`autodetect` encoding arms (`onnx`, `tensorflow`, `pytorch`,
//! `openvino`, `tensorflowlite`, `ggml`) return
//! `error-code::unsupported-operation` with a message pointing at the
//! M17-candidate ORT-backed satisfier (plan §7.1) for ONNX.
//!
//! ## Multi-graph coexistence
//!
//! Each `graph::load` call resolves to one `AdapterGraph` wrapping one
//! `host:tvm-runtime.session`. Graph state lives inside an
//! `Rc<GraphInner>` — the `GraphExecutionContext` shares the same
//! `Rc` so `compute()` can reach the session without exposing the
//! resource-rep pointer through unstable wit-bindgen APIs. The M14.7
//! fork fix (per-load `_lib` proxy, canonicalized as `a6e4d3a`) covers
//! the underlying runtime.
//!
//! For the two-graph Inflect bundle shape (encoder + decoder) the
//! satisfier loads BOTH graphs on the first `graph::load` for the
//! bundle and caches the resulting sessions in a per-preopen-root
//! `SESSION_CACHE`. Subsequent `graph::load` calls with the same
//! `(preopen_root, graph_name)` return a fresh `AdapterGraph` wrapping
//! the shared `Rc<GraphInner>` — no new `tvm::Session::load`. Full
//! rationale on the cache; the short version is that
//! `tvm-runtime-component::next_prefix_for_load` routes calls to
//! per-model system-lib prefixes by *load order* (call 1 → `enc_`,
//! call 2 → `dec_`, 3+ → hard error), so a wasi:nn consumer that only
//! wants the decoder still has to see encoder load first.
//!
//! ## Variant tagging
//!
//! The `WASI_NN_TVM_VARIANT=hybrid|full` env var at build time emits
//! `cfg(wasi_nn_variant_hybrid)` or `cfg(wasi_nn_variant_full)` — see
//! `build.rs`. No code branches on these gates today; they exist so
//! future variant-specific behavior (e.g. per-variant manifest
//! enhancement tags) can land additively. The two build-script variant
//! artifacts (`wasi-nn-tvm-hybrid.wasm` + `wasi-nn-tvm-full.wasm`) are
//! byte-identical at this crate's level; the differentiation lives at
//! `wac plug` time downstream where the correct `tvm-runtime-component`
//! variant gets plugged in.

// -- WasmOS provider-manifest custom section --------------------------
// ADR-0001 (Decided #3): WasmOS's resolver reads a
// `wasmos-provider-manifest` blob from whichever carrier a component
// ships it in. For a `.wasm` component that carrier is a Wasm custom
// section of the same name. Gated on `target_family = "wasm"` because
// `link_section` on macOS / ELF hosts wants a segment,section pair;
// the custom-section semantics only apply on the wasm target. Same
// shape as `inference-provider-tvm/src/lib.rs`.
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
            world: "wasi-nn-tvm-component",
            path: "wit",
            generate_all,
        });
    }

    use std::cell::RefCell;
    use std::collections::HashMap;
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

    // host:tvm-runtime import (the Layer-1 primitive `wac plug` fans
    // out to the composed `tvm-runtime-component` variant at compose
    // time).
    use bindings::host::tvm_runtime::runtime as tvm;

    // ── errors ────────────────────────────────────────────────────────
    //
    // Adapter-owned error struct. Constructed via `AdapterError::*`
    // named constructors from every failure site in the crate; the
    // wasi:nn `error` resource wraps this and its `code()` / `data()`
    // methods return the fields directly.
    //
    // See docs/milestone-16-api-mapping.md §3e for the full mapping
    // table between cognition-side failure classes and wasi:nn arms.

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

    /// Map `host:tvm-runtime.runtime-error` variants onto wasi:nn's
    /// `error-code` per docs/milestone-16-api-mapping.md §3e.
    ///
    ///   * `InvalidModel(msg)` → `invalid-encoding` — module bytes
    ///     couldn't be parsed as a Relax-VM `.so`. This is an
    ///     encoding-level failure at the runtime layer.
    ///   * `InvalidInput(msg)` → `invalid-argument` — shape / dtype
    ///     mismatch caught by `vm.builtin.check_tensor_info`.
    ///   * `ExecutionFailed(msg)` → `runtime-error` — graph parsed and
    ///     ran, but the runtime raised an error during execution.
    ///   * `Unsupported(msg)` → `unsupported-operation` — the composed
    ///     variant doesn't ship the required kernel set (e.g. CPU-only
    ///     variant asked to run a WebGPU tar).
    ///   * `InternalError(msg)` → `unknown` — host-side allocation /
    ///     I/O / unexpected state.
    fn tvm_err_to_adapter(context: &str, e: tvm::RuntimeError) -> AdapterError {
        match e {
            tvm::RuntimeError::InvalidModel(s) => {
                AdapterError::invalid_encoding(format!("{context}: tvm invalid-model: {s}"))
            }
            tvm::RuntimeError::InvalidInput(s) => {
                AdapterError::invalid_argument(format!("{context}: tvm invalid-input: {s}"))
            }
            tvm::RuntimeError::ExecutionFailed(s) => {
                AdapterError::runtime_error(format!("{context}: tvm execution-failed: {s}"))
            }
            tvm::RuntimeError::Unsupported(s) => {
                AdapterError::unsupported_operation(format!("{context}: tvm unsupported: {s}"))
            }
            tvm::RuntimeError::InternalError(s) => {
                AdapterError::unknown(format!("{context}: tvm internal-error: {s}"))
            }
        }
    }

    // ── tensor helpers ────────────────────────────────────────────────
    //
    // The wasi:nn `tensor-data` is a raw `list<u8>` — the element
    // interpretation is carried by the sibling `tensor-type` enum. Every
    // conversion between wasi:nn's byte payload and
    // `host:tvm-runtime.tensor-data` (a typed variant of `list<T>`)
    // funnels through this module.
    //
    // Byte-count invariant per docs/milestone-16-api-mapping.md §3a:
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
    /// Used at input-marshaling time (§6a.3 of the mapping doc).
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
    /// verbatim; the translation to `host:tvm-runtime.tensor` happens
    /// inside `compute()`, not at tensor construction time.
    pub struct AdapterTensor {
        dims: TensorDimensions,
        ty: TensorType,
        data: TensorData,
    }

    // ── envelope schema ───────────────────────────────────────────────
    //
    // v1 (shipped): `{"tvm-bundle-ref": {"tar-path": "...",
    // "graph-name": "..."}}` — bundle reference resolved against the
    // WASI preopen `INFLECT_MODEL_DIR` (default `/models`) exposes.
    //
    // v1-additive (reserved for §5.8 in-memory contingency, NOT shipped
    // in M16): `{"tvm-bundle-inline": {...}}` — bundle bytes carried
    // inline; would bypass the preopen touch. Recognized here so the
    // adapter reports a clear "reserved" error rather than a generic
    // parse failure.

    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    enum Envelope {
        BundleRef {
            #[serde(rename = "tvm-bundle-ref")]
            reference: BundleRef,
        },
        BundleInline {
            #[serde(rename = "tvm-bundle-inline")]
            #[allow(dead_code)]
            inline: serde_json::Value,
        },
    }

    #[derive(serde::Deserialize)]
    struct BundleRef {
        #[serde(rename = "tar-path")]
        tar_path: String,
        #[serde(rename = "graph-name", default)]
        graph_name: Option<String>,
    }

    // ── graph-io.json sidecar ─────────────────────────────────────────
    //
    // The single source of truth for name↔position mapping — TVM's
    // Relax VM `main` takes positional inputs. Same schema as the
    // parser in `crates/inference-provider-tvm/src/lib.rs`, copied per
    // plan §5.6.a's "new crate, no tegmentum-vocab dependency" decision.

    #[derive(Clone, Default)]
    pub struct GraphIo {
        pub inputs: Vec<InputSpec>,
        pub outputs: Vec<String>,
    }

    #[derive(Clone)]
    pub struct InputSpec {
        pub name: String,
        /// Optional declared dtype — when present, drives the I32↔U32
        /// coercion for VITS tokens per docs/milestone-16-api-mapping.md
        /// §3b. Values match host:tvm-runtime.tensor-data variant tags
        /// (`"int64"`, `"int32"`, `"uint32"`, `"float32"`, `"float16"`,
        /// `"int8"`, `"uint8"`).
        pub dtype: Option<String>,
    }

    fn parse_graph_io_all(bytes: &[u8]) -> Result<HashMap<String, GraphIo>, AdapterError> {
        #[derive(serde::Deserialize)]
        struct RawIo {
            #[serde(default)]
            inputs: Vec<RawInput>,
            #[serde(default)]
            outputs: Vec<String>,
        }
        #[derive(serde::Deserialize)]
        struct RawInput {
            name: String,
            #[serde(default)]
            dtype: Option<String>,
        }

        let raw: HashMap<String, RawIo> = serde_json::from_slice(bytes)
            .map_err(|e| AdapterError::invalid_encoding(format!("graph-io.json parse: {e}")))?;
        Ok(raw
            .into_iter()
            .map(|(k, io)| {
                (
                    k,
                    GraphIo {
                        inputs: io
                            .inputs
                            .into_iter()
                            .map(|i| InputSpec {
                                name: i.name,
                                dtype: i.dtype,
                            })
                            .collect(),
                        outputs: io.outputs,
                    },
                )
            })
            .collect())
    }

    fn parse_runtime_input_schema(
        bytes: &[u8],
    ) -> Result<HashMap<String, HashMap<String, String>>, AdapterError> {
        serde_json::from_slice(bytes).map_err(|e| {
            AdapterError::invalid_encoding(format!("runtime-input-schema.json parse: {e}"))
        })
    }

    // ── loaded graph state ────────────────────────────────────────────
    //
    // Split into inner state + `Rc` handle so the `AdapterGraph`
    // resource (owned by the wasi:nn `graph` resource) and the
    // `AdapterExecContext` resource (owned by the wasi:nn
    // `graph-execution-context` resource) can share the same
    // `tvm::Session` without exposing wit-bindgen's resource-rep
    // pointer. `tvm::Session` itself is a wit-bindgen imported
    // resource — not Clone — so any shared access has to route
    // through `Rc<GraphInner>`.

    pub struct GraphInner {
        pub session: tvm::Session,
        pub graph_io: GraphIo,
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

    // ── session cache (M16.9.2) ───────────────────────────────────────
    //
    // Per-preopen-root cache of loaded graphs, keyed by
    // `(preopen_root, graph_name)`. Serves two intertwined needs
    // exposed by the wasi:nn-only load path:
    //
    //   1. Canonical load ORDER. `tvm-runtime-component`'s
    //      `next_prefix_for_load()` routes the Nth `session::load` call
    //      to a per-model system-lib prefix by *load order*:
    //      call 1 → `enc_`, call 2 → `dec_`, 3+ → hard error (see
    //      `crates/tvm-runtime-component/src/lib.rs::next_prefix_for_load`).
    //      An M15 consumer (`inference-provider-tvm::model::load`) loads
    //      encoder.so BEFORE decoder.so and therefore lands on the right
    //      prefix. A wasi:nn consumer that only wants the decoder would
    //      naively issue exactly one `graph::load` with `graph-name`
    //      `"decoder"`, which becomes the FIRST underlying
    //      `tvm::Session::load` — and lands on the `enc_` prefix.
    //      The decoder tensors then trap at the encoder's compiled
    //      `main` (3 inputs vs the caller's 2), surfacing as
    //      `The function 'main' input index 2 has not been set now.`
    //      When graph-io.json declares both `encoder` and `decoder`,
    //      the satisfier now eagerly loads BOTH in
    //      `[encoder, decoder, ...others]` order on the first
    //      `graph::load` for the bundle, so the prefix routing lines
    //      up regardless of which single graph the caller asked for.
    //
    //   2. Load-call CAP. The same counter rejects 3+ `session::load`
    //      calls. Without a cache, a wasi:nn consumer that calls
    //      `graph::load` twice for the same graph (spec-lawful) would
    //      immediately breach the cap. The cache lets repeat loads
    //      short-circuit to a shared `Rc<GraphInner>` and lets a call
    //      for the second graph (`decoder` after the eager warmup that
    //      populated both) return the cached session without a new
    //      `tvm::Session::load`.
    //
    // `thread_local!` compiles to a static on the single-threaded wasm
    // target. `RefCell` is fine there for the same reason `GraphInner`
    // uses `Rc` — there is no other thread to contend with.
    thread_local! {
        static SESSION_CACHE: RefCell<HashMap<(String, String), Rc<GraphInner>>> =
            RefCell::new(HashMap::new());
    }

    // ── preopen resolution ────────────────────────────────────────────
    //
    // Same convention as inference-provider-tvm: default `/models`,
    // overridable via `INFLECT_MODEL_DIR`. Kept as its own helper so a
    // future revision that switches to `WASI_NN_MODEL_DIR` (a wasi:nn-
    // specific env var, more honest to the seam) is one edit.

    fn preopen_root() -> String {
        std::env::var("INFLECT_MODEL_DIR")
            .unwrap_or_else(|_| "/models".into())
            .trim_end_matches('/')
            .to_string()
    }

    fn try_read_file(path: &str) -> Option<Vec<u8>> {
        std::fs::read(path).ok()
    }

    /// Cheap existence probe — a `stat`-shaped syscall that returns
    /// `Some` iff `path` resolves. Used at the per-graph tar sites
    /// where the file has to be present under the preopen but its
    /// bytes are never consumed (the Layer-1 `host:tvm-runtime`
    /// `session::load` discards its argument — kernels enter the wasm
    /// world at link time via the system-library pattern; see the
    /// `session::load` doc in `crates/tvm-runtime-component/src/lib.rs`).
    /// Historically the satisfier called `try_read_file` here and
    /// paid ~40 MB per tar just to feed the sink, which dominated
    /// wall-clock in the Node+JSPI VITS run.
    fn try_metadata(path: &str) -> Option<std::fs::Metadata> {
        std::fs::metadata(path).ok()
    }

    /// Even cheaper existence probe — `Path::exists()` returns true iff
    /// the path resolves. Used as a fallback when `try_metadata` traps
    /// under the wasi_stack shim's `stat-at` codepath (observed
    /// 2026-08-10: fresh hybrid.wasm traps in the runtime-guest at
    /// `unreachable` after the first `path_filestat_get`; `Path::exists()`
    /// routes through a different wasi-libc path that survives).
    #[allow(dead_code)]
    fn path_exists(path: &str) -> bool {
        std::path::Path::new(path).exists()
    }

    // ── autodetect dispatch ───────────────────────────────────────────
    //
    // Per docs/milestone-16-api-mapping.md §4a. Fast path: peek the
    // first byte — `b'{'` picks the JSON envelope, anything else
    // checks for POSIX ustar magic at offset 257, anything else is
    // an `invalid-encoding`.

    fn dispatch_autodetect(
        bytes: &[u8],
        target: ExecutionTarget,
    ) -> Result<AdapterGraph, AdapterError> {
        // JSON envelope: v1 shipped, v1-additive reserved.
        if bytes.first() == Some(&b'{') {
            return load_json_envelope(bytes, target);
        }

        // POSIX ustar: 32-byte header field at offset 257 starts with
        // `"ustar"`. Cognition's `tvm_compile.py` always emits POSIX
        // ustar via Python's `tarfile.PAX_FORMAT`; older non-POSIX tar
        // variants lack the magic and are rejected.
        if bytes.len() >= 265 && &bytes[257..262] == b"ustar" {
            return load_raw_tar(bytes, target);
        }

        Err(AdapterError::invalid_encoding(
            "autodetect: first bytes match neither JSON object (0x7B) nor POSIX ustar \
             (offset 257 magic)"
                .to_string(),
        ))
    }

    fn load_json_envelope(
        bytes: &[u8],
        target: ExecutionTarget,
    ) -> Result<AdapterGraph, AdapterError> {
        let envelope: Envelope = serde_json::from_slice(bytes)
            .map_err(|e| AdapterError::invalid_encoding(format!("envelope parse: {e}")))?;
        match envelope {
            Envelope::BundleInline { .. } => Err(AdapterError::unsupported_operation(
                "tvm-bundle-inline envelope shape reserved for M16 §5.8 in-memory contingency; \
                 not shipped in M16"
                    .to_string(),
            )),
            Envelope::BundleRef { reference } => {
                let root = preopen_root();

                // graph-io.json sidecar. Same schema
                // inference-provider-tvm expects. Best-effort at the
                // preopen root — the sidecar sits next to the .tar
                // bundles in cognition's model layout.
                let mut graph_io_all =
                    if let Some(io_bytes) = try_read_file(&format!("{root}/graph-io.json")) {
                        parse_graph_io_all(&io_bytes)?
                    } else {
                        HashMap::new()
                    };

                // runtime-input-schema.json override sidecar. Populated
                // by the M14 full-WebGPU driver so the encoder tar's
                // uint32 declaration can override graph-io.json's int64.
                // Best-effort; absent → no override.
                if let Some(override_bytes) =
                    try_read_file(&format!("{root}/runtime-input-schema.json"))
                {
                    let overrides = parse_runtime_input_schema(&override_bytes)?;
                    for (graph, spec_map) in overrides {
                        let Some(io) = graph_io_all.get_mut(&graph) else {
                            continue;
                        };
                        for input in io.inputs.iter_mut() {
                            if let Some(dt) = spec_map.get(&input.name) {
                                input.dtype = Some(dt.clone());
                            }
                        }
                    }
                }

                // Resolve the graph the caller actually asked for.
                let requested_name: String = match reference.graph_name.as_deref() {
                    Some(name) => {
                        if !graph_io_all.is_empty() && !graph_io_all.contains_key(name) {
                            return Err(AdapterError::not_found(format!(
                                "graph '{name}' not declared in graph-io.json at \
                                 '{root}/graph-io.json'"
                            )));
                        }
                        name.to_string()
                    }
                    None => {
                        if graph_io_all.len() == 1 {
                            graph_io_all.keys().next().unwrap().clone()
                        } else if graph_io_all.is_empty() {
                            // No sidecar — treat the tar_path itself as
                            // the graph name so the cache key is stable
                            // across repeated loads. Consumer must pass
                            // positional-name inputs at compute() per
                            // §4a raw-tar fallback.
                            reference.tar_path.clone()
                        } else {
                            return Err(AdapterError::invalid_encoding(format!(
                                "envelope omits 'graph-name' but graph-io.json declares \
                                 multiple graphs ({}); envelope must specify one",
                                graph_io_all.len()
                            )));
                        }
                    }
                };

                // Cache hit: another `graph::load` for this
                // `(root, name)` already ran the tvm::Session::load. Hand
                // back a fresh `AdapterGraph` wrapping the shared inner
                // — no new tvm::Session::load, staying under the
                // Layer-1 runtime's 2-load cap.
                if let Some(inner) = SESSION_CACHE.with(|c| {
                    c.borrow()
                        .get(&(root.clone(), requested_name.clone()))
                        .cloned()
                }) {
                    return Ok(AdapterGraph { inner });
                }

                // Canonical load order for the bundle. See the
                // SESSION_CACHE note upstream for the "why". Encoder
                // first if present, then decoder, then anything else
                // graph-io.json declared, then the requested graph as
                // a last-resort single-graph fallback. Deduped so a
                // single-graph bundle whose graph name happens to be
                // "encoder" or "decoder" doesn't get listed twice.
                let load_order: Vec<String> = {
                    let mut order: Vec<String> = Vec::with_capacity(graph_io_all.len().max(1));
                    if graph_io_all.contains_key("encoder") {
                        order.push("encoder".to_string());
                    }
                    if graph_io_all.contains_key("decoder") {
                        order.push("decoder".to_string());
                    }
                    for name in graph_io_all.keys() {
                        if !order.contains(name) {
                            order.push(name.clone());
                        }
                    }
                    if order.is_empty() {
                        order.push(requested_name.clone());
                    }
                    order
                };

                // Sibling tar files share `reference.tar_path`'s parent
                // directory and follow the `<graph_name>.so` convention
                // — same shape `inference-provider-tvm::model::load`
                // uses for the two-graph Inflect bundle.
                let base_dir: String = {
                    let p = std::path::Path::new(&reference.tar_path);
                    p.parent()
                        .map(|d| d.to_string_lossy().to_string())
                        .unwrap_or_default()
                };

                for name in &load_order {
                    let cache_key = (root.clone(), name.clone());
                    if SESSION_CACHE.with(|c| c.borrow().contains_key(&cache_key)) {
                        continue;
                    }

                    // Requested graph uses the envelope's exact
                    // tar_path; sibling graphs derived from convention
                    // (`<base_dir>/<name>.so`). Matches the layout
                    // `crates/inflect-tvm-kernel/scripts/tvm_compile.py`
                    // emits.
                    let per_graph_rel: String = if name == &requested_name {
                        reference.tar_path.clone()
                    } else if base_dir.is_empty() {
                        format!("{name}.so")
                    } else {
                        format!("{base_dir}/{name}.so")
                    };
                    let per_graph_path = format!("{root}/{per_graph_rel}");
                    // Presence-check only — do NOT read the ~40 MB tar.
                    // The Layer-1 primitive discards `session::load`'s
                    // bytes argument (see `try_metadata` doc above and
                    // `crates/tvm-runtime-component/src/lib.rs::load`),
                    // so reading here was pure waste — dominant
                    // ~30 s wall-clock contributor on the Node+JSPI
                    // VITS end-to-end run. A stat call preserves the
                    // actionable "not found" error path — the sibling
                    // still has to exist under the preopen so the
                    // canonical encoder-first load order stays honest.
                    // Presence check via `File::open`. `std::fs::metadata`
                    // (via `try_metadata` above) traps in the wasm-cm
                    // guest under the wasi_stack shim as of 2026-08-10
                    // — needs a shim-side fix before we can use it. In
                    // the meantime `File::open` opens the descriptor
                    // without pulling bytes across the wasm boundary
                    // (the JS shim eagerly slurps into JS memory on
                    // open, but no `fs-read` chunks cross into wasm),
                    // preserving the actionable "not found" error path
                    // while avoiding the ~30 s tagged-codec cost the
                    // pre-mitigation `try_read_file` path paid.
                    if std::fs::File::open(&per_graph_path).is_err() {
                        return Err(AdapterError::not_found(format!(
                            "tar '{per_graph_rel}' not found under preopen \
                             (INFLECT_MODEL_DIR={root}); needed as sibling of '{}' for \
                             canonical encoder-first load order — \
                             crates/tvm-runtime-component's next_prefix_for_load routes \
                             session::load calls to system-lib prefixes by load ORDER, so \
                             a decoder-only bundle can't stand alone",
                            reference.tar_path
                        )));
                    }

                    let per_graph_io = graph_io_all.get(name).cloned().unwrap_or_default();

                    // Empty bytes — the Layer-1 primitive discards them.
                    // See the presence-check comment above.
                    let session = tvm::Session::load(&[]).map_err(|e| {
                        tvm_err_to_adapter(&format!("session::load for '{per_graph_rel}'"), e)
                    })?;

                    let inner = Rc::new(GraphInner {
                        session,
                        graph_io: per_graph_io,
                        target,
                    });
                    SESSION_CACHE.with(|c| c.borrow_mut().insert(cache_key, inner));
                }

                let inner = SESSION_CACHE
                    .with(|c| {
                        c.borrow()
                            .get(&(root.clone(), requested_name.clone()))
                            .cloned()
                    })
                    .ok_or_else(|| {
                        AdapterError::not_found(format!(
                            "graph '{requested_name}' not populated after canonical bundle load"
                        ))
                    })?;

                Ok(AdapterGraph { inner })
            }
        }
    }

    fn load_raw_tar(bytes: &[u8], target: ExecutionTarget) -> Result<AdapterGraph, AdapterError> {
        // The wasm-lane host (`tvm-runtime-component`) discards
        // `session::load`'s bytes and uses system-lib routing. The
        // native host (`inflect-tvm-kernel::HostSession::load`) DOES
        // dlopen the bytes via a tempfile — so passing `&[]` to it
        // produces an empty tempfile that dlopen rejects with an
        // empty dlerror ("(lib_handle_ != nullptr) is false").
        //
        // Unpack the tar here and extract the first `.so` entry's
        // bytes. Both hosts handle the resulting payload correctly:
        // the wasm-lane discards it either way, the native lane
        // dlopens the extracted `.so` bytes.
        let so_bytes = extract_first_so_from_ustar(bytes).unwrap_or_else(|| Vec::new());
        let session = tvm::Session::load(&so_bytes)
            .map_err(|e| tvm_err_to_adapter("session::load for raw tar", e))?;
        Ok(AdapterGraph {
            inner: Rc::new(GraphInner {
                session,
                graph_io: GraphIo::default(),
                target,
            }),
        })
    }

    /// Minimal POSIX ustar tar reader — walks 512-byte block records
    /// and returns the bytes of the FIRST regular-file entry whose
    /// name ends with `.so`. Returns `None` if no such entry exists.
    /// Only the fields relevant to raw-tar TVM bundles are honored;
    /// PAX extended headers, long-name records, and octal size
    /// decoding follow the ustar spec.
    fn extract_first_so_from_ustar(bytes: &[u8]) -> Option<Vec<u8>> {
        const BLOCK: usize = 512;
        const NAME_LEN: usize = 100;
        const SIZE_OFF: usize = 124;
        const SIZE_LEN: usize = 12;
        const MAGIC_OFF: usize = 257;
        let mut off = 0usize;
        while off + BLOCK <= bytes.len() {
            let hdr = &bytes[off..off + BLOCK];
            // End-of-archive: two consecutive zero blocks. The single
            // zero-block check is enough to bail — real headers have
            // non-zero magic at 257.
            if &hdr[MAGIC_OFF..MAGIC_OFF + 5] != b"ustar" {
                break;
            }
            let name_bytes = &hdr[..NAME_LEN];
            let name_end = name_bytes.iter().position(|&b| b == 0).unwrap_or(NAME_LEN);
            let name = core::str::from_utf8(&name_bytes[..name_end]).unwrap_or("");
            let size_bytes = &hdr[SIZE_OFF..SIZE_OFF + SIZE_LEN];
            let size_str_end =
                size_bytes.iter().position(|&b| b == 0 || b == b' ').unwrap_or(SIZE_LEN);
            let size_str = core::str::from_utf8(&size_bytes[..size_str_end]).unwrap_or("0");
            let size = usize::from_str_radix(size_str.trim(), 8).unwrap_or(0);
            let data_off = off + BLOCK;
            if name.ends_with(".so") && size > 0 && data_off + size <= bytes.len() {
                return Some(bytes[data_off..data_off + size].to_vec());
            }
            // Advance past data (padded to BLOCK).
            let padded = size.div_ceil(BLOCK) * BLOCK;
            off = data_off + padded;
        }
        None
    }

    // ── name↔position resolution ──────────────────────────────────────
    //
    // Per docs/milestone-16-api-mapping.md §6a.2. If graph-io.json
    // declared inputs, resolve by name; otherwise accept only the
    // synthesized positional shape `input_<pos>` (per §4a raw-tar
    // fallback).

    fn resolve_position(inputs_meta: &[InputSpec], name: &str) -> Result<usize, AdapterError> {
        if inputs_meta.is_empty() {
            // Raw-tar fallback: accept `input_<N>` positional names.
            let stripped = name
                .strip_prefix("input_")
                .and_then(|s| s.parse::<usize>().ok());
            return stripped.ok_or_else(|| {
                AdapterError::invalid_argument(format!(
                    "input '{name}': graph has no metadata (raw-tar load); expected \
                     positional name of the form 'input_<N>'"
                ))
            });
        }
        inputs_meta
            .iter()
            .position(|s| s.name == name)
            .ok_or_else(|| {
                let known: Vec<&str> = inputs_meta.iter().map(|s| s.name.as_str()).collect();
                AdapterError::invalid_argument(format!(
                    "input '{name}' not declared in graph metadata (known: {known:?})"
                ))
            })
    }

    // ── input marshaling (wasi:nn tensor → tvm tensor) ────────────────
    //
    // Per docs/milestone-16-api-mapping.md §3b + §6a.3-6. FP64 / BF16
    // are rejected fast (cognition's tars never emit them). The I32 →
    // declared-uint32 coercion covers M14.6d's full-WebGPU encoder
    // (VITS tokens declared as uint32; caller sees only wasi:nn's I32
    // arm since the spec has no U32).

    fn build_tvm_input(
        pos: usize,
        name: &str,
        wasi: AdapterTensor,
        declared: Option<&str>,
    ) -> Result<tvm::Tensor, AdapterError> {
        let AdapterTensor { dims, ty, data } = wasi;

        // Byte-length invariant.
        let expected = expected_byte_len(&dims, ty).ok_or_else(|| {
            AdapterError::invalid_argument(format!(
                "input '{name}' (position {pos}): dimension product overflow"
            ))
        })?;
        if data.len() != expected {
            return Err(AdapterError::invalid_argument(format!(
                "input '{name}' (position {pos}): data length {} != product(dims) * sizeof({}) = {expected}",
                data.len(),
                ty_tag(ty)
            )));
        }

        // Fast-reject unsupported dtypes.
        if matches!(ty, TensorType::Fp64 | TensorType::Bf16) {
            return Err(AdapterError::invalid_argument(format!(
                "input '{name}' (position {pos}): tensor-type {} not supported by \
                 wasi-nn-tvm satisfier (cognition's TVM tars never emit these dtypes)",
                ty_tag(ty)
            )));
        }

        // Same-dtype fast path — declared missing OR matches caller.
        let same_dtype = match declared {
            None => true,
            Some("float32") => matches!(ty, TensorType::Fp32),
            Some("float16") => matches!(ty, TensorType::Fp16),
            Some("int32") => matches!(ty, TensorType::I32),
            Some("int64") => matches!(ty, TensorType::I64),
            Some("int8") => false, // wasi:nn has no I8; declared int8 with any wasi ty is a mismatch.
            Some("uint8") => matches!(ty, TensorType::U8),
            Some("uint32") => false, // wasi:nn has no U32; caller must pass I32 and we coerce below.
            _ => false,
        };
        if same_dtype {
            let data = wasi_data_to_tvm_same_ty(ty, &data)?;
            return Ok(tvm::Tensor { shape: dims, data });
        }

        // Coercion cases.
        let data = match (ty, declared) {
            (TensorType::I32, Some("uint32")) => {
                let ints = le_decode!(&data, i32, 4);
                let mut out: Vec<u32> = Vec::with_capacity(ints.len());
                for (i, x) in ints.into_iter().enumerate() {
                    if x < 0 {
                        return Err(AdapterError::invalid_argument(format!(
                            "input '{name}'[{i}] = {x} out of u32 range (declared dtype uint32; \
                             wasi:nn has no U32 arm, satisfier coerces I32 with non-negative values)"
                        )));
                    }
                    out.push(x as u32);
                }
                tvm::TensorData::Uint32(out)
            }
            (TensorType::I32, Some("int64")) => {
                let ints = le_decode!(&data, i32, 4);
                tvm::TensorData::Int64(ints.into_iter().map(|x| x as i64).collect())
            }
            (TensorType::I64, Some("int32")) => {
                let ints = le_decode!(&data, i64, 8);
                let mut out: Vec<i32> = Vec::with_capacity(ints.len());
                for (i, x) in ints.into_iter().enumerate() {
                    if x < i32::MIN as i64 || x > i32::MAX as i64 {
                        return Err(AdapterError::invalid_argument(format!(
                            "input '{name}'[{i}] = {x} out of i32 range (declared dtype int32)"
                        )));
                    }
                    out.push(x as i32);
                }
                tvm::TensorData::Int32(out)
            }
            (TensorType::I64, Some("uint32")) => {
                let ints = le_decode!(&data, i64, 8);
                let mut out: Vec<u32> = Vec::with_capacity(ints.len());
                for (i, x) in ints.into_iter().enumerate() {
                    if x < 0 || x > u32::MAX as i64 {
                        return Err(AdapterError::invalid_argument(format!(
                            "input '{name}'[{i}] = {x} out of u32 range (declared dtype uint32)"
                        )));
                    }
                    out.push(x as u32);
                }
                tvm::TensorData::Uint32(out)
            }
            (wasi_ty, declared_str) => {
                return Err(AdapterError::invalid_argument(format!(
                    "input '{name}' (position {pos}): coercion from wasi:nn {} to declared \
                     {:?} not implemented for wasi-nn-tvm satisfier",
                    ty_tag(wasi_ty),
                    declared_str
                )));
            }
        };

        Ok(tvm::Tensor { shape: dims, data })
    }

    /// Byte-reinterpret path: caller ty matches declared (or declared
    /// absent). Element list constructed by manual LE decode per the
    /// helpers at the top.
    fn wasi_data_to_tvm_same_ty(
        ty: TensorType,
        data: &[u8],
    ) -> Result<tvm::TensorData, AdapterError> {
        Ok(match ty {
            TensorType::Fp32 => tvm::TensorData::Float32(le_decode!(data, f32, 4)),
            TensorType::Fp16 => tvm::TensorData::Float16(le_decode!(data, u16, 2)),
            TensorType::I32 => tvm::TensorData::Int32(le_decode!(data, i32, 4)),
            TensorType::I64 => tvm::TensorData::Int64(le_decode!(data, i64, 8)),
            TensorType::U8 => tvm::TensorData::Uint8(data.to_vec()),
            // FP64 / BF16 handled at the caller — this branch is
            // unreachable in practice; kept for exhaustiveness.
            TensorType::Fp64 | TensorType::Bf16 => {
                return Err(AdapterError::invalid_argument(format!(
                    "tensor-type {} not supported",
                    ty_tag(ty)
                )));
            }
        })
    }

    // ── output marshaling (tvm tensor → wasi:nn tensor) ───────────────
    //
    // Per docs/milestone-16-api-mapping.md §6c. FP64 / BF16 outputs
    // (defensive — cognition's tars never emit them) get
    // `runtime-error` since wasi:nn has no arm to name them. Uint32
    // downcasts to I32 with a per-lane overflow check.

    fn build_wasi_output(
        pos: usize,
        tvm_tensor: tvm::Tensor,
    ) -> Result<AdapterTensor, AdapterError> {
        let tvm::Tensor { shape, data } = tvm_tensor;
        let (ty, bytes) = match data {
            tvm::TensorData::Float32(v) => (TensorType::Fp32, le_encode!(v, 4)),
            tvm::TensorData::Float16(v) => (TensorType::Fp16, le_encode!(v, 2)),
            tvm::TensorData::Int32(v) => (TensorType::I32, le_encode!(v, 4)),
            tvm::TensorData::Int64(v) => (TensorType::I64, le_encode!(v, 8)),
            tvm::TensorData::Uint8(v) => (TensorType::U8, v),
            tvm::TensorData::Int8(v) => {
                // wasi:nn has no I8 arm. Defensive: cognition's graphs
                // never emit this. Return runtime-error so the caller
                // sees the actual mismatch class rather than a silent
                // reinterpret.
                return Err(AdapterError::runtime_error(format!(
                    "output at position {pos}: dtype int8 has no wasi:nn/tensor.tensor-type arm; \
                     graph list length {}",
                    v.len()
                )));
            }
            tvm::TensorData::Uint32(v) => {
                // U32 → I32 downcast per §6c.4. Per-lane overflow check;
                // cognition's current graphs don't emit uint32 outputs,
                // so this path is defensive.
                let mut out: Vec<i32> = Vec::with_capacity(v.len());
                for (i, x) in v.into_iter().enumerate() {
                    if x > i32::MAX as u32 {
                        return Err(AdapterError::runtime_error(format!(
                            "output at position {pos}[{i}] = {x} exceeds i32::MAX; wasi:nn has \
                             no U32 arm and the downcast would overflow"
                        )));
                    }
                    out.push(x as i32);
                }
                (TensorType::I32, le_encode!(out, 4))
            }
        };

        Ok(AdapterTensor {
            dims: shape,
            ty,
            data: bytes,
        })
    }

    // ── compute inner loop ────────────────────────────────────────────
    //
    // Full mechanism at docs/milestone-16-api-mapping.md §6.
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
        let expected_count = if graph.graph_io.inputs.is_empty() {
            // Raw-tar shape: no metadata; accept whatever the caller
            // sent and pass positionally.
            inputs.len()
        } else {
            graph.graph_io.inputs.len()
        };
        if inputs.len() != expected_count {
            return Err(AdapterError::invalid_argument(format!(
                "expected {expected_count} inputs, got {}",
                inputs.len()
            )));
        }

        let mut slots: Vec<Option<tvm::Tensor>> = (0..expected_count).map(|_| None).collect();
        for (name, wasi_tensor_res) in inputs {
            // Extract the AdapterTensor out of the wasi:nn `tensor`
            // resource. `into_inner::<AdapterTensor>()` consumes the
            // resource and returns the guest-owned representation.
            let wasi_tensor: AdapterTensor = wasi_tensor_res.into_inner::<AdapterTensor>();
            let pos = resolve_position(&graph.graph_io.inputs, &name)?;
            if pos >= slots.len() {
                return Err(AdapterError::invalid_argument(format!(
                    "input '{name}' resolves to position {pos} but graph declares {expected_count} inputs"
                )));
            }
            if slots[pos].is_some() {
                return Err(AdapterError::invalid_argument(format!(
                    "input '{name}' provided twice at position {pos}"
                )));
            }
            let declared = graph
                .graph_io
                .inputs
                .get(pos)
                .and_then(|spec| spec.dtype.as_deref());
            slots[pos] = Some(build_tvm_input(pos, &name, wasi_tensor, declared)?);
        }

        let positional: Vec<tvm::Tensor> = slots
            .into_iter()
            .enumerate()
            .map(|(pos, slot)| {
                slot.ok_or_else(|| {
                    AdapterError::invalid_argument(format!("missing input at position {pos}"))
                })
            })
            .collect::<Result<_, _>>()?;

        let tvm_outputs = graph
            .session
            .run(&positional)
            .map_err(|e| tvm_err_to_adapter("session::run", e))?;

        // If graph metadata is present, use it to name outputs; else
        // fall back to positional `output_<N>` naming (raw-tar shape).
        let mut named: Vec<NamedTensor> = Vec::with_capacity(tvm_outputs.len());
        for (pos, tvm_tensor) in tvm_outputs.into_iter().enumerate() {
            let adapter = build_wasi_output(pos, tvm_tensor)?;
            let name = graph
                .graph_io
                .outputs
                .get(pos)
                .cloned()
                .unwrap_or_else(|| format!("output_{pos}"));
            named.push((name, TensorRes::new(adapter)));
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

            // 2. Encoding switch — only `autodetect` continues.
            match encoding {
                GraphEncoding::Autodetect => (),
                GraphEncoding::Onnx => {
                    return Err(AdapterError::unsupported_operation(
                        "ONNX encoding not supported by wasi-nn-tvm satisfier; \
                         M17-candidate wasi-nn-ort satisfier is the intended path — \
                         see docs/milestone-16-plan.md §7.1"
                            .to_string(),
                    )
                    .into_wasi());
                }
                GraphEncoding::Openvino => {
                    return Err(AdapterError::unsupported_operation(
                        "OpenVINO encoding not supported; cognition's TVM stack is compile-first \
                         — see docs/milestone-16-plan.md §1"
                            .to_string(),
                    )
                    .into_wasi());
                }
                GraphEncoding::Tensorflow
                | GraphEncoding::Pytorch
                | GraphEncoding::Tensorflowlite
                | GraphEncoding::Ggml => {
                    return Err(AdapterError::unsupported_operation(format!(
                        "encoding {:?} not supported; cognition's TVM stack is compile-first — \
                         pass encoding 'autodetect' with a JSON bundle envelope, or a raw \
                         TVM .tar (see docs/milestone-16-api-mapping.md §4)",
                        encoding
                    ))
                    .into_wasi());
                }
            }

            // 3. Multi-graph-builder rejection.
            if builder.len() != 1 {
                return Err(AdapterError::invalid_argument(format!(
                    "wasi-nn-tvm satisfier accepts single-element graph-builder list; \
                     got {}",
                    builder.len()
                ))
                .into_wasi());
            }

            // 4. Dispatch the autodetect byte-header peek.
            let bytes: &[u8] = &builder[0];
            match dispatch_autodetect(bytes, target) {
                Ok(adapter_graph) => Ok(GraphRes::new(adapter_graph)),
                Err(e) => Err(e.into_wasi()),
            }
        }

        fn load_by_name(name: String) -> Result<GraphRes, ErrorRes> {
            let _ = name;
            Err(AdapterError::not_found(
                "load-by-name not implemented by wasi-nn-tvm satisfier; use load(...) with \
                 encoding 'autodetect' + a JSON bundle envelope — see \
                 docs/milestone-16-api-mapping.md §4"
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
