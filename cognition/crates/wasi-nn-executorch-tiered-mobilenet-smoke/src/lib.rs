//! `wasi-nn-executorch-tiered-mobilenet-smoke` — minimal wasi:nn +
//! host:graph-loader consumer for the tiered ExecuTorch (CPU / xnnpack)
//! lane. Structural sibling of `wasi-nn-executorch-mobilenet-smoke`;
//! the Phase 5.1 (`docs/tvm-tiered-vm-integration-plan.md` §Phase 5)
//! correctness gate for the tiered load path.
//!
//! # Deviations from the non-tiered sibling
//!
//! - The smoke NEVER reads the model file itself. Instead it calls
//!   `host:graph-loader/loader.load-into-tvm-composed(path, None)` to
//!   stage the `.pte` into a Tiered VM (tvm-wasm) region on the host,
//!   then builds a 24-byte v0.1 TIER header (or an 8+16*N v0.2 header
//!   in the multi-region case, though the small MobileNetV2 fixture
//!   always fits in one region) and hands it to `wasi:nn/graph::load`.
//!   The satisfier detects the header shape and dispatches through
//!   `host:executorch-runtime/runtime.session::load-by-handle(s)` on
//!   the host side.
//!
//! - The wasm-side stack for the model-load path is 24 bytes of header
//!   + a `String` name — even a Llama-13B-Q4 `.pte` would not pressure
//!   the wasm32 4 GiB linear-memory ceiling. That is the whole point
//!   of the tiered lane.
//!
//! - The input tensor bytes still flow through wasi:nn as a normal
//!   `Vec<u8>` — that's a small (602 KiB for MobileNetV2's 1x3x224x224
//!   fp32 input) transient that the wasm satisfier handles the same
//!   way ExecuTorch's normal path does. Only the model bytes take the
//!   tiered detour.
//!
//! # Contract (`wasi:cli/run` path)
//!
//! For `wasi:cli/run`:
//!   * `argv[1]` — model file path on the host (host-side path, NOT a
//!     WASI preopen — `host:graph-loader.load-into-tvm-composed` opens
//!     the file directly on the host with its own filesystem
//!     capability). Falls back to
//!     `WASI_NN_EXECUTORCH_SMOKE_MODEL_PATH` then to a hard-coded
//!     absolute path under `$HOME/git/cognition-models/`.
//!   * `argv[2]` — input tensor file path (WASI preopen-relative — this
//!     one IS read via `std::fs::read` since it's small enough to
//!     stream directly through wasi:nn/tensor). Falls back to
//!     `WASI_NN_EXECUTORCH_SMOKE_INPUT_PATH` then to
//!     `/models/mobilenet_v2_sample.bin`.
//!
//! For `tester.run(model-path, input-path)`:
//!   * `model-path` is a host-side path (see above).
//!   * `input-path` is consumed verbatim as a `std::fs::read` input.

// TIER header layout — kept in lockstep with:
//   - `crates/inference-provider-executorch-tiered/src/lib.rs::build_tier_header`
//   - `crates/wasi-nn-executorch-component/src/lib.rs::tiered_load`
//
// Rather than pull the tiered provider crate as a dependency (which
// would drag its `tegmentum:ai/inference` bindings into this smoke's
// world for no reason), the encoder is copied here with a compile-time
// size assertion tying the layout to the same 24-byte v0.1 shape both
// siblings lock. A future WIT evolution that grows the header sizing
// changes the const in ALL THREE places (and the const_assert catches
// a one-sided change).

/// Magic four bytes at header offset 0. Must equal
/// `wasi-nn-executorch-component::tiered_load::TIERED_MAGIC` and
/// `inference-provider-executorch-tiered::TIER_HEADER_MAGIC`.
const TIER_HEADER_MAGIC: [u8; 4] = *b"TIER";

/// Fixed prefix bytes — magic + handle_count. Must equal the sibling
/// crates' `TIERED_HEADER_PREFIX_LEN` / `TIER_HEADER_PREFIX_LEN`.
const TIER_HEADER_PREFIX_LEN: usize = 8;

/// Bytes-per-region entry on the wire — handle (8) + len (8). Must
/// equal the sibling crates' `TIERED_REGION_ENTRY_LEN` /
/// `TIER_REGION_ENTRY_LEN`.
const TIER_REGION_ENTRY_LEN: usize = 16;

/// Total v0.1 (N == 1) header size — preserved as a compile-time
/// visible constant so the const_assert below catches drift.
const TIER_HEADER_V1_LEN: usize = TIER_HEADER_PREFIX_LEN + TIER_REGION_ENTRY_LEN;

