//! `wasi-nn-litert-mobilenet-smoke` — minimal wasi:nn consumer for
//! the LiteRT lane. Sibling of `wasi-nn-executorch-mobilenet-smoke`
//! and `wasi-nn-ort-mobilenet-smoke`.
//!
//! # Deviations from the ExecuTorch sibling (marked with `// [LRT]`
//! inline)
//!
//! - Encoding: `Tensorflowlite` (was `Pytorch`).
//! - Input tensor name: `"input"` — the standard MobileNetV2 TFLite
//!   input tensor name; ExecuTorch uses ExecuTorch's synthesized
//!   `"input_0"`. LiteRT `.tflite` programs carry the exporter's
//!   tensor name inside the SignatureDef; MobileNetV2 1.0/224 float
//!   uses `"input"`. If the fixture disagrees, the satisfier's
//!   invalid-input arm surfaces the actual name.
//! - `ExecutionTarget::Cpu` for the reference-kernels lane; the
//!   satisfier maps this to `delegate::cpu`. The XNNPACK lane
//!   selects `ExecutionTarget::Gpu` at parse time and maps to
//!   `delegate::gpu-auto`, which the native embedder specializes
//!   to XNNPACK when the LiteRT build ships it (Phase 3b onward).
//! - Fixture: MobileNetV2 1.0 224 float, 1×3×224×224 fp32 input,
//!   1×1001 fp32 output.
//!
//! # Contract (`wasi:cli/run` path)
//!
//! For `wasi:cli/run`:
//!   * `argv[1]` — model file path (WASI preopen-relative). Falls
//!     back to `WASI_NN_LITERT_SMOKE_MODEL_PATH` then to a
//!     hard-coded `/models/mobilenet_v2_1.0_224.tflite`.
//!   * `argv[2]` — input file path. Falls back to
//!     `WASI_NN_LITERT_SMOKE_INPUT_PATH` then to
//!     `/models/mobilenet_v2_1.0_224_sample.bin`.
//!   * `argv[3]` optional — delegate hint (`cpu` / `xnnpack` /
//!     `gpu` / `gpu-auto`).
//!
//! For `tester.run(model-path, input-path)`:
//!   * Both paths are consumed verbatim as `std::fs::read` inputs.
//!     Append `?delegate=<hint>` to the model-path to select the
//!     delegate.

#[cfg(target_family = "wasm")]
mod component {
    #[allow(warnings)]
    mod bindings {
        wit_bindgen::generate!({
            world: "wasi-nn-litert-mobilenet-smoke",
            path: "wit",
            generate_all,
        });
    }

    use bindings::wasi::nn::errors::Error as WasiError;
    use bindings::wasi::nn::graph::{self as graph, ExecutionTarget, GraphEncoding};
    use bindings::wasi::nn::tensor::{Tensor, TensorType};

    use bindings::exports::tegmentum::wasi_nn_litert_mobilenet_smoke::tester::{
        Guest as TesterGuest, SmokeResult as WitSmokeResult,
    };

    struct Component;

    // [LRT] Standard MobileNetV2 TFLite input tensor name (matches
    // `mobilenet_v2_1.0_224.tflite`'s SignatureDef).
    const INPUT_NAME: &str = "input";

    /// MobileNetV2 input shape 1x3x224x224 fp32.
    const MOBILENET_INPUT_LEN: usize = 1 * 3 * 224 * 224 * 4;
    /// LiteRT MobileNetV2 output = 1001 classes (1000 ImageNet + 1
    /// background). Confirmed in litert-wasm PHASE_2_5B_FINDINGS.md.
    const MOBILENET_OUTPUT_LEN: usize = 1001;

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

