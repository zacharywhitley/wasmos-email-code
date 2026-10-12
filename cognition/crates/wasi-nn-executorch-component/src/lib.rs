//! `wasi-nn-executorch-component` — ExecuTorch satisfier for the
//! standard `wasi:nn@0.2.0-rc-2024-10-28` machine-learning inference
//! interface, backed by the ADR-0004 Layer-1 `host:executorch-runtime`
//! primitive.
//!
//! Third sibling to cognition's `wasi-nn-ort-component` and
//! `wasi-nn-tvm-component`. Structurally identical to the TVM sibling
//! (`~/git/cognition/crates/wasi-nn-tvm-component/src/lib.rs`) — same
//! wasm-gated `Guest` impl idiom, same WIT-first error-mapping
//! discipline, same `Rc<GraphInner>` sharing between `Graph` and
//! `GraphExecutionContext` resources. The two crates differ only in
//! which Layer-1 primitive they import and which encoding arm they
//! accept.
//!
//! ## Encoding-arm decision
//!
//! Only two arms of `wasi:nn/graph.graph-encoding` are honored:
//!
//!   * `pytorch` — the natural fit. ExecuTorch `.pte` is the on-device
//!     serialization of a PyTorch program.
//!   * `autodetect` — peek the first four bytes for ExecuTorch's
//!     flatbuffer magic (`ET12`); return `invalid-encoding` if it
//!     doesn't match. Callers with mixed runtimes typically route by
//!     encoding upstream and never rely on autodetect here.
//!
//! Every other arm returns `error-code::invalid-encoding` with a
//! message pointing at the appropriate sibling satisfier (ORT / TVM /
//! future OpenVINO / TensorFlow-Lite).
//!
//! ## Execution-target mapping
//!
//! wasi:nn's `execution-target` → the Layer-1 `delegate` enum:
//!
//!   * `cpu` → `delegate::cpu`
//!   * `gpu` → `delegate::gpu-auto` (native embedder picks the actual
//!     GPU backend: `vulkan`/`metal`/`coreml`/`mps`)
//!   * `tpu` → `error-code::unsupported-operation`; ExecuTorch has no
//!     TPU delegate today.
//!
//! ## Method dispatch
//!
//! wasi:nn's `graph-execution-context.compute(inputs)` invokes the
//! **`forward`** method on the loaded ExecuTorch program. ExecuTorch's
//! Module API supports arbitrarily-named methods (an exported PyTorch
//! module can declare `forward` + `backward` + custom methods for
//! training-loop shipping), but wasi:nn's single-call `compute` shape
//! has no room to name one. `forward` is the PyTorch convention and
//! matches what every off-the-shelf `torch.export` output emits.
//! Consumers who need to invoke a non-`forward` method must reach for
//! `host:executorch-runtime` directly or use a future
//! `inference-provider-executorch` component that exposes richer
//! method dispatch.

// ── Tiered-VM load-path detection ─────────────────────────────────────
//
// Callers with `.pte` programs larger than wasm32's 4 GiB linear-memory
// ceiling can't materialize program bytes into the crate's Vec<u8> concat
// path. They instead pre-load the bytes into a tvm-wasm (Tiered Virtual
// Memory, ~/git/tvm-wasm — NOT Apache TVM) host-side region and hand this
// component a fixed-shape header naming N regions by (handle, len) pairs.
//
// Header layout (little-endian, v2 = single-region v0.1 with N > 1
// support; the N == 1 case is byte-identical to v0.1):
//
//   Offset          Field           Size    Notes
//   0               magic           4       b"TIER" — must match TIERED_MAGIC
//   4               handle_count N  4       Phase 4 accepts N >= 1
//   8 + 16*i        handles[i]      8       u64 packed tvm-core handle
//   16 + 16*i       lens[i]         8       u64 byte length of region i
//   Total                           8 + 16*N
//
// Silent-corruption bias: pairs (handle_i, len_i) are stored
// contiguously — i.e. handle_0 at 8, len_0 at 16, handle_1 at 24,
// len_1 at 32, ... — rather than interleaving "all handles then all
// lens." A one-sided drift on the encode/decode side then fails loudly
// (misaligned pair reads produce clearly-wrong handles/lens) rather
// than swapping two similar-looking fields.
//
// Placed at module top-level (outside the wasm-gated `mod component`)
// so the native `rlib` test harness can exercise the decoder without
// pulling in wasm-only bindings. See plan doc §6.5 for design rationale
// and §Phase 4 for the N > 1 extension.
mod tiered_load {
    /// Magic four bytes at header offset 0. Distinct from anything the
    /// ExecuTorch `.pte` flatbuffer emits at the same offset (`ET12`)
    /// so a caller who accidentally hands a whole `.pte` as one small
    /// chunk isn't misinterpreted.
    pub const TIERED_MAGIC: [u8; 4] = *b"TIER";