/// Compute the header size for a given handle count.
#[inline]
const fn tier_header_len_for(handle_count: u32) -> usize {
    TIER_HEADER_PREFIX_LEN + (handle_count as usize) * TIER_REGION_ENTRY_LEN
}

/// Build the TIER v2 header for a slice of `(packed_handle, len)`
/// pairs — one entry per Tiered VM region the caller staged. Same
/// shape as `inference-provider-executorch-tiered::build_tier_header`
/// (deliberate copy — see the module docstring for the "no cross-crate
/// dep" rationale).
///
/// Refuses `regions.is_empty()` — the satisfier's decoder rejects
/// `handle_count == 0` outright.
#[allow(dead_code)] // Consumed only by the wasm-gated `mod component`
                    // + the `#[cfg(test)]` module; other build modes
                    // leave it orphaned.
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
// the satisfier's expectations. Any one-sided drift on the encoder
// side breaks the tiered wire silently — this const_assert is the
// tripwire.
const _: () = {
    assert!(
        TIER_HEADER_V1_LEN == 24,
        "TIER_HEADER_V1_LEN drift — the satisfier's TIERED_HEADER_V1_LEN \
         is 24; any change here MUST be mirrored in \
         wasi-nn-executorch-component/src/lib.rs::tiered_load AND \
         inference-provider-executorch-tiered/src/lib.rs"
    );
    assert!(
        tier_header_len_for(1) == 24,
        "N==1 header must be 24 bytes (byte-identical to v0.1)"
    );
};

// Wasm-target guest impl. Gated so `cargo build` on a native host
// (which doesn't run cargo-component and therefore has no generated
// `src/bindings.rs`) compiles the crate as an empty rlib. Same shape
// as sibling `wasi-nn-executorch-mobilenet-smoke`.
#[cfg(target_family = "wasm")]
mod component {
    #[allow(warnings)]
    mod bindings {
        wit_bindgen::generate!({
            world: "wasi-nn-executorch-tiered-mobilenet-smoke",
            path: "wit",
            generate_all,
        });
    }

    use bindings::wasi::nn::errors::Error as WasiError;
    use bindings::wasi::nn::graph::{self as graph, ExecutionTarget, GraphEncoding};
    use bindings::wasi::nn::tensor::{Tensor, TensorType};

    use bindings::host::graph_loader::loader as graph_loader;

    use bindings::exports::tegmentum::wasi_nn_executorch_tiered_mobilenet_smoke::tester::{
        Guest as TesterGuest, SmokeResult as WitSmokeResult,
    };

    use super::build_tier_header;

    struct Component;

    /// ExecuTorch's synthesized input name (same as the non-tiered
    /// sibling — the satisfier maps it via
    /// `executorch-runtime-native::synth_input_names`).
    const INPUT_NAME: &str = "input_0";

    /// MobileNetV2 input shape 1x3x224x224 fp32.
    const MOBILENET_INPUT_LEN: usize = 1 * 3 * 224 * 224 * 4;
    const MOBILENET_OUTPUT_LEN: usize = 1000;

    fn bytes_to_f32s(v: &[u8]) -> Vec<f32> {
        let mut out = Vec::with_capacity(v.len() / 4);
        for chunk in v.chunks_exact(4) {
            let mut buf = [0u8; 4];
            buf.copy_from_slice(chunk);
            out.push(f32::from_le_bytes(buf));
        }
        out
    }

    fn wasi_err_string(e: &WasiError) -> String {
        format!("wasi:nn error {:?}: {}", e.code(), e.data())
    }

    fn graph_loader_err_string(e: &graph_loader::LoadError) -> String {
        match e {
            graph_loader::LoadError::FileNotFound(m) => format!("file-not-found: {m}"),
            graph_loader::LoadError::FileTooLarge(n) => format!("file-too-large: {n} bytes"),
            graph_loader::LoadError::RegionAlloc(m) => format!("region-alloc: {m}"),
            graph_loader::LoadError::RegionWrite(m) => format!("region-write: {m}"),
            graph_loader::LoadError::Internal(m) => format!("internal: {m}"),
        }
    }

    struct SmokeResult {
        sample_count: u32,
        argmax_index: u32,
        argmax_value: f32,
        note: String,
    }