    /// Load bytes for `path`. The default path (v0.1 behavior) reads
    /// the file via `std::fs::read` off whatever the guest's WASI view
    /// preopens. When the `wasmos-artifact-service` cargo feature is
    /// on, load through `host:artifact-service.lookup(name).read()`
    /// instead — `name` is `path.file_name()` (basename), the
    /// resolution rule the FsRoot backend expects. The native lane
    /// satisfier is the `wasmos_artifact_service_host` registration on
    /// `litert-native-host` (m5.6 Step 7); the adopt lane is the
    /// browser-side impl at `web/src/adopt/artifact-service-impl.js`.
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
    // Once loaded, subsequent `tester#run` calls with the same key skip
    // load_bytes(model_path) + graph::load + init_execution_context
    // entirely — the biggest per-warm-inference cost surfaced by the
    // bench-adopt-wasi-nn-litert-cpu.sh root-cause finding (2026-08-23).
    //
    // Root-cause reference: without this cache the per-warm inference
    // measured ~500ms, dominated by re-reading the 13.9 MB .tflite from
    // wasi:filesystem preopen and rebuilding the TFLite interpreter on
    // every tester#run invocation.
    //
    // # Concurrency
    //
    // wasm32-wasip1 is single-threaded per component instance; a
    // `thread_local!` RefCell suffices. Cross-instance sharing is NOT
    // provided — each new component instance re-loads once.
    //
    // # Cache invalidation
    //
    // Keyed on (model_path, target). Different paths OR different
    // execution targets trigger a full re-load (which also drops the
    // previous Graph + GraphExecutionContext via their Drop impls,
    // releasing the underlying TFLite interpreter on the host side).
    //
    // The cache does NOT compare model BYTES — same path is trusted to
    // resolve to the same bytes. That trust is fine for the bench
    // (fixture is stable per run) and for production adopt-mode
    // callers (composed .wasm has one canonical model path).
    struct MobilenetGraphCache {
        model_path: String,
        target: ExecutionTarget,
        // Held so its Drop stays deferred until AFTER `ctx` drops
        // (Rust drops fields in declaration order — ctx first, then
        // graph). The wasi:nn contract implies the execution context
        // outlives its parent graph only if the graph is alive; we
        // enforce that here even though we never read `graph`
        // ourselves after storing it.
        #[allow(dead_code)]
        graph: graph::Graph,
        ctx: graph::GraphExecutionContext,
    }

    thread_local! {
        static MOBILENET_GRAPH_CACHE: std::cell::RefCell<Option<MobilenetGraphCache>>
            = const { std::cell::RefCell::new(None) };
    }

    // Cached input bytes, keyed on the input file path. Same discipline
    // as `MobilenetGraphCache` — first call reads the file, subsequent
    // calls with the same path skip the wasi:filesystem read entirely.
    //
    // # Why this matters for benchmarks
    //
    // Without this cache, `tester#run` re-reads the ~600 KB
    // `mobilenet_v2_1.0_224_sample.bin` from `/models` on every
    // invocation. That read fires a JSPI hop into the Node fs
    // provider (adopt lane) or a wasi:filesystem syscall (native
    // lane) whose cost is on the order of milliseconds and gets
    // charged to `inference_ms` in the warm-median bench span. The
    // sibling `@litertjs/core` bench (`web/test/bench-litert-js.mjs`)
    // pre-loads its sample once and re-uses the same in-memory
    // Float32Array across every `model.run()` call, so its
    // `inference_ms` reflects inference alone. Caching the input
    // here brings the two benches into an apples-to-apples posture.
    //
    // # Semantics vs graph cache
    //
    // Same path is trusted to resolve to the same bytes (fixture is
    // stable per run). Different path → full re-read. No content
    // hash comparison — matches the graph-cache discipline.
    struct InputBytesCache {
        input_path: String,
        bytes: Vec<u8>,
    }

    thread_local! {
        static MOBILENET_INPUT_CACHE: std::cell::RefCell<Option<InputBytesCache>>
            = const { std::cell::RefCell::new(None) };
    }

    /// Read the input file OR return a shared reference to the cached
    /// bytes when the same path has already been loaded. Mirrors the
    /// `compute_mobilenet_cached` closure-based reload contract.
    fn load_input_bytes_cached(input_path: &str) -> Result<Vec<u8>, String> {
        MOBILENET_INPUT_CACHE.with_borrow_mut(|cache| {
            let need_reload = match cache.as_ref() {
                Some(entry) => entry.input_path != input_path,
                None => true,
            };
            if need_reload {
                let bytes = load_bytes(input_path)?;
                *cache = Some(InputBytesCache {
                    input_path: input_path.to_string(),
                    bytes,
                });
            }
            let entry = cache.as_ref().expect("cache populated above");
            Ok(entry.bytes.clone())
        })
    }