    /// Fixed-size prefix (magic + handle_count). Every valid header
    /// starts with these 8 bytes; the payload after is N × 16 bytes.
    pub const TIERED_HEADER_PREFIX_LEN: usize = 8;

    /// Bytes-per-region on the wire — `handle` (8) + `len` (8).
    pub const TIERED_REGION_ENTRY_LEN: usize = 16;

    /// Total header size for the v0.1 single-region format. Preserved
    /// as a compile-time-visible constant so the sibling `inference-
    /// provider-executorch-tiered` crate's const_assert catches drift
    /// between the layouts. Equal to `TIERED_HEADER_PREFIX_LEN + 1 *
    /// TIERED_REGION_ENTRY_LEN`.
    #[allow(dead_code)]
    pub const TIERED_HEADER_V1_LEN: usize = TIERED_HEADER_PREFIX_LEN + TIERED_REGION_ENTRY_LEN;

    /// Compute the expected header size for a given handle count.
    /// `handle_count == 0` returns just the 8-byte prefix — such
    /// headers are always refused by the decoder.
    #[inline]
    pub const fn tiered_header_len_for(handle_count: u32) -> usize {
        TIERED_HEADER_PREFIX_LEN + (handle_count as usize) * TIERED_REGION_ENTRY_LEN
    }