    // Cached graph + execution context, keyed on (model_path, target).
    // Sibling to wasi-nn-{litert,executorch}-mobilenet-smoke's caches
    // (see the LiteRT one at commit 13a3384 for the root-cause
    // discussion). Preemptive: no current bench loops tester#run
    // through this crate — landing the cache now so a future
    // adopt-mode tiered bench slots in for free.
    //
    // Field-order note: `graph` MUST be declared BEFORE `ctx`. Rust
    // drops fields in declaration order (ctx first, then graph),
    // preserving the wasi:nn requirement that the execution context
    // outlive its parent graph. The Tiered variant also owns the host
    // staging via graph-loader — the staged regions live for the
    // lifetime of `graph` on the host side; dropping graph releases
    // them.
    struct MobilenetGraphCache {
        model_path: String,
        target: ExecutionTarget,
        #[allow(dead_code)]
        graph: graph::Graph,
        ctx: graph::GraphExecutionContext,
    }

    thread_local! {
        static MOBILENET_GRAPH_CACHE: std::cell::RefCell<Option<MobilenetGraphCache>>
            = const { std::cell::RefCell::new(None) };
    }

    /// Cached-graph tiered path. Skips the graph-loader host-staging
    /// + TIER header build + graph::load + init_execution_context
    /// on warm iterations. Note: the .pte staged on the host lives
    /// for the graph's lifetime; the cache holds the graph, so
    /// subsequent runs against the same path never re-stage.
    fn compute_tiered_cached(
        model_path: &str,
        target: ExecutionTarget,
        input_bytes: &[u8],
    ) -> Result<SmokeResult, String> {
        if input_bytes.len() != MOBILENET_INPUT_LEN {
            return Err(format!(
                "unsupported input length {}: tiered smoke requires \
                 MobileNetV2 1x3x224x224 fp32 ({} bytes)",
                input_bytes.len(),
                MOBILENET_INPUT_LEN
            ));
        }
        let input_dims: &[u32] = &[1u32, 3, 224, 224];

        MOBILENET_GRAPH_CACHE.with_borrow_mut(|cache| {
            let need_reload = match cache.as_ref() {
                Some(entry) => entry.model_path != model_path || entry.target != target,
                None => true,
            };
            if need_reload {
                // Stage + build header + graph::load + init_ctx.
                let regions = graph_loader::load_into_tvm_composed(model_path, None)
                    .map_err(|e| format!(
                        "graph-loader.load-into-tvm-composed({model_path}): {}",
                        graph_loader_err_string(&e)
                    ))?;
                if regions.is_empty() {
                    return Err(format!(
                        "graph-loader.load-into-tvm-composed({model_path}) returned \
                         zero regions — host binding is broken"
                    ));
                }
                let region_pairs: Vec<(u64, u64)> =
                    regions.iter().map(|r| (r.handle, r.len)).collect();
                let header = build_tier_header(&region_pairs);
                let graph = graph::load(&[header], GraphEncoding::Pytorch, target)
                    .map_err(|e| format!(
                        "graph::load(tiered TIER header): {}", wasi_err_string(&e)
                    ))?;
                let ctx = graph
                    .init_execution_context()
                    .map_err(|e| format!("init-execution-context failed: {}", wasi_err_string(&e)))?;
                *cache = Some(MobilenetGraphCache {
                    model_path: model_path.to_string(),
                    target,
                    graph,
                    ctx,
                });
            }

            let entry = cache.as_ref().expect("cache populated above");
            let input_tensor = Tensor::new(input_dims, TensorType::Fp32, input_bytes);
            let outputs = entry
                .ctx
                .compute(vec![(INPUT_NAME.to_string(), input_tensor)])
                .map_err(|e| format!("compute failed: {}", wasi_err_string(&e)))?;
            extract_argmax(outputs)
        })
    }

    /// One-shot tiered path — kept for the wasi:cli/run backward-compat
    /// entry point. Same as the cached path minus the cache; discards
    /// the graph after a single inference.
    fn tiered_smoke_impl(
        model_path: &str,
        input_bytes: Vec<u8>,
        target: ExecutionTarget,
    ) -> Result<SmokeResult, String> {
        if input_bytes.len() != MOBILENET_INPUT_LEN {
            return Err(format!(
                "unsupported input length {}: tiered smoke requires \
                 MobileNetV2 1x3x224x224 fp32 ({} bytes)",
                input_bytes.len(),
                MOBILENET_INPUT_LEN
            ));
        }
        let input_dims: &[u32] = &[1u32, 3, 224, 224];

        let regions = graph_loader::load_into_tvm_composed(model_path, None)
            .map_err(|e| format!(
                "graph-loader.load-into-tvm-composed({model_path}): {}",
                graph_loader_err_string(&e)
            ))?;
        if regions.is_empty() {
            return Err(format!(
                "graph-loader.load-into-tvm-composed({model_path}) returned \
                 zero regions — host binding is broken"
            ));
        }
        let region_pairs: Vec<(u64, u64)> =
            regions.iter().map(|r| (r.handle, r.len)).collect();
        let header = build_tier_header(&region_pairs);
        let g = graph::load(&[header], GraphEncoding::Pytorch, target)
            .map_err(|e| format!(
                "graph::load(tiered TIER header): {}", wasi_err_string(&e)
            ))?;
        let ctx = g
            .init_execution_context()
            .map_err(|e| format!("init-execution-context failed: {}", wasi_err_string(&e)))?;
        let input_tensor = Tensor::new(input_dims, TensorType::Fp32, &input_bytes);
        let outputs = ctx
            .compute(vec![(INPUT_NAME.to_string(), input_tensor)])
            .map_err(|e| format!("compute failed: {}", wasi_err_string(&e)))?;
        extract_argmax(outputs)
    }

