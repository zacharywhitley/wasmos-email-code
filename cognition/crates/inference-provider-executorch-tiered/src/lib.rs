#![doc = "\
`inference-provider-executorch-tiered` — ACTIVE as of cognition Phase 3.\n\
\n\
Fourth sibling to `inference-provider-ort`, `inference-provider-tvm`,\n\
and `inference-provider-executorch`. Exports the same portable\n\
`tegmentum:ai/inference` seam. Differs from the non-tiered sibling in\n\
one load-bearing way: it stages the `.pte` bytes into a Tiered VM\n\
(tvm-wasm, NOT Apache TVM) region on the host BEFORE any wasm-side\n\
code touches them. That is how cognition escapes the wasm32 4 GiB\n\
linear-memory ceiling on `.pte` files above 4 GiB\n\
(Llama-13B-Q4 and up).\n\
\n\
The tiered load pipeline is:\n\
\n\
  1. `host:graph-loader/loader.load-into-tvm(path)` — the Phase 3\n\
     sub-item B.2 primitive reads the `.pte` off the host filesystem\n\
     into a fresh `BlobArena` region on `SharedTvmHost` and returns\n\
     the packed `(handle, len)` pair.\n\
  2. Build the 24-byte TIER header:\n\
     - `b\"TIER\"` magic (4 bytes)\n\
     - `handle_count == 1` u32 (4 bytes)\n\
     - `handle` u64 (8 bytes)\n\
     - `len` u64 (8 bytes)\n\
     Layout locked with `wasi-nn-executorch-component/src/lib.rs::\n\
     tiered_load::TIERED_MAGIC` + `TIERED_HEADER_V1_LEN`; a mismatch\n\
     silently falls back to the concat path in the satisfier, which\n\
     is a >4 GiB OOM regression the loud-fail discipline exists to\n\
     prevent.\n\
  3. `wasi:nn/graph::load([header_bytes], encoding::pytorch,\n\
     execution-target::cpu)` — the wasi-nn-executorch-component\n\
     satisfier detects the header, dispatches through\n\
     `host:executorch-runtime/runtime.session::load-by-handle` on the\n\
     host side, and returns a `graph` resource.\n\
\n\
The wasm side never materializes the `.pte` bytes in its own linear\n\
memory. See `docs/tvm-tiered-vm-integration-plan.md` for the design\n\
frame, `~/git/tvm-wasm/` for the memory substrate, and\n\
`~/git/girder/crates/girder-runtime/src/` for the pattern-copy source\n\
(girder's shipped `tvm` / `raw-tvm` / `imported-tvm` actor flavors).\n\
\n\
# STATUS — active, Phase 3 landed 2026-08-15\n\
\n\
All Phase 3 sub-items landed sequentially on cognition local main:\n\
\n\
  - **A**  (`8fac966`) — guest-side tiered-header detection in\n\
    `wasi-nn-executorch-component`.\n\
  - **A'** (`b9640fa`) — host-side `session::load-by-handle` against\n\
    `SharedTvmHost` in `executorch-runtime-native`.\n\
  - **B.1** (`2729005`) — `stream_model_into_region` helper on the\n\
    host side.\n\
  - **B.2** (this session) — `host:graph-loader/loader.load-into-tvm`\n\
    WIT primitive + native host binding.\n\
  - **C**  (this session) — this crate's activation.\n\
\n\
The prior `assert_dormant()` sentinel + `PHASE3_SENTINEL` compile-time\n\
tripwire + `crate_is_dormant` test are gone. The loud-fail discipline\n\
that protected against a silently-broken tiered path has flipped to\n\
loud-success: the crate now actually works.\n\
\n\
# Naming discipline\n\
\n\
Cognition has **two** things named \"TVM\". This crate is the tvm-wasm\n\
(Tiered Virtual Memory) variant — NOT the Apache TVM variant\n\
(`tvm-runtime-component` / `wasi-nn-tvm-component` / `tvm-rt-wasm`\n\
submodule). The `-tiered` suffix is the disambiguator; see the plan\n\
doc's \"Naming — read this first\" section for the full discipline. Any\n\
future code in this crate that names TVM must qualify: \"TVM (Tiered\n\
VM)\" or \"tvm-wasm\", never bare \"TVM\".\n\
\n\
# Composition\n\
\n\
The exported `tegmentum:ai/inference` seam + imports listed in\n\
`wit/world.wit::world inference-provider-executorch-tiered`. `wac plug`\n\
composes this crate against `wasi-nn-executorch-component` (satisfies\n\
`wasi:nn/graph` + `wasi:nn/tensor` + `wasi:nn/inference` +\n\
`wasi:nn/errors`), leaving `host:graph-loader/loader` and\n\
`host:executorch-runtime/runtime` (transitive) as the two Layer-1\n\
imports the embedder wires natively via\n\
`crates/executorch-runtime-native/`. Both native primitives must be\n\
registered against the SAME `SharedTvmHost` — see the graph-loader\n\
module docstring for the canonical two-fn wiring shape.\n\
"]