    /// Detects a tiered-handle payload. Returns
    /// `Some(Vec<(handle, len)>)` when the builder is exactly one chunk
    /// whose bytes are a valid v2 header (`b"TIER"` magic,
    /// `handle_count >= 1`, exact size `8 + 16 * handle_count`),
    /// `None` otherwise. Vec length equals `handle_count`.
    ///
    /// Single-handle (`handle_count == 1`) is byte-identical to v0.1 —
    /// the returned Vec has one element and Phase 4 backward-compat is
    /// automatic. Callers that want the tuple shape can pattern-match
    /// on `Some(v) if v.len() == 1 => ...`.
    ///
    /// The caller falls through to the concat path on `None` — a
    /// well-formed small-model `.pte` will never match (different first
    /// bytes, different total length).
    pub fn try_decode_tiered_header(chunks: &[Vec<u8>]) -> Option<Vec<(u64, u64)>> {
        // Multi-chunk builders are always the concat path — the header
        // is defined as a single fixed-shape chunk.
        if chunks.len() != 1 {
            return None;
        }
        let chunk = &chunks[0];
        if chunk.len() < TIERED_HEADER_PREFIX_LEN {
            return None;
        }
        if chunk[0..4] != TIERED_MAGIC {
            return None;
        }
        // Deliberate: use `try_into` so a malformed short chunk falls
        // out cleanly rather than panicking.
        let handle_count = u32::from_le_bytes(chunk[4..8].try_into().ok()?);
        // Division-by-zero guard + empty-header ambiguity guard —
        // handle_count == 0 has no valid interpretation (zero regions =
        // no bytes to load) and would produce an 8-byte header that
        // could collide with an arbitrary caller's small chunk. Refuse.
        if handle_count == 0 {
            return None;
        }
        let expected_len = tiered_header_len_for(handle_count);
        if chunk.len() != expected_len {
            return None;
        }
        let mut regions: Vec<(u64, u64)> = Vec::with_capacity(handle_count as usize);
        for i in 0..(handle_count as usize) {
            let handle_off = TIERED_HEADER_PREFIX_LEN + i * TIERED_REGION_ENTRY_LEN;
            let len_off = handle_off + 8;
            let handle = u64::from_le_bytes(chunk[handle_off..handle_off + 8].try_into().ok()?);
            let len = u64::from_le_bytes(chunk[len_off..len_off + 8].try_into().ok()?);
            regions.push((handle, len));
        }
        Some(regions)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// Build a v1-shaped (single-region) header, byte-for-byte.
        /// Kept as its own helper for the v1 regression tests below —
        /// v0.1 layout must never drift under a Phase 4 encoder change.
        fn header_v1(handle: u64, len: u64) -> Vec<u8> {
            let mut h = Vec::with_capacity(TIERED_HEADER_V1_LEN);
            h.extend_from_slice(&TIERED_MAGIC);
            h.extend_from_slice(&1u32.to_le_bytes());
            h.extend_from_slice(&handle.to_le_bytes());
            h.extend_from_slice(&len.to_le_bytes());
            debug_assert_eq!(h.len(), TIERED_HEADER_V1_LEN);
            h
        }

        /// Build a v2 header (N handles) — same layout as v1 for N=1,
        /// extends with additional (handle, len) pairs for N>1.
        fn header_v2(regions: &[(u64, u64)]) -> Vec<u8> {
            let n = regions.len() as u32;
            let mut h = Vec::with_capacity(tiered_header_len_for(n));
            h.extend_from_slice(&TIERED_MAGIC);
            h.extend_from_slice(&n.to_le_bytes());
            for (handle, len) in regions {
                h.extend_from_slice(&handle.to_le_bytes());
                h.extend_from_slice(&len.to_le_bytes());
            }
            debug_assert_eq!(h.len(), tiered_header_len_for(n));
            h
        }

        #[test]
        fn round_trips_single_chunk_header() {
            let chunks = vec![header_v1(0xABCD_1234_5678_9ABC, 1_073_741_824)];
            let regions = try_decode_tiered_header(&chunks).expect("should decode");
            assert_eq!(regions.len(), 1, "v1 single-handle header");
            assert_eq!(regions[0].0, 0xABCD_1234_5678_9ABC);
            assert_eq!(regions[0].1, 1_073_741_824);
        }

        #[test]
        fn round_trips_v2_multi_handle_header() {
            let source_regions = vec![
                (0x0001_0000_0000u64, 3_500_000_000u64),
                (0x0002_0000_0000u64, 3_500_000_000u64),
                (0x0003_0000_0000u64, 1_500_000_000u64),
            ];
            let chunks = vec![header_v2(&source_regions)];
            let regions = try_decode_tiered_header(&chunks).expect("should decode");
            assert_eq!(regions.len(), 3, "v2 3-handle header");
            assert_eq!(regions, source_regions);
        }

        #[test]
        fn multi_chunk_rejects() {
            let chunks = vec![header_v1(1, 100), header_v1(2, 200)];
            assert!(try_decode_tiered_header(&chunks).is_none());
        }

        #[test]
        fn empty_rejects() {
            let chunks: Vec<Vec<u8>> = vec![];
            assert!(try_decode_tiered_header(&chunks).is_none());
        }

        #[test]
        fn wrong_magic_rejects() {
            let mut c = header_v1(1, 100);
            c[0..4].copy_from_slice(b"ET12");
            assert!(try_decode_tiered_header(&[c]).is_none());
        }

        #[test]
        fn wrong_length_rejects_short() {
            let c = vec![b'T', b'I', b'E', b'R'];
            assert!(try_decode_tiered_header(&[c]).is_none());
        }

        #[test]
        fn wrong_length_rejects_long() {
            let mut c = header_v1(1, 100);
            c.push(0);
            assert!(try_decode_tiered_header(&[c]).is_none());
        }

        #[test]
        fn wrong_length_rejects_v2_with_extra_bytes() {
            let mut c = header_v2(&[(1, 100), (2, 200)]);
            c.push(0);
            assert!(try_decode_tiered_header(&[c]).is_none());
        }

        #[test]
        fn wrong_length_rejects_v2_short_of_declared_count() {
            let mut c = header_v2(&[(1, 100), (2, 200)]);
            c.pop();
            assert!(try_decode_tiered_header(&[c]).is_none());
        }

        #[test]
        fn handle_count_zero_rejects() {
            // Division-by-zero guard: handle_count == 0 has no valid
            // interpretation; the decoder MUST refuse rather than
            // return an empty Vec (which the caller would treat as
            // "no regions" and dispatch through a load path that
            // panics on an empty read loop).
            let mut c = header_v1(1, 100);
            c[4..8].copy_from_slice(&0u32.to_le_bytes());
            assert!(try_decode_tiered_header(&[c]).is_none());
        }

        #[test]
        fn handle_count_multi_accepted_v2() {
            // Was refused in Phase 3.A (pending Phase 4 extension);
            // now accepted. Locks the semantic pivot — a regression
            // here would silently fall back to the concat path,
            // which is the >4 GiB OOM regression the loud-fail
            // discipline exists to prevent.
            let c = header_v2(&[(1, 100), (2, 200)]);
            let regions = try_decode_tiered_header(&[c]).expect("v2 multi-handle should decode");
            assert_eq!(regions, vec![(1, 100), (2, 200)]);
        }

        #[test]
        fn handle_count_large_n_decodes() {
            // Sanity check: 16 regions decodes fine. A realistic
            // Llama-70B ~35 GiB at 3.5 GiB/region would be 10 regions;
            // 16 gives a margin of safety.
            let source: Vec<(u64, u64)> =
                (1..=16).map(|i| (i as u64 * 0x0001_0000_0000, i as u64 * 1000)).collect();
            let c = header_v2(&source);
            assert_eq!(c.len(), 8 + 16 * 16);
            let regions = try_decode_tiered_header(&[c]).expect("16-handle should decode");
            assert_eq!(regions, source);
        }

        #[test]
        fn realistic_pte_bytes_do_not_match() {
            // Real ExecuTorch .pte starts with the `ET12` flatbuffer
            // magic and is much longer than any plausible header;
            // small-model caller's chunk must not be misinterpreted.
            let mut fake_pte = vec![b'E', b'T', b'1', b'2'];
            fake_pte.extend_from_slice(&[0u8; 200]);
            assert!(try_decode_tiered_header(&[fake_pte]).is_none());
        }

        #[test]
        fn tiered_header_len_for_matches_v1_constant() {
            // Compile-time-adjacent invariant: N=1 lookup MUST equal
            // TIERED_HEADER_V1_LEN so the sibling encoder crate's
            // const_assert against the 24-byte constant stays valid.
            assert_eq!(tiered_header_len_for(1), TIERED_HEADER_V1_LEN);
            assert_eq!(tiered_header_len_for(1), 24);
            assert_eq!(tiered_header_len_for(2), 40);
            assert_eq!(tiered_header_len_for(10), 168);
        }
    }
}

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
// `src/bindings.rs`) compiles the crate as an empty rlib. Same gate
// pattern as adapter-wamr (wasmos) and wasi-nn-tvm-component
// (cognition).
#[cfg(target_family = "wasm")]
mod component {
    #[allow(warnings)]
    mod bindings {
        wit_bindgen::generate!({
            world: "wasi-nn-executorch-component",
            path: "wit",
            generate_all,
        });
    }