    /// Cached-graph path for the tester#run entry point. Takes the
    /// model path + a lazy loader (called only on cache miss) so
    /// warm iterations skip the wasi:filesystem read + graph::load +
    /// init_execution_context entirely.
    fn compute_mobilenet_cached(
        model_path: &str,
        target: ExecutionTarget,
        load_model_bytes: impl FnOnce() -> Result<Vec<u8>, String>,
        input_bytes: &[u8],
    ) -> Result<SmokeResult, String> {
        if input_bytes.len() != MOBILENET_INPUT_LEN {
            return Err(format!(
                "unsupported input length {}: expected {MOBILENET_INPUT_LEN} \
                 (MobileNetV2 1x3x224x224 fp32)",
                input_bytes.len()
            ));
        }
        let input_dims: &[u32] = &[1u32, 3, 224, 224];

        MOBILENET_GRAPH_CACHE.with_borrow_mut(|cache| {
            // Cache miss (empty OR key mismatch) → reload the graph +
            // execution context. Replacing the Option drops the
            // previous entry, which cascades through Graph's Drop to
            // release the underlying TFLite interpreter on the host.
            let need_reload = match cache.as_ref() {
                Some(entry) => entry.model_path != model_path || entry.target != target,
                None => true,
            };
            if need_reload {
                let model_bytes = load_model_bytes()?;
                let graph = graph::load(&[model_bytes], GraphEncoding::Tensorflowlite, target)
                    .map_err(|e| format!("graph::load(litert) failed: {}", wasi_err_string(&e)))?;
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

            // Compute — [LRT] input name is `"input"` per the
            // fixture's SignatureDef.
            let outputs = entry
                .ctx
                .compute(vec![(INPUT_NAME.to_string(), input_tensor)])
                .map_err(|e| format!("compute failed: {}", wasi_err_string(&e)))?;
            extract_argmax(outputs)
        })
    }

    /// One-shot path (wasi:cli/run + backward-compat). Discards the
    /// graph after a single inference — appropriate for the CLI-shape
    /// binary invocation. If a caller wants warm-run behavior, use
    /// `compute_mobilenet_cached` instead.
    fn smoke_impl(
        model_bytes: Vec<u8>,
        input_bytes: Vec<u8>,
        target: ExecutionTarget,
    ) -> Result<SmokeResult, String> {
        if input_bytes.len() != MOBILENET_INPUT_LEN {
            return Err(format!(
                "unsupported input length {}: expected {MOBILENET_INPUT_LEN} \
                 (MobileNetV2 1x3x224x224 fp32)",
                input_bytes.len()
            ));
        }
        let input_dims: &[u32] = &[1u32, 3, 224, 224];

        let g = graph::load(&[model_bytes], GraphEncoding::Tensorflowlite, target)
            .map_err(|e| format!("graph::load(litert) failed: {}", wasi_err_string(&e)))?;
        let ctx = g
            .init_execution_context()
            .map_err(|e| format!("init-execution-context failed: {}", wasi_err_string(&e)))?;
        let input_tensor = Tensor::new(input_dims, TensorType::Fp32, &input_bytes);
        let outputs = ctx
            .compute(vec![(INPUT_NAME.to_string(), input_tensor)])
            .map_err(|e| format!("compute failed: {}", wasi_err_string(&e)))?;
        extract_argmax(outputs)
    }

    /// Shared argmax extraction — same shape both paths need.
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

    /// Parse the delegate hint into a wasi:nn `ExecutionTarget`.
    /// The satisfier's `LITERT_DELEGATE` env var picks a specific
    /// LiteRT delegate arm out-of-band; `ExecutionTarget` is only
    /// the wasi:nn-visible coarse hint (Cpu / Gpu / Tpu).
    ///
    ///   * `""` / `"cpu"` / `"xnnpack"` — `ExecutionTarget::Cpu`.
    ///     XNNPACK is a CPU-side delegate; from wasi:nn's view it
    ///     is still CPU inference, so the same coarse hint applies.
    ///     Pick between the reference kernels and XNNPACK via
    ///     `LITERT_DELEGATE=cpu|xnnpack` on the host.
    ///   * `"gpu"` / `"gpu-auto"` / `"ml-drift"` / `"webgpu"` —
    ///     `ExecutionTarget::Gpu`. Pick between ml-drift and
    ///     cognition's WebGPU plugin via
    ///     `LITERT_DELEGATE=ml-drift|webgpu` on the host.
    ///
    /// Anything else — `ExecutionTarget::Tpu`, which the satisfier
    /// rejects with `Unsupported`.
    fn parse_target(hint: &str) -> ExecutionTarget {
        match hint.to_lowercase().as_str() {
            "" | "cpu" | "xnnpack" => ExecutionTarget::Cpu,
            "gpu" | "gpu-auto" | "ml-drift" | "webgpu" | "web-gpu" | "web_gpu" => {
                ExecutionTarget::Gpu
            }
            _ => ExecutionTarget::Tpu, // sentinel — surfaces as `Unsupported` at load time
        }
    }

    impl TesterGuest for Component {
        fn run(model_path: String, input_path: String) -> Result<WitSmokeResult, String> {
            let (model_path_clean, target) = match model_path.split_once("?delegate=") {
                Some((p, hint)) => (p.to_string(), parse_target(hint)),
                None => (model_path, ExecutionTarget::Cpu),
            };
            // Route input reads through the input-bytes cache so warm
            // iterations skip the ~600 KB wasi:filesystem re-read + JSPI
            // hop. See InputBytesCache header for the fair-vs-litert-js
            // motivation — @litertjs/core amortises its sample buffer
            // outside `model.run()`, and we now match that discipline
            // by amortising ours outside the compute call.
            let input_bytes = load_input_bytes_cached(&input_path)?;
            // Route through the cached-graph path so warm iterations
            // skip the 13MB model re-read + graph::load +
            // init_execution_context entirely. See MobilenetGraphCache
            // header for the root-cause + cache-invalidation rules.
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

            let env_model = std::env::var("WASI_NN_LITERT_SMOKE_MODEL_PATH").ok();
            let env_input = std::env::var("WASI_NN_LITERT_SMOKE_INPUT_PATH").ok();
            let env_target = std::env::var("WASI_NN_LITERT_SMOKE_TARGET").ok();

            let model_path = arg_model
                .or(env_model)
                .unwrap_or_else(|| "/models/mobilenet_v2_1.0_224.tflite".to_string());
            let input_path = arg_input
                .or(env_input)
                .unwrap_or_else(|| "/models/mobilenet_v2_1.0_224_sample.bin".to_string());
            // argv[3] optional — the delegate hint.
            let target_hint = args.get(3).cloned().or(env_target).unwrap_or_default();
            let target = parse_target(&target_hint);

            eprintln!("wasi-nn-litert-mobilenet-smoke: model={model_path}");
            eprintln!("wasi-nn-litert-mobilenet-smoke: input={input_path}");

            let model_bytes = match load_bytes(&model_path) {
                Ok(b) => b,
                Err(e) => {
                    eprintln!(
                        "wasi-nn-litert-mobilenet-smoke: FAILED to load model {model_path}: {e}"
                    );
                    return Err(());
                }
            };
            let input_bytes = match load_bytes(&input_path) {
                Ok(b) => b,
                Err(e) => {
                    eprintln!(
                        "wasi-nn-litert-mobilenet-smoke: FAILED to load input {input_path}: {e}"
                    );
                    return Err(());
                }
            };

            eprintln!(
                "wasi-nn-litert-mobilenet-smoke: model bytes={}, input bytes={}",
                model_bytes.len(),
                input_bytes.len()
            );

            eprintln!(
                "wasi-nn-litert-mobilenet-smoke: target={target:?} (hint={target_hint:?})"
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
                    eprintln!("wasi-nn-litert-mobilenet-smoke: FAILED: {msg}");
                    Err(())
                }
            }
        }
    }

    #[cfg(target_family = "wasm")]
    bindings::export!(Component with_types_in bindings);
}