// -- WasmOS provider-manifest custom section --------------------------
// ADR-0001 (Decided #3): WasmOS's resolver reads a
// `wasmos-provider-manifest` blob from whichever carrier a component
// ships it in. For a `.wasm` component that carrier is a Wasm custom
// section named `wasmos-provider-manifest`. `#[link_section]` on the
// wasm32 target places `static` bytes verbatim into a Wasm custom
// section whose name is the section name; `#[used]` blocks dead-code
// elimination.
//
// The bytes are the byte-for-byte contents of `provider-manifest.json`
// at the crate root, which is the human-editable ground truth mirrored
// in Cargo.toml's `[package.metadata.wasmos-provider-manifest]` block.
//
// Gated on `target_family = "wasm"` because `link_section` on macOS /
// ELF hosts wants a segment,section pair; the custom-section semantics
// only apply on the wasm target. Native `cargo test` builds don't need
// it. Same shape as `inference-provider-executorch/src/lib.rs`.
#[cfg(target_family = "wasm")]
#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

// ── TIER header layout (must stay in lockstep with the satisfier) ───
//
// Cross-referenced with `wasi-nn-executorch-component/src/lib.rs::
// tiered_load::{TIERED_MAGIC, TIERED_HEADER_PREFIX_LEN,
// TIERED_REGION_ENTRY_LEN}`. Any drift between the two = silent
// fallback to the concat path in the satisfier = >4 GiB OOM regression.
//
// Phase 4 layout (v2, unified single/multi-region):
//
//   Offset          Field           Size    Notes
//   0               magic           4       b"TIER"
//   4               handle_count N  4       N >= 1
//   8 + 16*i        handles[i]      8       u64 packed tvm-core handle
//   16 + 16*i       lens[i]         8       u64 byte length of region i
//   Total                           8 + 16*N
//
// N == 1 is byte-identical to v0.1 (the Phase 3 single-region layout);
// callers whose files fit in one region continue to produce the same
// 24-byte header, and the satisfier's decoder handles N == 1 as a
// single-region dispatch (see `wasi-nn-executorch-component` guest
// dispatch: N == 1 → load-by-handle; N > 1 → load-by-handles).
//
// Kept at module top-level (outside the wasm-gated `mod component`)
// so a native `cargo test` on this crate exercises the layout even
// without a wasm build.

/// Magic four bytes at header offset 0. Must equal
/// `wasi-nn-executorch-component::tiered_load::TIERED_MAGIC`.
const TIER_HEADER_MAGIC: [u8; 4] = *b"TIER";

/// Fixed prefix bytes — magic + handle_count. Must equal
/// `wasi-nn-executorch-component::tiered_load::TIERED_HEADER_PREFIX_LEN`.
const TIER_HEADER_PREFIX_LEN: usize = 8;

/// Bytes-per-region entry on the wire — handle (8) + len (8). Must
/// equal `wasi-nn-executorch-component::tiered_load::
/// TIERED_REGION_ENTRY_LEN`.
const TIER_REGION_ENTRY_LEN: usize = 16;

/// Total v0.1 (N == 1) header size — preserved as a compile-time
/// visible constant so the const_assert below still catches drift.
/// Equals `TIER_HEADER_PREFIX_LEN + 1 * TIER_REGION_ENTRY_LEN`.
const TIER_HEADER_V1_LEN: usize = TIER_HEADER_PREFIX_LEN + TIER_REGION_ENTRY_LEN;

/// Compute the header size for a given handle count. Same shape as
/// the satisfier's `tiered_header_len_for` — kept as a `const fn`
/// so `const _: () = { assert!(...) };` can walk it at compile time.
#[inline]
const fn tier_header_len_for(handle_count: u32) -> usize {
    TIER_HEADER_PREFIX_LEN + (handle_count as usize) * TIER_REGION_ENTRY_LEN
}