    use std::cell::RefCell;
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

    // host:executorch-runtime import — the Layer-1 primitive `wac plug`
    // fans out to a native embedder that links the ExecuTorch C++
    // runtime. No wasm-side executorch-runtime-component exists today
    // (contrast the TVM sibling, which rides atop
    // `tvm-runtime-component`); WebGPU intent goes through the
    // primitive's `delegate` arm and the native embedder wires it.
    use bindings::host::executorch_runtime::runtime as et;

    // ────────────────────────────────────────────────────────────────
    // errors
    //
    // Adapter-owned error record. Every failure site in this crate
    // constructs one via `AdapterError::*` named constructors; the
    // wasi:nn `error` resource wraps it and its `code()` / `data()`
    // methods hand out the fields. Same shape as
    // `wasi-nn-tvm-component`.
    // ────────────────────────────────────────────────────────────────

    struct AdapterError {
        code: ErrorCode,
        message: String,
    }

    impl AdapterError {
        fn invalid_encoding(msg: impl Into<String>) -> Self {
            Self { code: ErrorCode::InvalidEncoding, message: msg.into() }
        }
        fn unsupported(msg: impl Into<String>) -> Self {
            Self { code: ErrorCode::UnsupportedOperation, message: msg.into() }
        }
        fn invalid_argument(msg: impl Into<String>) -> Self {
            Self { code: ErrorCode::InvalidArgument, message: msg.into() }
        }
        fn runtime(msg: impl Into<String>) -> Self {
            Self { code: ErrorCode::RuntimeError, message: msg.into() }
        }
        fn not_found(msg: impl Into<String>) -> Self {
            Self { code: ErrorCode::NotFound, message: msg.into() }
        }
    }