    /// Shared argmax extraction — output length is fixed at
    /// MOBILENET_OUTPUT_LEN because the tiered smoke is
    /// MobileNetV2-specific.
    fn extract_argmax(
        outputs: Vec<(String, Tensor)>,
    ) -> Result<SmokeResult, String> {
        let output_summary: Vec<String> = outputs
            .iter()
            .map(|(n, t)| format!("{n}:dims={:?}:ty={:?}", t.dimensions(), t.ty()))
            .collect();
        let output_note = format!("outputs=[{}]", output_summary.join(","));

        let (name, logits_tensor) = outputs
            .into_iter()
            .next()
            .ok_or_else(|| format!("compute returned zero outputs; {output_note}"))?;
        let _ = name;

        let logits_bytes = logits_tensor.data();
        let sample_count = (logits_bytes.len() / 4) as u32;

        if sample_count as usize != MOBILENET_OUTPUT_LEN {
            return Ok(SmokeResult {
                sample_count,
                argmax_index: u32::MAX,
                argmax_value: f32::NAN,
                note: format!(
                    "unexpected output length: got {} logits, expected {}; {output_note}",
                    sample_count, MOBILENET_OUTPUT_LEN
                ),
            });
        }

        let logits = bytes_to_f32s(&logits_bytes);
        let (idx, val) = logits.iter().enumerate().fold(
            (0usize, f32::NEG_INFINITY),
            |(bi, bv), (i, v)| if *v > bv { (i, *v) } else { (bi, bv) },
        );

        Ok(SmokeResult {
            sample_count,
            argmax_index: idx as u32,
            argmax_value: val,
            note: output_note,
        })
    }

    /// Parse the delegate hint. Same accepted set as the non-tiered
    /// sibling. Anything else falls to Tpu which the satisfier
    /// rejects with Unsupported.
    fn parse_target(hint: &str) -> ExecutionTarget {
        match hint.to_lowercase().as_str() {
            "" | "cpu" | "xnnpack" => ExecutionTarget::Cpu,
            "gpu" | "coreml" | "metal" | "mps" | "vulkan" | "gpu-auto" => ExecutionTarget::Gpu,
            _ => ExecutionTarget::Tpu,
        }
    }

    impl TesterGuest for Component {
        fn run(model_path: String, input_path: String) -> Result<WitSmokeResult, String> {
            let (model_path_clean, target) = match model_path.split_once("?delegate=") {
                Some((p, hint)) => (p.to_string(), parse_target(hint)),
                None => (model_path, ExecutionTarget::Cpu),
            };
            let input_bytes = std::fs::read(&input_path)
                .map_err(|e| format!("read input {input_path}: {e}"))?;
            // Route through the cached-graph path so future adopt-mode
            // benches skip the host re-staging + graph::load on warm
            // iterations. Same discipline as the LiteRT sibling.
            let res = compute_tiered_cached(&model_path_clean, target, &input_bytes)?;
            Ok(WitSmokeResult {
                sample_count: res.sample_count,
                argmax: res.argmax_index,
                argmax_value: res.argmax_value,
                note: res.note,
            })
        }
    }