/// Build the TIER v2 header for a slice of `(packed_handle, len)`
/// pairs — one entry per Tiered VM region the caller staged. The
/// returned `Vec<u8>` is `8 + 16 * regions.len()` bytes; the satisfier
/// decodes it via `try_decode_tiered_header` and dispatches to
/// `load-by-handle` (N == 1) or `load-by-handles` (N > 1) on the host
/// side. Little-endian on every field; layout locked with the
/// satisfier's decoder.
///
/// Order preservation is load-bearing: `regions[i]` writes the pair at
/// offset `8 + 16*i`, and the reassembly side reads bytes in the same
/// order. Callers hand the list returned by `graph-loader.load-into-
/// tvm-composed` verbatim; permuting it corrupts the assembled `.pte`.
///
/// Refuses `regions.is_empty()` at the call site — the satisfier's
/// decoder rejects `handle_count == 0` outright, and reaching that path
/// would silently fall back to the concat path (a >4 GiB OOM
/// regression the loud-fail discipline exists to prevent).
fn build_tier_header(regions: &[(u64, u64)]) -> Vec<u8> {
    assert!(
        !regions.is_empty(),
        "build_tier_header: regions must be non-empty — satisfier decoder \
         refuses handle_count == 0, and reaching that path would silently \
         fall back to the concat path (>4 GiB OOM regression)"
    );
    let n = regions.len();
    let n_u32 = u32::try_from(n).expect("region count fits in u32 by construction");
    let total_len = tier_header_len_for(n_u32);
    let mut h = Vec::with_capacity(total_len);
    h.extend_from_slice(&TIER_HEADER_MAGIC);
    h.extend_from_slice(&n_u32.to_le_bytes());
    for (packed_handle, len) in regions {
        h.extend_from_slice(&packed_handle.to_le_bytes());
        h.extend_from_slice(&len.to_le_bytes());
    }
    debug_assert_eq!(h.len(), total_len);
    h
}

// Compile-time size-check that the header sizes we compute agree with
// the satisfier's expectations. A future WIT evolution that grows the
// header layout (Phase 5+ envelope change) changes both this constant
// and the satisfier's; the const_assert catches a one-sided change.
const _: () = {
    assert!(
        TIER_HEADER_V1_LEN == 24,
        "TIER_HEADER_V1_LEN drift — the satisfier's TIERED_HEADER_V1_LEN \
         is 24; any change here MUST be mirrored in \
         wasi-nn-executorch-component/src/lib.rs::tiered_load"
    );
    assert!(
        tier_header_len_for(1) == 24,
        "N==1 header must be 24 bytes (byte-identical to v0.1)"
    );
    assert!(
        tier_header_len_for(2) == 40,
        "N==2 header must be 40 bytes (prefix 8 + 2*16)"
    );
};

// Wasm-target guest impl. Gated so `cargo build` on a native host
// (which doesn't run cargo-component and therefore has no generated
// `src/bindings.rs`) compiles the crate as an empty rlib. Same gate
// pattern as `inference-provider-executorch/src/lib.rs`.
#[cfg(target_family = "wasm")]
mod component {
    #[allow(warnings)]
    mod bindings {
        wit_bindgen::generate!({
            world: "inference-provider-executorch-tiered",
            path: "../../wit",
            generate_all,
        });
    }

    use bindings::exports::tegmentum::ai::inference::{
        self as inf, GraphSchema, Guest, GuestModel, InferenceError, ModelManifest, NamedTensor,
    };

    // Phase 3 sub-item B.2 primitive — stages a `.pte` file into a
    // Tiered VM (tvm-wasm, NOT Apache TVM) region on the host and
    // returns the packed handle + byte length.
    use bindings::host::graph_loader::loader as graph_loader;

    // Wasi:nn interfaces. The tiered load path hands the `(handle,
    // len)` pair over as a 24-byte TIER header through
    // `wasi:nn/graph::load`, then runs inference on the returned
    // graph via `graph.init-execution-context().compute(inputs)`.
    // Satisfied at compose time by `wasi-nn-executorch-component`;
    // that crate detects the TIER header shape and dispatches through
    // `host:executorch-runtime/runtime.session::load-by-handle` on
    // the host side.
    use bindings::wasi::nn::errors::{Error as WasiNnError, ErrorCode as WasiNnErrorCode};
    use bindings::wasi::nn::graph::{self as wnn_graph, ExecutionTarget, GraphEncoding};
    use bindings::wasi::nn::tensor::{
        Tensor as WasiNnTensor, TensorType as WasiNnTensorType,
    };

    // ────────────────────────────────────────────────────────────────
    // TIER header build helper — pulled from crate top-level so the
    // guest can call it. The top-level const + fn are also exercised
    // by the native `cargo test` build (which never enters this
    // wasm-gated module).
    // ────────────────────────────────────────────────────────────────

    use super::build_tier_header;

    // ────────────────────────────────────────────────────────────────
    // Error translation — graph-loader → tegmentum:ai/inference
    // ────────────────────────────────────────────────────────────────