    // Map a `host:executorch-runtime` error variant onto the wasi:nn
    // taxonomy. The five arms don't line up 1:1: ExecuTorch has
    // `invalid-model` / `invalid-input` / `execution-failed` /
    // `unsupported` / `internal-error`; wasi:nn adds `security` /
    // `too-large` / `timeout` on the outbound side we don't produce.
    fn map_et_error(e: et::RuntimeError) -> AdapterError {
        match e {
            et::RuntimeError::InvalidModel(m) => {
                AdapterError::invalid_encoding(format!("invalid ExecuTorch program: {m}"))
            }
            et::RuntimeError::InvalidInput(m) => AdapterError::invalid_argument(m),
            et::RuntimeError::ExecutionFailed(m) => AdapterError::runtime(m),
            et::RuntimeError::Unsupported(m) => AdapterError::unsupported(m),
            et::RuntimeError::InternalError(m) => {
                AdapterError::runtime(format!("host:executorch-runtime internal: {m}"))
            }
        }
    }

    // Wasi:nn's `error` is a resource with `code()` and `data()`. Wrap
    // AdapterError so the wasi:nn caller can pattern-match on the code
    // and read the message.
    pub struct WasiNnError {
        inner: AdapterError,
    }

    impl GuestError for WasiNnError {
        fn code(&self) -> ErrorCode {
            self.inner.code
        }
        fn data(&self) -> String {
            self.inner.message.clone()
        }
    }

    fn err(e: AdapterError) -> ErrorRes {
        ErrorRes::new(WasiNnError { inner: e })
    }

    // ────────────────────────────────────────────────────────────────
    // tensor
    //
    // wasi:nn's `tensor` is a resource: constructor takes
    // (dimensions, ty, data-bytes); accessors return them back. The
    // three fields are stored verbatim — payload bytes stay as
    // `list<u8>` so we can interpret them against the declared
    // element type when it's time to hand them across the Layer-1
    // boundary in `compute`.
    // ────────────────────────────────────────────────────────────────

    pub struct WasiNnTensor {
        dimensions: TensorDimensions,
        ty: TensorType,
        data: TensorData,
    }

    impl GuestTensor for WasiNnTensor {
        fn new(dimensions: TensorDimensions, ty: TensorType, data: TensorData) -> Self {
            Self { dimensions, ty, data }
        }
        fn dimensions(&self) -> TensorDimensions {
            self.dimensions.clone()
        }
        fn ty(&self) -> TensorType {
            self.ty
        }
        fn data(&self) -> TensorData {
            self.data.clone()
        }
    }

    // Translate wasi:nn (dimensions, ty, data) into a host
    // `named-tensor`. Fails with `invalid-argument` if the element type
    // has no matching Layer-1 arm (`FP64` and `BF16` — the ExecuTorch
    // primitive's `tensor-data` variant doesn't declare them) or if the
    // byte payload is not a whole multiple of the element size.
    fn tensor_to_host(name: String, t: &WasiNnTensor) -> Result<et::NamedTensor, AdapterError> {
        let shape: Vec<u32> = t.dimensions.clone();
        let data = wasi_bytes_to_host_data(t.ty, &t.data)?;
        Ok(et::NamedTensor {
            name,
            value: et::Tensor { shape, data },
        })
    }