    impl bindings::exports::wasi::cli::run::Guest for Component {
        fn run() -> Result<(), ()> {
            let args: Vec<String> = std::env::args().collect();
            let looks_like_path = |s: &str| s.contains('/') || s.contains('\\');
            let (arg_model, arg_input) = match (args.get(0), args.get(1), args.get(2)) {
                (Some(a0), Some(a1), _) if looks_like_path(a0) && looks_like_path(a1) => {
                    (Some(a0.clone()), Some(a1.clone()))
                }
                (_, Some(a1), Some(a2)) if looks_like_path(a1) && looks_like_path(a2) => {
                    (Some(a1.clone()), Some(a2.clone()))
                }
                _ => (args.get(1).cloned(), args.get(2).cloned()),
            };

            let env_model = std::env::var("WASI_NN_EXECUTORCH_SMOKE_MODEL_PATH").ok();
            let env_input = std::env::var("WASI_NN_EXECUTORCH_SMOKE_INPUT_PATH").ok();
            let env_target = std::env::var("WASI_NN_EXECUTORCH_SMOKE_TARGET").ok();

            let model_path = arg_model
                .or(env_model)
                .unwrap_or_else(|| "/models/mobilenet_v2.pte".to_string());
            let input_path = arg_input
                .or(env_input)
                .unwrap_or_else(|| "/models/mobilenet_v2_sample.bin".to_string());
            let target_hint = args.get(3).cloned().or(env_target).unwrap_or_default();
            let target = parse_target(&target_hint);

            eprintln!("wasi-nn-executorch-tiered-mobilenet-smoke: model={model_path}");
            eprintln!("wasi-nn-executorch-tiered-mobilenet-smoke: input={input_path}");

            let input_bytes = match std::fs::read(&input_path) {
                Ok(b) => b,
                Err(e) => {
                    eprintln!(
                        "wasi-nn-executorch-tiered-mobilenet-smoke: FAILED to read input \
                         {input_path}: {e}"
                    );
                    return Err(());
                }
            };

            eprintln!(
                "wasi-nn-executorch-tiered-mobilenet-smoke: input bytes={}",
                input_bytes.len()
            );

            eprintln!(
                "wasi-nn-executorch-tiered-mobilenet-smoke: target={target:?} (hint={target_hint:?})"
            );

            let t0 = std::time::Instant::now();
            let result = tiered_smoke_impl(&model_path, input_bytes, target);
            let inference_ms = t0.elapsed().as_secs_f64() * 1000.0;
            match result {
                Ok(res) => {
                    println!("INFERENCE_MS={:.1}", inference_ms);
                    println!("SAMPLES={}", res.sample_count);
                    println!("ARGMAX={}", res.argmax_index);
                    println!("ARGMAX_VALUE={}", res.argmax_value);
                    if !res.note.is_empty() {
                        println!("NOTE={}", res.note);
                    }
                    Ok(())
                }
                Err(msg) => {
                    eprintln!("wasi-nn-executorch-tiered-mobilenet-smoke: FAILED: {msg}");
                    Err(())
                }
            }
        }
    }

    #[cfg(target_family = "wasm")]
    bindings::export!(Component with_types_in bindings);
}

#[cfg(test)]
mod tests {
    use super::{
        build_tier_header, tier_header_len_for, TIER_HEADER_MAGIC, TIER_HEADER_PREFIX_LEN,
        TIER_HEADER_V1_LEN, TIER_REGION_ENTRY_LEN,
    };

    /// v0.1 layout regression — the 24 bytes we hand to
    /// `wasi:nn/graph::load` MUST match the satisfier's decode path.
    /// A drift here silently falls back to the concat path in the
    /// satisfier = >4 GiB OOM regression. This test locks the exact
    /// byte layout at every offset — sibling of the same test in
    /// `inference-provider-executorch-tiered/src/lib.rs::tests`.
    #[test]
    fn tier_header_v1_layout_matches_satisfier() {
        let packed_handle = 0xABCD_1234_5678_9ABCu64;
        let len = 1_073_741_824u64; // 1 GiB
        let h = build_tier_header(&[(packed_handle, len)]);

        assert_eq!(h.len(), TIER_HEADER_V1_LEN);
        assert_eq!(h.len(), 24, "satisfier's TIERED_HEADER_V1_LEN is 24");
        assert_eq!(&h[0..4], b"TIER", "magic must be `TIER`");
        assert_eq!(TIER_HEADER_MAGIC, *b"TIER");
        assert_eq!(u32::from_le_bytes(h[4..8].try_into().unwrap()), 1);
        assert_eq!(
            u64::from_le_bytes(h[8..16].try_into().unwrap()),
            packed_handle
        );
        assert_eq!(u64::from_le_bytes(h[16..24].try_into().unwrap()), len);
    }

    #[test]
    fn tier_header_len_for_matches_v1() {
        assert_eq!(tier_header_len_for(1), TIER_HEADER_V1_LEN);
        assert_eq!(tier_header_len_for(1), 24);
        assert_eq!(TIER_HEADER_PREFIX_LEN + TIER_REGION_ENTRY_LEN, 24);
    }

    #[test]
    #[should_panic(expected = "regions must be non-empty")]
    fn tier_header_empty_regions_panics() {
        let _ = build_tier_header(&[]);
    }
}