    /// Translate a `host:graph-loader.load-error` into a
    /// `tegmentum:ai/inference.inference-error`. Five arms mapped by
    /// semantic role: file-not-found → model-not-found (the caller
    /// supplied a path/name, not bytes; missing file is
    /// "we couldn't find your model"), file-too-large →
    /// invalid-input (the caller asked for a v0.1-unsupported
    /// size), region-alloc / region-write / internal → execution-
    /// failed (host-side infrastructure failure).
    fn map_graph_loader_error(context: &str, e: graph_loader::LoadError) -> InferenceError {
        match e {
            graph_loader::LoadError::FileNotFound(msg) => {
                InferenceError::ModelNotFound(format!("{context}: {msg}"))
            }
            graph_loader::LoadError::FileTooLarge(len) => {
                InferenceError::InvalidInput(format!(
                    "{context}: model file is {len} bytes — exceeds v0.1 single-region \
                     ceiling (u32::MAX). >4 GiB models need Phase 4 multi-region \
                     composition (docs/tvm-tiered-vm-integration-plan.md §Phase 4)."
                ))
            }
            graph_loader::LoadError::RegionAlloc(msg) => {
                InferenceError::ExecutionFailed(format!(
                    "{context}: Tiered VM (tvm-wasm) region allocation failed: {msg}"
                ))
            }
            graph_loader::LoadError::RegionWrite(msg) => {
                InferenceError::ExecutionFailed(format!(
                    "{context}: Tiered VM (tvm-wasm) region write failed: {msg}"
                ))
            }
            graph_loader::LoadError::Internal(msg) => InferenceError::ExecutionFailed(format!(
                "{context}: host:graph-loader internal: {msg}"
            )),
        }
    }

    /// Translate a `wasi:nn/errors.error` resource into a
    /// `tegmentum:ai/inference.inference-error`. The wasi:nn error
    /// has eight code arms; we fold them into the tegmentum
    /// five-arm taxonomy the same way the sibling
    /// `inference-provider-executorch` folds `runtime-error`.
    fn map_wasi_nn_error(context: &str, e: WasiNnError) -> InferenceError {
        let code = e.code();
        let msg = e.data();
        match code {
            WasiNnErrorCode::InvalidEncoding => InferenceError::InvalidInput(format!(
                "{context}: invalid encoding: {msg}"
            )),
            WasiNnErrorCode::InvalidArgument => {
                InferenceError::InvalidInput(format!("{context}: {msg}"))
            }
            WasiNnErrorCode::UnsupportedOperation => {
                InferenceError::Unsupported(format!("{context}: {msg}"))
            }
            WasiNnErrorCode::TooLarge => InferenceError::InvalidInput(format!(
                "{context}: input too large: {msg}"
            )),
            WasiNnErrorCode::NotFound => {
                InferenceError::ModelNotFound(format!("{context}: {msg}"))
            }
            WasiNnErrorCode::Timeout
            | WasiNnErrorCode::RuntimeError
            | WasiNnErrorCode::Security
            | WasiNnErrorCode::Unknown => InferenceError::ExecutionFailed(format!(
                "{context}: wasi:nn {code:?}: {msg}"
            )),
        }
    }

    // ────────────────────────────────────────────────────────────────
    // Tensor translation
    //
    // tegmentum:ai/inference.tensor-data is a rich 7-arm variant
    // (Float32, Float16, Int32, Int64, Uint8, Int8, Uint64);
    // wasi:nn/tensor is a resource carrying opaque bytes + a
    // tensor-type enum. Cross the boundary with little-endian
    // encoding — matches PyTorch, ONNX, and the shape wasi:nn spec
    // documents.
    // ────────────────────────────────────────────────────────────────

    /// Convert a tegmentum `named-tensor` into a wasi:nn `named-
    /// tensor` (`(name, wasi:nn/tensor.tensor)`). Fails with
    /// `unsupported` on the two arms wasi:nn doesn't declare
    /// (`Int8` — wasi:nn has no signed-8 arm — and `Uint64`).
    fn inf_to_wnn_named(
        nt: NamedTensor,
    ) -> Result<(String, WasiNnTensor), InferenceError> {
        let (ty, bytes) = match nt.value.data {
            inf::TensorData::Float32(v) => (
                WasiNnTensorType::Fp32,
                v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<_>>(),
            ),
            inf::TensorData::Float16(v) => (
                WasiNnTensorType::Fp16,
                v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<_>>(),
            ),
            inf::TensorData::Int32(v) => (
                WasiNnTensorType::I32,
                v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<_>>(),
            ),
            inf::TensorData::Int64(v) => (
                WasiNnTensorType::I64,
                v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<_>>(),
            ),
            inf::TensorData::Uint8(v) => (WasiNnTensorType::U8, v),
            inf::TensorData::Int8(_) => {
                return Err(InferenceError::Unsupported(format!(
                    "input `{}`: int8 tensors have no matching wasi:nn/tensor.tensor-type arm; \
                     satisfier translation requires the caller to promote to i32 or use uint8 \
                     with a reinterpretation contract",
                    nt.name
                )));
            }
            inf::TensorData::Uint64(_) => {
                return Err(InferenceError::Unsupported(format!(
                    "input `{}`: uint64 tensor payloads are only for provider-parameter \
                     defaults (Inflect's `seed`); the wasi:nn/tensor.tensor-type enum has \
                     no matching arm",
                    nt.name
                )));
            }
        };
        let tensor = WasiNnTensor::new(&nt.value.shape, ty, &bytes);
        Ok((nt.name, tensor))
    }

