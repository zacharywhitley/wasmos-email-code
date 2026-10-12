//! `wasi-nn-executorch-mobilenet-smoke` — minimal wasi:nn consumer
//! for the ExecuTorch (CPU / xnnpack) lane. Sibling of
//! `wasi-nn-ort-mobilenet-smoke`.
//!
//! # Deviations from the ORT sibling (marked with `// [EXEC]` inline)
//!
//! - Encoding: `Pytorch` (was `Onnx`).
//! - Input tensor name: `"input_0"` — ExecuTorch's synthesized
//!   convention (see `host-executorch-runtime-plan.md` §6 and
//!   `crates/executorch-runtime-native/src/lib.rs::input_names`);
//!   ORT uses the ONNX-declared `"data"` name.
//! - `ExecutionTarget::Cpu` for v0.2 xnnpack path. The satisfier maps
//!   this to `delegate::cpu` (portable-kernels only) or picks the
//!   xnnpack backend when the .pte was partitioned with
//!   `XnnpackPartitioner`.
//! - Fixture picker: `mobilenet_v2.pte` wins when both `identity.pte`
//!   and `mobilenet_v2.pte` are visible under the preopen (harness
//!   drives filenames explicitly, but the argmax gate handles both).
//!
//! # Contract (`wasi:cli/run` path)
//!
//! For `wasi:cli/run`:
//!   * `argv[1]` — model file path (WASI preopen-relative). Falls back
//!     to `WASI_NN_EXECUTORCH_SMOKE_MODEL_PATH` then to a hard-coded
//!     `/models/mobilenet_v2.pte`.
//!   * `argv[2]` — input file path. Falls back to
//!     `WASI_NN_EXECUTORCH_SMOKE_INPUT_PATH` then to
//!     `/models/mobilenet_v2_sample.bin`.
//!
//! For `tester.run(model-path, input-path)`:
//!   * Both paths are consumed verbatim as `std::fs::read` inputs.

// Wasm-target guest impl. Gated so `cargo build` on a native host
// (which doesn't run cargo-component and therefore has no generated
// `src/bindings.rs`) compiles the crate as an empty rlib. Same shape
// as sibling `wasi-nn-ort-mobilenet-smoke`.
#[cfg(target_family = "wasm")]
mod component {
    #[allow(warnings)]
    mod bindings {
        wit_bindgen::generate!({
            world: "wasi-nn-executorch-mobilenet-smoke",
            path: "wit",
            generate_all,
        });
    }

    use bindings::wasi::nn::errors::Error as WasiError;
    use bindings::wasi::nn::graph::{self as graph, ExecutionTarget, GraphEncoding};
    use bindings::wasi::nn::tensor::{Tensor, TensorType};

    use bindings::exports::tegmentum::wasi_nn_executorch_mobilenet_smoke::tester::{
        Guest as TesterGuest, SmokeResult as WitSmokeResult,
    };

    struct Component;

    // [EXEC] ExecuTorch's synthesized input name (see plan §6).
    const INPUT_NAME: &str = "input_0";

    /// MobileNetV2 input shape 1x3x224x224 fp32.
    const MOBILENET_INPUT_LEN: usize = 1 * 3 * 224 * 224 * 4;
    const MOBILENET_OUTPUT_LEN: usize = 1000;

    /// Identity-fixture 1x4 fp32 input.
    const IDENTITY_INPUT_LEN: usize = 4 * 4;
    const IDENTITY_OUTPUT_LEN: usize = 4;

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

    /// Load bytes for `path`. See wasi-nn-litert-mobilenet-smoke::
    /// load_bytes for the full rationale — same shape here, same
    /// feature-gate discipline. Default (feature off): `std::fs::read`.
    /// Feature on: `host:artifact-service.lookup(path.file_name()).read()`.
    fn load_bytes(path: &str) -> Result<Vec<u8>, String> {
        #[cfg(feature = "wasmos-artifact-service")]
        {
            use bindings::host::artifact_service::service as art;
            let name = std::path::Path::new(path)
                .file_name()
                .and_then(|f| f.to_str())
                .unwrap_or(path);
            let handle = art::lookup(name, "")
                .map_err(|e| format!("artifact-service lookup {name}: {e:?}"))?;
            let bytes = handle
                .read()
                .map_err(|e| format!("artifact-service read {name}: {e:?}"))?;
            Ok(bytes)
        }
        #[cfg(not(feature = "wasmos-artifact-service"))]
        {
            std::fs::read(path).map_err(|e| format!("read {path}: {e}"))
        }
    }