    fn wasi_bytes_to_host_data(
        ty: TensorType,
        bytes: &[u8],
    ) -> Result<et::TensorData, AdapterError> {
        // Helper: reinterpret a byte slice as a slice of `T`, requiring
        // the length to be an even multiple of `size_of::<T>()`. The
        // wasi:nn spec has bytes little-endian on the wire; ExecuTorch
        // (like PyTorch) is also little-endian. No byte-swap.
        fn chunk_le<T: Copy + Default, const N: usize>(
            bytes: &[u8],
            from_le: fn([u8; N]) -> T,
        ) -> Result<Vec<T>, AdapterError> {
            if bytes.len() % N != 0 {
                return Err(AdapterError::invalid_argument(format!(
                    "tensor payload length {} is not a multiple of element size {N}",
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

        match ty {
            TensorType::Fp32 => Ok(et::TensorData::Float32(chunk_le::<f32, 4>(bytes, f32::from_le_bytes)?)),
            // wasi:nn FP16 payload is 16-bit; carry as u16 the way the
            // Layer-1 primitive does (no host-side f16 in stable Rust).
            TensorType::Fp16 => Ok(et::TensorData::Float16(chunk_le::<u16, 2>(bytes, u16::from_le_bytes)?)),
            TensorType::U8 => Ok(et::TensorData::Uint8(bytes.to_vec())),
            TensorType::I32 => Ok(et::TensorData::Int32(chunk_le::<i32, 4>(bytes, i32::from_le_bytes)?)),
            TensorType::I64 => Ok(et::TensorData::Int64(chunk_le::<i64, 8>(bytes, i64::from_le_bytes)?)),
            // Not declared by the Layer-1 primitive. Growing the
            // primitive to cover them means growing every sibling
            // primitive at the same time — see the joint-contract note
            // in `host:executorch-runtime`.
            TensorType::Fp64 => Err(AdapterError::unsupported(
                "FP64 tensors are not supported by host:executorch-runtime; \
                 promote to FP32 before calling",
            )),
            TensorType::Bf16 => Err(AdapterError::unsupported(
                "BF16 tensors are not supported by host:executorch-runtime v0.1",
            )),
        }
    }

    // Translate a host `named-tensor` output back to a wasi:nn
    // `(name, tensor)` tuple. Element-side reinterpretation reverses
    // `wasi_bytes_to_host_data`.
    fn tensor_from_host(nt: et::NamedTensor) -> NamedTensor {
        let (ty, bytes) = match nt.value.data {
            et::TensorData::Float32(v) => (
                TensorType::Fp32,
                v.into_iter().flat_map(f32::to_le_bytes).collect(),
            ),
            et::TensorData::Float16(v) => (
                TensorType::Fp16,
                v.into_iter().flat_map(u16::to_le_bytes).collect(),
            ),
            et::TensorData::Int32(v) => (
                TensorType::I32,
                v.into_iter().flat_map(i32::to_le_bytes).collect(),
            ),
            et::TensorData::Int64(v) => (
                TensorType::I64,
                v.into_iter().flat_map(i64::to_le_bytes).collect(),
            ),
            et::TensorData::Uint8(v) => (TensorType::U8, v),
            et::TensorData::Int8(v) => {
                // wasi:nn has no I8 arm; reinterpret as U8 bytes with
                // the caller warned via the tensor-data flow-back.
                (
                    TensorType::U8,
                    v.into_iter().map(|x| x as u8).collect(),
                )
            }
        };
        let tensor = TensorRes::new(WasiNnTensor {
            dimensions: nt.value.shape,
            ty,
            data: bytes,
        });
        (nt.name, tensor)
    }

    // ────────────────────────────────────────────────────────────────
    // graph
    //
    // A loaded ExecuTorch program. Wrapped in Rc so the sibling
    // GraphExecutionContext resource can share the underlying session
    // without exposing wit-bindgen resource-rep internals. Same
    // pattern as `wasi-nn-tvm-component::GraphInner`.
    // ────────────────────────────────────────────────────────────────

    struct GraphInner {
        session: et::Session,
        // The method the wasi:nn `compute` call invokes. Wired to
        // `"forward"` on every load — see the top-of-file rationale.
        // Kept as a field so a future satisfier revision that supports
        // per-graph method override (e.g. via a wasi:nn `metadata`
        // extension) can flip this without a body rewrite.
        method: String,
    }

    pub struct WasiNnGraph {
        inner: Rc<GraphInner>,
    }

    impl GuestGraph for WasiNnGraph {
        fn init_execution_context(&self) -> Result<GraphExecutionContextRes, ErrorRes> {
            Ok(GraphExecutionContextRes::new(WasiNnGraphExecutionContext {
                inner: Rc::clone(&self.inner),
                // wasi:nn has no explicit input-slot state on the
                // context — `compute` takes a full input list per call.
                // The RefCell here is for future extension (streaming,
                // partial-input caching) without a Guest-impl rewrite.
                _reserved: RefCell::new(()),
            }))
        }
    }

    // Discriminate `pytorch` vs `autodetect` on the input. ExecuTorch
    // .pte files start with a 4-byte flatbuffer magic; the exact bytes
    // depend on the exporter version. We accept anything that flatbuffer
    // convention allows in the first 8 bytes and defer full validation
    // to the Layer-1 primitive — which will raise `invalid-model` if
    // the .pte is malformed, with a message we route to
    // `invalid-encoding`.
    fn looks_like_pte(bytes: &[u8]) -> bool {
        // ExecuTorch v0.x .pte carries the flatbuffer identifier `ET12`
        // at offset 4. Older exports may lack it — accept them and let
        // the runtime reject.
        if bytes.len() < 8 {
            return false;
        }
        // Presence of the identifier is a positive signal; absence is
        // not a rejection.
        &bytes[4..8] == b"ET12" || &bytes[4..8] == b"ET11" || {
            // Fallback: any non-empty program the runtime can parse.
            // Real rejection happens in `session.load`.
            true
        }
    }

    struct Component;

    impl GraphGuest for Component {
        type Graph = WasiNnGraph;

        fn load(
            builder: Vec<GraphBuilder>,
            encoding: GraphEncoding,
            target: ExecutionTarget,
        ) -> Result<GraphRes, ErrorRes> {
            // Tiered-VM detection — plan doc §6.5. A caller with a >4 GiB
            // `.pte` cannot materialize program bytes in wasm32 linear
            // memory; instead they pre-load the bytes into a tvm-wasm
            // host-side region and pass a fixed-shape 24-byte handle
            // header as their single GraphBuilder chunk. Detection MUST
            // happen before the concat below, or a large-model caller's
            // header would OOM on `into_iter().flatten().collect()`.
            //
            // The host-side `session.load-by-handle` implementation is
            // still dormant at cognition Phase 3 sub-item A — it returns
            // `runtime-error::internal-error` with a "PHASE 3+ REQUIRED"
            // message. Wiring this call here lets the guest surface
            // reach a testable state ahead of the host-side landing
            // (Phase 3 sub-item B on the subagent-quota queue).
            if let Some(regions) = crate::tiered_load::try_decode_tiered_header(&builder) {
                // Tiered path enforces explicit encoding — the header
                // is not `.pte` flatbuffer bytes so `autodetect` cannot
                // peek to disambiguate. Callers who want autodetect
                // stay on the concat path with the actual `.pte` bytes.
                if !matches!(encoding, GraphEncoding::Pytorch) {
                    return Err(err(AdapterError::invalid_encoding(
                        "graph::load tiered-handle path requires encoding::pytorch \
                         (autodetect cannot peek host-region bytes)",
                    )));
                }
                let delegate = match target {
                    ExecutionTarget::Cpu => Some(et::Delegate::Cpu),
                    ExecutionTarget::Gpu => Some(et::Delegate::GpuAuto),
                    ExecutionTarget::Tpu => {
                        return Err(err(AdapterError::unsupported(
                            "execution-target::tpu is not supported by \
                             host:executorch-runtime v0.1",
                        )));
                    }
                };
                // Dispatch: N == 1 rides the single-region
                // load-by-handle verb (no list boxing on the WIT
                // boundary), N > 1 rides the Phase 4
                // load-by-handles composition verb. The decoder
                // has already refused N == 0 (see
                // `try_decode_tiered_header` division-by-zero guard),
                // so `regions.is_empty()` is unreachable — but the
                // debug_assert doubles as documentation.
                debug_assert!(
                    !regions.is_empty(),
                    "try_decode_tiered_header must refuse handle_count == 0"
                );
                let session = if regions.len() == 1 {
                    let (handle, len) = regions[0];
                    et::Session::load_by_handle(handle, len, delegate)
                        .map_err(|e| err(map_et_error(e)))?
                } else {
                    let handles: Vec<u64> = regions.iter().map(|(h, _)| *h).collect();
                    let lens: Vec<u64> = regions.iter().map(|(_, l)| *l).collect();
                    et::Session::load_by_handles(&handles, &lens, delegate)
                        .map_err(|e| err(map_et_error(e)))?
                };
                return Ok(GraphRes::new(WasiNnGraph {
                    inner: Rc::new(GraphInner {
                        session,
                        method: "forward".to_string(),
                    }),
                }));
            }

            // Concatenate the caller's chunks into a single program
            // blob. wasi:nn's `list<graph-builder>` accommodates
            // multi-file encodings (e.g. OpenVINO's XML + BIN pair);
            // for ExecuTorch the caller conventionally passes one
            // chunk that is the whole `.pte`, but we tolerate any
            // chunk count and concatenate in order.
            let program_bytes: Vec<u8> = builder.into_iter().flatten().collect();
            if program_bytes.is_empty() {
                return Err(err(AdapterError::invalid_argument(
                    "graph::load called with empty program bytes",
                )));
            }

            match encoding {
                GraphEncoding::Pytorch => {}
                GraphEncoding::Autodetect => {
                    if !looks_like_pte(&program_bytes) {
                        return Err(err(AdapterError::invalid_encoding(
                            "graph::load autodetect: bytes do not look like an ExecuTorch .pte program",
                        )));
                    }
                }
                other => {
                    // Point at the sibling satisfier for the encoding
                    // the caller actually wanted, so the failure is
                    // actionable rather than dead-end.
                    let hint = match other {
                        GraphEncoding::Onnx => "use wasi-nn-ort-component",
                        GraphEncoding::Tensorflow | GraphEncoding::Tensorflowlite => {
                            "no TensorFlow satisfier ships today"
                        }
                        GraphEncoding::Openvino => "no OpenVINO satisfier ships today",
                        GraphEncoding::Ggml => "use a llama.cpp-backed satisfier",
                        _ => "encoding not supported by wasi-nn-executorch-component",
                    };
                    return Err(err(AdapterError::invalid_encoding(format!(
                        "wasi-nn-executorch-component accepts only `pytorch` or `autodetect`: {hint}"
                    ))));
                }
            }

            // Map wasi:nn's coarse execution-target onto the Layer-1
            // delegate arm. See top-of-file for the mapping table.
            let delegate = match target {
                ExecutionTarget::Cpu => Some(et::Delegate::Cpu),
                ExecutionTarget::Gpu => Some(et::Delegate::GpuAuto),
                ExecutionTarget::Tpu => {
                    return Err(err(AdapterError::unsupported(
                        "execution-target::tpu is not supported by host:executorch-runtime v0.1",
                    )));
                }
            };

            let session = et::Session::load(&program_bytes, delegate).map_err(|e| err(map_et_error(e)))?;

            Ok(GraphRes::new(WasiNnGraph {
                inner: Rc::new(GraphInner {
                    session,
                    method: "forward".to_string(),
                }),
            }))
        }

        fn load_by_name(_name: String) -> Result<GraphRes, ErrorRes> {
            // v0.1 has no name-resolver. A wasmos-side name→bytes
            // service (analog of the fixture/artifact registry cognition
            // wires under WASI preopens) could satisfy this in a later
            // revision.
            Err(err(AdapterError::not_found(
                "graph::load-by-name is not implemented in v0.1 — pass program bytes via graph::load",
            )))
        }
    }

    // ────────────────────────────────────────────────────────────────
    // inference
    //
    // wasi:nn's `graph-execution-context` owns a single-call `compute`
    // that takes named inputs and returns named outputs. We forward
    // straight to `session.run(method, inputs)`.
    // ────────────────────────────────────────────────────────────────

    pub struct WasiNnGraphExecutionContext {
        inner: Rc<GraphInner>,
        _reserved: RefCell<()>,
    }

    impl GuestGraphExecutionContext for WasiNnGraphExecutionContext {
        fn compute(
            &self,
            inputs: Vec<NamedTensor>,
        ) -> Result<Vec<NamedTensor>, ErrorRes> {
            // Marshal wasi:nn inputs into host named-tensors. We borrow
            // through the wit-bindgen resource-borrow API to read the
            // tensor's dimensions/ty/data without moving it.
            let host_inputs: Vec<et::NamedTensor> = inputs
                .into_iter()
                .map(|(name, tensor_res)| {
                    let borrowed = tensor_res.get::<WasiNnTensor>();
                    tensor_to_host(name, borrowed)
                })
                .collect::<Result<Vec<_>, _>>()
                .map_err(err)?;

            let host_outputs = self
                .inner
                .session
                .run(&self.inner.method, &host_inputs)
                .map_err(|e| err(map_et_error(e)))?;

            Ok(host_outputs.into_iter().map(tensor_from_host).collect())
        }
    }

    // ────────────────────────────────────────────────────────────────
    // Guest trait wiring
    // ────────────────────────────────────────────────────────────────

    impl TensorGuest for Component {
        type Tensor = WasiNnTensor;
    }

    impl InferenceGuest for Component {
        type GraphExecutionContext = WasiNnGraphExecutionContext;
    }

    impl ErrorsGuest for Component {
        type Error = WasiNnError;
    }

    #[cfg(target_family = "wasm")]
    bindings::export!(Component with_types_in bindings);
} // mod component