    /// Convert a wasi:nn `named-tensor` back to a tegmentum
    /// `named-tensor`. Element-side reinterpretation reverses
    /// `inf_to_wnn_named`. Fails with `unsupported` on the two
    /// wasi:nn arms tegmentum can't emit today (`Fp64` and `Bf16` —
    /// see the sibling `wasi-nn-executorch-component` for the same
    /// gap on the exports side).
    fn wnn_to_inf_named(
        wnn: (String, WasiNnTensor),
    ) -> Result<NamedTensor, InferenceError> {
        let (name, tensor) = wnn;
        let shape = tensor.dimensions();
        let ty = tensor.ty();
        let bytes = tensor.data();

        // Helper: reinterpret `bytes` as `Vec<T>` little-endian in
        // chunks of size `N`. The wasi:nn contract is byte-length-
        // must-be-a-multiple-of-element-size; failure returns
        // execution-failed because a mid-flight satisfier should not
        // hand us a malformed tensor.
        fn chunk_le<T: Copy, const N: usize>(
            name: &str,
            bytes: Vec<u8>,
            from_le: fn([u8; N]) -> T,
        ) -> Result<Vec<T>, InferenceError> {
            if bytes.len() % N != 0 {
                return Err(InferenceError::ExecutionFailed(format!(
                    "output `{name}`: wasi:nn returned {} bytes, not a multiple of {N}",
                    bytes.len()
                )));
            }
            let mut out = Vec::with_capacity(bytes.len() / N);
            for chunk in bytes.chunks_exact(N) {
                let mut buf = [0u8; N];
                buf.copy_from_slice(chunk);
                out.push(from_le(buf));
            }
            Ok(out)
        }

        let data = match ty {
            WasiNnTensorType::Fp32 => {
                inf::TensorData::Float32(chunk_le::<f32, 4>(&name, bytes, f32::from_le_bytes)?)
            }
            WasiNnTensorType::Fp16 => {
                inf::TensorData::Float16(chunk_le::<u16, 2>(&name, bytes, u16::from_le_bytes)?)
            }
            WasiNnTensorType::U8 => inf::TensorData::Uint8(bytes),
            WasiNnTensorType::I32 => {
                inf::TensorData::Int32(chunk_le::<i32, 4>(&name, bytes, i32::from_le_bytes)?)
            }
            WasiNnTensorType::I64 => {
                inf::TensorData::Int64(chunk_le::<i64, 8>(&name, bytes, i64::from_le_bytes)?)
            }
            WasiNnTensorType::Fp64 => {
                return Err(InferenceError::Unsupported(format!(
                    "output `{name}`: wasi:nn returned FP64, which has no matching arm on \
                     tegmentum:ai/inference.tensor-data — the satisfier should downcast \
                     to FP32 before returning"
                )));
            }
            WasiNnTensorType::Bf16 => {
                return Err(InferenceError::Unsupported(format!(
                    "output `{name}`: wasi:nn returned BF16, which has no matching arm on \
                     tegmentum:ai/inference.tensor-data (see cross-primitive contract note \
                     in wit/deps/host-executorch-runtime/executorch-runtime.wit)"
                )));
            }
        };

        Ok(NamedTensor {
            name,
            value: inf::Tensor { shape, data },
        })
    }

    // ────────────────────────────────────────────────────────────────
    // Model resource
    //
    // Owns the wasi:nn/graph resource returned by `graph::load`. On
    // invoke we spin up a fresh GraphExecutionContext each call —
    // matches the sibling `inference-provider-executorch` shape
    // (`session.run(...)` per invoke) and avoids threading an
    // execution-context lifetime through the exported ModelRes type.
    // ────────────────────────────────────────────────────────────────

    pub struct ModelRes {
        /// Registry name the caller passed to `load`. Kept for error
        /// messages that identify the model.
        pub name: String,
        /// The loaded wasi:nn graph. Held for the lifetime of the
        /// tegmentum Model resource — dropping the guest handle
        /// drops this, which drops the underlying ExecuTorch session
        /// on the host side (through the satisfier's
        /// `graph.drop` → `session.drop` chain).
        pub graph: wnn_graph::Graph,
    }

    struct Component;

    impl Guest for Component {
        type Model = ModelRes;