    struct SmokeResult {
        sample_count: u32,
        argmax_index: u32,
        argmax_value: f32,
        note: String,
    }

    // Cached graph + execution context, keyed on (model_path, target).
    // Mirrors the pattern in wasi-nn-litert-mobilenet-smoke (see the
    // MobilenetGraphCache header there for the root-cause of the
    // per-run reload overhead the cache eliminates).
    //
    // Preemptive: no current bench loops `tester#run` through this
    // crate (bench-adopt-wasi-nn-executorch-webgpu.mjs is DORMANT
    // pending peer's executorch-runtime-component), so this yields
    // zero measurable improvement TODAY — but the moment that bench
    // unblocks or a new bench spawns, the win is instant + free.
    //
    // Field-order note: `graph` MUST be declared BEFORE `ctx`. Rust
    // drops fields in declaration order (ctx first, then graph),
    // preserving the wasi:nn requirement that the execution context
    // outlive its parent graph.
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

    /// Cached-graph path for tester#run. Skips model re-read +
    /// graph::load + init_execution_context on warm iterations.
    fn compute_mobilenet_cached(
        model_path: &str,
        target: ExecutionTarget,
        load_model_bytes: impl FnOnce() -> Result<Vec<u8>, String>,
        input_bytes: &[u8],
    ) -> Result<SmokeResult, String> {
        let (input_dims, expected_output_len): (&[u32], usize) = match input_bytes.len() {
            MOBILENET_INPUT_LEN => (&[1u32, 3, 224, 224], MOBILENET_OUTPUT_LEN),
            IDENTITY_INPUT_LEN => (&[1u32, 4], IDENTITY_OUTPUT_LEN),
            other => {
                return Err(format!(
                    "unsupported input length {other}: expected {MOBILENET_INPUT_LEN} \
                     (mobilenet 1x3x224x224 fp32) or {IDENTITY_INPUT_LEN} \
                     (identity 1x4 fp32)"
                ));
            }
        };

        MOBILENET_GRAPH_CACHE.with_borrow_mut(|cache| {
            let need_reload = match cache.as_ref() {
                Some(entry) => entry.model_path != model_path || entry.target != target,
                None => true,
            };
            if need_reload {
                let model_bytes = load_model_bytes()?;
                let graph = graph::load(&[model_bytes], GraphEncoding::Pytorch, target)
                    .map_err(|e| format!("graph::load(executorch) failed: {}", wasi_err_string(&e)))?;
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
            extract_argmax(outputs, expected_output_len)
        })
    }

    /// One-shot path (wasi:cli/run + backward-compat). Discards the
    /// graph after a single inference — appropriate for the CLI-shape
    /// binary invocation.
    ///
    /// `target` = `ExecutionTarget::Cpu` for the xnnpack path (v0.2
    /// scope: the mobilenet_v2.pte fixture); `ExecutionTarget::Gpu`
    /// for the CoreML/Metal/MPS path (mobilenet_v2_coreml.pte on
    /// macOS Apple Silicon).
    fn smoke_impl(
        model_bytes: Vec<u8>,
        input_bytes: Vec<u8>,
        target: ExecutionTarget,
    ) -> Result<SmokeResult, String> {
        let (input_dims, expected_output_len): (&[u32], usize) = match input_bytes.len() {
            MOBILENET_INPUT_LEN => (&[1u32, 3, 224, 224], MOBILENET_OUTPUT_LEN),
            IDENTITY_INPUT_LEN => (&[1u32, 4], IDENTITY_OUTPUT_LEN),
            other => {
                return Err(format!(
                    "unsupported input length {other}: expected {MOBILENET_INPUT_LEN} \
                     (mobilenet 1x3x224x224 fp32) or {IDENTITY_INPUT_LEN} \
                     (identity 1x4 fp32)"
                ));
            }
        };

        let g = graph::load(&[model_bytes], GraphEncoding::Pytorch, target)
            .map_err(|e| format!("graph::load(executorch) failed: {}", wasi_err_string(&e)))?;
        let ctx = g
            .init_execution_context()
            .map_err(|e| format!("init-execution-context failed: {}", wasi_err_string(&e)))?;
        let input_tensor = Tensor::new(input_dims, TensorType::Fp32, &input_bytes);
        let outputs = ctx
            .compute(vec![(INPUT_NAME.to_string(), input_tensor)])
            .map_err(|e| format!("compute failed: {}", wasi_err_string(&e)))?;
        extract_argmax(outputs, expected_output_len)
    }

    /// Shared argmax extraction — both paths need identical output
    /// handling. Takes the expected_output_len so identity vs
    /// mobilenet fixture dispatches produce the correct check.
    fn extract_argmax(
        outputs: Vec<(String, Tensor)>,
        expected_output_len: usize,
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

        if sample_count as usize != expected_output_len {
            return Ok(SmokeResult {
                sample_count,
                argmax_index: u32::MAX,
                argmax_value: f32::NAN,
                note: format!(
                    "unexpected output length: got {} logits, expected {}; {output_note}",
                    sample_count, expected_output_len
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

    /// Parse the delegate hint. Accepts:
    ///
    ///   * `""` / `"cpu"` / `"xnnpack"` — `ExecutionTarget::Cpu`
    ///     (satisfier maps to `delegate::cpu`; the .pte's own
    ///     xnnpack partitioning decides subgraph assignment).
    ///   * `"gpu"` / `"coreml"` / `"metal"` / `"mps"` /
    ///     `"vulkan"` — `ExecutionTarget::Gpu` (satisfier maps to
    ///     `delegate::gpu-auto`; native embedder picks the specific
    ///     GPU backend based on what's linked + the .pte's own
    ///     partitioning).
    ///
    /// Anything else — `ExecutionTarget::Tpu`, which the satisfier
    /// rejects with `Unsupported` (ExecuTorch has no TPU delegate
    /// today). Deliberately explicit — surfaces caller typos as a
    /// clean error instead of silently defaulting to Cpu.
    fn parse_target(hint: &str) -> ExecutionTarget {
        match hint.to_lowercase().as_str() {
            "" | "cpu" | "xnnpack" => ExecutionTarget::Cpu,
            "gpu" | "coreml" | "metal" | "mps" | "vulkan" | "gpu-auto" => ExecutionTarget::Gpu,
            _ => ExecutionTarget::Tpu, // sentinel — surfaces as `Unsupported` at load time
        }
    }

    impl TesterGuest for Component {
        fn run(model_path: String, input_path: String) -> Result<WitSmokeResult, String> {
            // Tester interface signature keeps two args for byte-parity
            // with the ORT sibling. If the caller wants to select a
            // non-Cpu delegate they append `?delegate=gpu` to the
            // model-path — cheap way to plumb the extra selector
            // through a fixed 2-arg ABI without a WIT breaking change.
            let (model_path_clean, target) = match model_path.split_once("?delegate=") {
                Some((p, hint)) => (p.to_string(), parse_target(hint)),
                None => (model_path, ExecutionTarget::Cpu),
            };
            let input_bytes = load_bytes(&input_path)?;
            // Route through the cached-graph path so future
            // adopt-mode benches (once bench-adopt-wasi-nn-executorch
            // -webgpu.mjs unblocks) skip the .pte re-read + graph
            // reload on warm iterations. Same discipline as the
            // LiteRT sibling (commit 13a3384).
            let res = compute_mobilenet_cached(
                &model_path_clean,
                target,
                || load_bytes(&model_path_clean),
                &input_bytes,
            )?;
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
            // argv[3] optional — the delegate hint. Same parse table
            // as `tester::run`'s `?delegate=` suffix.
            let target_hint = args.get(3).cloned().or(env_target).unwrap_or_default();
            let target = parse_target(&target_hint);

            eprintln!("wasi-nn-executorch-mobilenet-smoke: model={model_path}");
            eprintln!("wasi-nn-executorch-mobilenet-smoke: input={input_path}");

            let model_bytes = match load_bytes(&model_path) {
                Ok(b) => b,
                Err(e) => {
                    eprintln!(
                        "wasi-nn-executorch-mobilenet-smoke: FAILED to load model {model_path}: {e}"
                    );
                    return Err(());
                }
            };
            let input_bytes = match load_bytes(&input_path) {
                Ok(b) => b,
                Err(e) => {
                    eprintln!(
                        "wasi-nn-executorch-mobilenet-smoke: FAILED to load input {input_path}: {e}"
                    );
                    return Err(());
                }
            };

            eprintln!(
                "wasi-nn-executorch-mobilenet-smoke: model bytes={}, input bytes={}",
                model_bytes.len(),
                input_bytes.len()
            );

            eprintln!(
                "wasi-nn-executorch-mobilenet-smoke: target={target:?} (hint={target_hint:?})"
            );

            let t0 = std::time::Instant::now();
            let result = smoke_impl(model_bytes, input_bytes, target);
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
                    eprintln!("wasi-nn-executorch-mobilenet-smoke: FAILED: {msg}");
                    Err(())
                }
            }
        }
    }

    #[cfg(target_family = "wasm")]
    bindings::export!(Component with_types_in bindings);
}