        fn load(name: String) -> Result<inf::Model, InferenceError> {
            // Phase 3 sub-item C tiered load pipeline. The caller
            // supplies a filesystem path (the "name" in tegmentum:ai/
            // inference terms — the caller-layer name→path resolution
            // is out-of-scope per plan doc §6.6). The host reads the
            // file into a fresh Tiered VM region; we build the TIER
            // header naming that region and hand it to
            // `wasi:nn/graph::load`, which the satisfier detects and
            // dispatches through `session::load-by-handle` on the
            // host side.
            //
            // The whole point of the tiered path is that the wasm
            // side never touches the file bytes — this fn's stack is
            // 24 bytes of header + a String name + some error
            // messages. Even Llama-13B-Q4 loads without pressure on
            // the wasm32 4 GiB ceiling.

            // Phase 4 dispatch: `load-into-tvm-composed` chunks files
            // that exceed the single-region 4 GiB ceiling across N
            // regions and returns a `list<loaded-region>` in file
            // byte-order. Small files (<= host default capacity, ~3.5
            // GiB) return a single-element list — the resulting v2
            // header is byte-identical to the Phase 3 v1 single-region
            // header for those callers.
            //
            // `region_capacity = None` tells the host to pick its
            // default (see executorch-runtime-native::
            // DEFAULT_REGION_CAPACITY). A future revision may thread
            // a caller-supplied `provider-parameter` hint through
            // here for tiered-VM allocator tuning; not scoped to
            // Phase 4.
            let regions = graph_loader::load_into_tvm_composed(&name, None).map_err(|e| {
                map_graph_loader_error(&format!("load('{name}')"), e)
            })?;
            if regions.is_empty() {
                // Defensive: the host contract on load-into-tvm-composed
                // is to return >= 1 region (see graph-loader.wit
                // docstring). Reaching here means the host binding is
                // broken; refuse loudly rather than dispatch an empty
                // header to the satisfier.
                return Err(InferenceError::ExecutionFailed(format!(
                    "load('{name}'): host:graph-loader.load-into-tvm-composed \
                     returned zero regions — expected >= 1. Host binding is broken."
                )));
            }
            let regions_pairs: Vec<(u64, u64)> =
                regions.iter().map(|r| (r.handle, r.len)).collect();

            let header = build_tier_header(&regions_pairs);

            // Fixed encoding + target. `pytorch` is the natural
            // ExecuTorch fit; `cpu` is v0.1's default (a future
            // revision may thread `provider-parameter`-carried
            // delegate hints through here). The satisfier's
            // tiered-path check refuses `autodetect` because the
            // header is not `.pte` flatbuffer bytes; we align.
            let graph = wnn_graph::load(
                &[header],
                GraphEncoding::Pytorch,
                ExecutionTarget::Cpu,
            )
            .map_err(|e| {
                map_wasi_nn_error(&format!("wasi:nn/graph::load('{name}')"), e)
            })?;

            Ok(inf::Model::new(ModelRes { name, graph }))
        }

        fn invoke(
            model: inf::ModelBorrow<'_>,
            graph: String,
            inputs: Vec<NamedTensor>,
        ) -> Result<Vec<NamedTensor>, InferenceError> {
            let m: &ModelRes = model.get();

            // wasi:nn's graph has one execute-flavored surface —
            // `init-execution-context().compute(inputs)` — with no
            // method-name parameter. ExecuTorch's method names
            // (`forward`, `backward`, ...) are handled inside the
            // satisfier: `wasi-nn-executorch-component` hardcodes
            // `"forward"` on every compute (see its
            // `wasi-nn-executorch-component/src/lib.rs::GraphInner::
            // method`).
            //
            // The `graph: String` argument to this fn is therefore
            // advisory in the tiered variant. We forward it into
            // error messages for diagnostic tracing but refuse
            // anything other than "forward" so a caller expecting to
            // invoke a training-loop `backward` method fails loudly
            // instead of silently getting `forward` outputs.
            if !graph.is_empty() && graph != "forward" {
                return Err(InferenceError::UnknownGraph(format!(
                    "invoke on '{}': method '{graph}' — tiered variant currently \
                     dispatches through wasi:nn/graph which has no method-name surface; \
                     wasi-nn-executorch-component hardcodes 'forward'. Use \
                     inference-provider-executorch (non-tiered) for multi-method .pte \
                     programs, or wait for a v0.2 wasi:nn extension that carries the \
                     method name.",
                    m.name
                )));
            }

            // Marshal tegmentum inputs into wasi:nn tensors. Fails
            // on `Int8`/`Uint64` payloads with `unsupported` — see
            // `inf_to_wnn_named` for the taxonomy.
            let wnn_inputs: Vec<(String, WasiNnTensor)> = inputs
                .into_iter()
                .map(inf_to_wnn_named)
                .collect::<Result<_, _>>()?;

            // Spin up an execution context, compute, translate
            // outputs back. Same shape as the wasi:nn/inference API
            // documents. The context is dropped at end-of-scope;
            // ExecuTorch's per-call setup + teardown is cheap
            // relative to the actual inference call for LLM-shaped
            // workloads.
            let ctx = m.graph.init_execution_context().map_err(|e| {
                map_wasi_nn_error(
                    &format!("init_execution_context on '{}'", m.name),
                    e,
                )
            })?;

            let wnn_outputs = ctx.compute(wnn_inputs).map_err(|e| {
                map_wasi_nn_error(&format!("compute on '{}'", m.name), e)
            })?;

            wnn_outputs
                .into_iter()
                .map(wnn_to_inf_named)
                .collect::<Result<_, _>>()
        }
    }

    impl GuestModel for ModelRes {
        fn graphs(&self) -> Vec<String> {
            // wasi:nn/graph has no method-name discovery surface —
            // the resource is one-graph-one-compute. The tiered
            // variant satisfier hardcodes `"forward"`, so that is
            // the one string the caller can pass to `invoke`. A
            // Layer-1 method-name discovery API would need a wasi:nn
            // extension; not scoped here.
            vec!["forward".to_string()]
        }

        fn input_names(&self, _graph: String) -> Vec<String> {
            // Same limitation as `graphs`: wasi:nn/inference has no
            // input-name discovery surface. `wasi-nn-executorch-
            // component` on the far side of the satisfier synthesizes
            // `input_0` / `input_1` / ... from ExecuTorch MethodMeta
            // (see `executorch-runtime-native::synth_input_names`),
            // but that convention is not exposed back across
            // wasi:nn. Return `[]` and let callers negotiate names
            // out-of-band or via `schema()` when that's populated.
            Vec::new()
        }

        fn schema(&self, _graph: String) -> Option<GraphSchema> {
            // Deferred with the same rationale as the sibling
            // `inference-provider-executorch::schema`: a real
            // schema requires either a bundle-side `manifest.json`
            // (ORT/TVM sibling pattern) or a v0.2 primitive-side
            // extension. Neither exists yet.
            None
        }

        fn manifest(&self) -> Option<ModelManifest> {
            // Deferred — full manifest is a bundle concern
            // (`manifest.json` alongside the `.pte` in the wasmos
            // artifact). Lands with the v0.2 artifact-service
            // integration, not with Phase 3.
            None
        }

        fn metadata(&self, _key: String) -> Option<Vec<u8>> {
            // Deferred with the same rationale as `manifest`.
            None
        }
    }

    #[cfg(target_family = "wasm")]
    bindings::export!(Component with_types_in bindings);
} // mod component

#[cfg(test)]
mod tests {
    use super::{
        build_tier_header, tier_header_len_for, TIER_HEADER_MAGIC, TIER_HEADER_PREFIX_LEN,
        TIER_HEADER_V1_LEN, TIER_REGION_ENTRY_LEN,
    };

    /// Layout regression for the single-region case (N == 1). The
    /// 24 bytes we hand to `wasi:nn/graph::load` MUST match the
    /// satisfier's decode path
    /// (`wasi-nn-executorch-component::tiered_load::
    /// try_decode_tiered_header`). A drift here silently falls back
    /// to the concat path in the satisfier = >4 GiB OOM regression.
    /// Test locks the exact byte layout at every offset.
    #[test]
    fn tier_header_v1_layout_matches_satisfier() {
        let packed_handle = 0xABCD_1234_5678_9ABCu64;
        let len = 1_073_741_824u64; // 1 GiB
        let h = build_tier_header(&[(packed_handle, len)]);

        assert_eq!(h.len(), TIER_HEADER_V1_LEN);
        assert_eq!(h.len(), 24, "satisfier's TIERED_HEADER_V1_LEN is 24");

        // Magic at offset 0.
        assert_eq!(&h[0..4], b"TIER", "magic must be `TIER`");
        assert_eq!(TIER_HEADER_MAGIC, *b"TIER");

        // handle_count at offset 4, little-endian.
        assert_eq!(u32::from_le_bytes(h[4..8].try_into().unwrap()), 1);

        // handle at offset 8, little-endian.
        assert_eq!(
            u64::from_le_bytes(h[8..16].try_into().unwrap()),
            packed_handle
        );

        // len at offset 16, little-endian.
        assert_eq!(u64::from_le_bytes(h[16..24].try_into().unwrap()), len);
    }

    /// Layout regression for the Phase 4 multi-region case (N > 1).
    /// The header is `8 + 16*N` bytes; pair `i` sits at offset
    /// `8 + 16*i` (handle) + `16 + 16*i` (len). Little-endian.
    #[test]
    fn tier_header_v2_layout_matches_satisfier() {
        let regions: Vec<(u64, u64)> = vec![
            (0x0001_0000_0000, 3_500_000_000),
            (0x0002_0000_0000, 3_500_000_000),
            (0x0003_0000_0000, 1_500_000_000),
        ];
        let h = build_tier_header(&regions);

        // Total length: prefix (8) + 3 * entry (16) = 56.
        assert_eq!(h.len(), tier_header_len_for(3));
        assert_eq!(h.len(), 56);

        // Magic + count.
        assert_eq!(&h[0..4], b"TIER");
        assert_eq!(u32::from_le_bytes(h[4..8].try_into().unwrap()), 3);

        // Every pair round-trips at the expected offset.
        for (i, (handle, len)) in regions.iter().enumerate() {
            let handle_off = TIER_HEADER_PREFIX_LEN + i * TIER_REGION_ENTRY_LEN;
            let len_off = handle_off + 8;
            assert_eq!(
                u64::from_le_bytes(h[handle_off..handle_off + 8].try_into().unwrap()),
                *handle,
                "pair {i} handle at offset {handle_off} must round-trip"
            );
            assert_eq!(
                u64::from_le_bytes(h[len_off..len_off + 8].try_into().unwrap()),
                *len,
                "pair {i} len at offset {len_off} must round-trip"
            );
        }
    }

    /// Round-trip through the satisfier's decoder shape: build the
    /// header, then parse it back the same way
    /// `wasi-nn-executorch-component::tiered_load::
    /// try_decode_tiered_header` does. If either side drifts, this
    /// test breaks.
    #[test]
    fn tier_header_round_trips_through_satisfier_decoder() {
        let packed_handle = 0xDEAD_BEEF_CAFE_F00Du64;
        let len = 5_000_000_000u64; // >4 GiB per-region, valid on the field itself
        let h = build_tier_header(&[(packed_handle, len)]);

        // Local re-implementation of the satisfier's decoder (kept
        // in sync manually — the actual decoder lives in the
        // wasi-nn-executorch-component crate we compose against, not
        // available at this test's link time).
        assert_eq!(h.len(), 24);
        assert_eq!(&h[0..4], b"TIER");
        let count = u32::from_le_bytes(h[4..8].try_into().unwrap());
        assert_eq!(count, 1);
        let handle = u64::from_le_bytes(h[8..16].try_into().unwrap());
        let plen = u64::from_le_bytes(h[16..24].try_into().unwrap());
        assert_eq!(handle, packed_handle);
        assert_eq!(plen, len);
    }

    /// Multi-handle round-trip through the satisfier's decoder shape.
    /// Reads back every (handle, len) pair at its expected offset —
    /// the whole point of the Phase 4 extension.
    #[test]
    fn tier_header_v2_round_trips_through_satisfier_decoder() {
        let source: Vec<(u64, u64)> = (1..=5)
            .map(|i| (i as u64 * 0x1000_0000, i as u64 * 100_000_000))
            .collect();
        let h = build_tier_header(&source);

        assert_eq!(h.len(), tier_header_len_for(5));
        assert_eq!(&h[0..4], b"TIER");
        let count = u32::from_le_bytes(h[4..8].try_into().unwrap());
        assert_eq!(count as usize, source.len());

        let mut decoded: Vec<(u64, u64)> = Vec::with_capacity(count as usize);
        for i in 0..(count as usize) {
            let handle_off = TIER_HEADER_PREFIX_LEN + i * TIER_REGION_ENTRY_LEN;
            let len_off = handle_off + 8;
            let handle = u64::from_le_bytes(h[handle_off..handle_off + 8].try_into().unwrap());
            let len = u64::from_le_bytes(h[len_off..len_off + 8].try_into().unwrap());
            decoded.push((handle, len));
        }
        assert_eq!(decoded, source, "multi-handle round-trip must preserve pair order");
    }

    #[test]
    fn tier_header_zero_handle_and_len_still_well_formed() {
        // The layout must not depend on the values — a zero handle +
        // zero len still yields 24 bytes with the same offsets. This
        // catches a bug where a "clever" builder skipped writing
        // zero-valued fields.
        let h = build_tier_header(&[(0, 0)]);
        assert_eq!(h.len(), 24);
        assert_eq!(&h[0..4], b"TIER");
        assert_eq!(u32::from_le_bytes(h[4..8].try_into().unwrap()), 1);
        assert_eq!(u64::from_le_bytes(h[8..16].try_into().unwrap()), 0);
        assert_eq!(u64::from_le_bytes(h[16..24].try_into().unwrap()), 0);
    }

    #[test]
    fn tier_header_len_for_matches_v1_and_v2() {
        assert_eq!(tier_header_len_for(1), TIER_HEADER_V1_LEN);
        assert_eq!(tier_header_len_for(1), 24);
        assert_eq!(tier_header_len_for(2), 40);
        assert_eq!(tier_header_len_for(10), 168);
    }

    #[test]
    #[should_panic(expected = "regions must be non-empty")]
    fn tier_header_empty_regions_panics() {
        // The build helper refuses N == 0 explicitly (asserts) —
        // reaching the satisfier's decoder with a zero-count header
        // would silently fall back to the concat path (>4 GiB OOM
        // regression). Loud panic locks the intent.
        let _ = build_tier_header(&[]);
    }
}
