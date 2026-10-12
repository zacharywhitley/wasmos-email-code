//! `wasi-nn-ort-mobilenet-smoke` — minimal wasi:nn consumer that closes
//! the M17 loop by wac-plugging onto cognition's wasi-nn-ort PROVIDER
//! stack.
//!
//! Introduced by [`docs/milestone-17-plan.md`](../../docs/milestone-17-plan.md)
//! §8-9. The M17.4-M17.6 satisfier EXPORTS `wasi:nn/*`; this crate
//! IMPORTS the same interfaces and calls through them. wac plug at
//! compose time crosses the two, producing an artifact whose outer
//! boundary is standard wasi:* + browser:webgpu — instantiable
//! directly under browser-wit's standalone `browser-webgpu-host`
//! wasmtime binary.
//!
//! # Scope note (see wit/world.wit for the load-bearing context)
//!
//! M17.8 lands the minimum viable proof: load MobileNetV2 as a wasi:nn
//! graph (ONNX encoding, GPU target), run one compute() with the
//! deterministic-ramp fixture, verify argmax = 470.
//!
//! # Contract
//!
//! Argv-driven for the native (wasi:cli/run) path; positional
//! path-argument-driven for the harness-facing `tester` path.
//!
//! For `wasi:cli/run`:
//!
//!   * `argv[1]` — model file path (WASI preopen-relative). Falls back
//!     to `WASI_NN_ORT_SMOKE_MODEL_PATH` env var; then to a hard-coded
//!     `/models/mobilenetv2.ort` default that matches the fixture
//!     layout at `~/git/onnxruntime-wasm/tests/fixtures/`.
//!   * `argv[2]` — input file path (WASI preopen-relative). Falls back
//!     to `WASI_NN_ORT_SMOKE_INPUT_PATH` env var; then to
//!     `/models/mobilenetv2_sample.bin`.
//!
//! For `tester.run(model-path, input-path)`:
//!
//!   * Both paths are consumed verbatim as `std::fs::read` inputs. The
//!     harness mounts the fixture directory under a WASI preopen and
//!     passes the two preopen-relative paths; no env-var fallback (the
//!     harness has no reason to elide either argument).
//!
//! Stdout marker lines the M17.10 gate greps (native path only):
//!
//!   * `SAMPLES=<n>`       — output logit count (should be 1000 for
//!                            MobileNetV2's ImageNet head).
//!   * `ARGMAX=<idx>`      — argmax over the logit vector (should be
//!                            470 for the ramp fixture — see
//!                            `~/git/onnxruntime-wasm/tests/fixtures/mobilenetv2_reference.json`).
//!   * `ARGMAX_VALUE=<f>`  — the top-1 logit value, diagnostic.
//!   * `INFERENCE_MS=<f>`  — wall time of load + init + compute, for
//!                            eventual bench comparison.
//!   * `NOTE=<msg>`        — diagnostic on any path that reached the
//!                            output stage (empty on the happy path).

// Wasm-target guest impl. Gated so `cargo build` on a native host
// (which doesn't run cargo-component and therefore has no generated
// `src/bindings.rs`) compiles the crate as an empty rlib. Same shape
// as sibling `crates/wasi-nn-vits-smoke/src/lib.rs`.
#[cfg(target_family = "wasm")]
mod component {
    // wit-bindgen macro replaces the cargo-component-generated
    // `bindings.rs`. See `[[cargo-component-migration-recipe]]`.
    #[allow(warnings)]
    mod bindings {
        wit_bindgen::generate!({
            world: "wasi-nn-ort-mobilenet-smoke",
            path: "wit",
            generate_all,
        });
    }

    // wasi:nn import surfaces. Contrast the satisfier's
    // `exports::wasi::nn::*` — here we're on the consumer side.
    use bindings::wasi::nn::errors::Error as WasiError;
    use bindings::wasi::nn::graph::{self as graph, ExecutionTarget, GraphEncoding};
    use bindings::wasi::nn::tensor::{Tensor, TensorType};

    // Our custom harness-facing export — Path A (adopt-mode Node+JSPI
    // bench) invokes this via `boot.driver.callExport`. The
    // `SplitSmokeResult` variant lands the session-load / steady-
    // inference split introduced for the cross-provider shootout
    // §7.4 / §8.5 follow-up (see wit/world.wit for the docstring).
    use bindings::exports::tegmentum::wasi_nn_ort_mobilenet_smoke::tester::{
        Guest as TesterGuest, SmokeResult as WitSmokeResult,
        SplitSmokeResult as WitSplitSmokeResult,
    };

    struct Component;

    /// The deterministic-ramp input MobileNetV2 sees under the fixture
    /// generator (`0.5 + 0.25 * j` for j in 0..1*3*224*224). The
    /// argmax = 470 reference the M17.10 gate verifies was captured
    /// under this exact input. The smoke reads the raw bytes off a
    /// preopen rather than re-generating them so byte-parity with the
    /// upstream ORT-wasm CPU reference is unambiguous.
    const EXPECTED_INPUT_LEN: usize = 1 * 3 * 224 * 224 * 4; // fp32 bytes

    /// MobileNetV2-7's declared input tensor name. Override via
    /// `ORT_INPUT_NAME` for models whose input tensor is named
    /// something else (e.g. EfficientNet-Lite4's `images:0`).
    fn input_name() -> String {
        std::env::var("ORT_INPUT_NAME").unwrap_or_else(|_| "data".to_string())
    }

    /// MobileNetV2-7's input shape: [1, 3, 224, 224] (NCHW). Override
    /// via `ORT_INPUT_SHAPE` as a comma-separated list — e.g.
    /// `1,224,224,3` for EfficientNet-Lite4 (NHWC).
    fn input_shape() -> Vec<u32> {
        match std::env::var("ORT_INPUT_SHAPE") {
            Ok(s) => s
                .split(',')
                .filter_map(|d| d.trim().parse::<u32>().ok())
                .collect(),
            Err(_) => vec![1, 3, 224, 224],
        }
    }

    /// MobileNetV2-7's ImageNet-1k logit head size.
    const EXPECTED_OUTPUT_LEN: usize = 1000;

    /// Parse a wasi:nn `list<u8>` payload (little-endian, row-major)
    /// back to a `Vec<f32>`. Used to unpack the classifier logits so
    /// we can argmax over them.
    fn bytes_to_f32s(v: &[u8]) -> Vec<f32> {
        let mut out = Vec::with_capacity(v.len() / 4);
        for chunk in v.chunks_exact(4) {
            let mut buf = [0u8; 4];
            buf.copy_from_slice(chunk);
            out.push(f32::from_le_bytes(buf));
        }
        out
    }

    /// Turn a wasi:nn `error` resource into a short diagnostic string.
    /// The satisfier populates `data()` with a human-readable message
    /// (see `docs/milestone-17-api-mapping.md` §3e); we prefix with the
    /// error-code tag so the harness can pattern-match on it.
    fn wasi_err_string(e: &WasiError) -> String {
        format!("wasi:nn error {:?}: {}", e.code(), e.data())
    }

    /// Native-path result surface. Kept as a private struct so the
    /// `wasi:cli/run` path can share the load+compute impl with the
    /// harness-facing `tester.run` path — the WIT-generated
    /// `SmokeResult` record is a distinct type (bindgen owns its
    /// layout).
    struct SmokeResult {
        sample_count: u32,
        argmax_index: u32,
        argmax_value: f32,
        note: String,
    }

    // Cached graph + execution context, keyed on model_path. ORT
    // doesn't take an ExecutionTarget parameter per-call — the target
    // is always Gpu (see smoke_impl line ~160) — so the key omits it.
    //
    // Preemptive: no current bench loops `tester#run` through this
    // crate (`bench-adopt-wasi-nn-ort-webgpu.mjs` and
    // `bench-adopt-wasi-nn-ort-transpile.mjs` are one-shot-per-
    // subprocess today, and the main ORT bench uses `InferenceSession`
    // directly through `@tegmentum/onnxruntime-wasm-js`, bypassing
    // this smoke crate entirely). Landing the cache now so a future
    // bench with INNER_RUNS discipline slots in for free — same
    // pattern as the LiteRT sibling (commit 13a3384).
    //
    // Note: `tester.run-split` already batches internally (single
    // graph::load followed by N compute calls per invocation) — the
    // cache does not compose with it and does not touch that path.
    //
    // Field-order note: `graph` MUST be declared BEFORE `ctx`. Rust
    // drops fields in declaration order (ctx first, then graph),
    // preserving the wasi:nn requirement that the execution context
    // outlive its parent graph.
    struct MobilenetGraphCache {
        model_path: String,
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
        load_model_bytes: impl FnOnce() -> Result<Vec<u8>, String>,
        input_bytes: &[u8],
    ) -> Result<SmokeResult, String> {
        if std::env::var("WASI_NN_ORT_SMOKE_SKIP_INPUT_CHECK").is_err()
            && input_bytes.len() != EXPECTED_INPUT_LEN
        {
            return Err(format!(
                "input length {} != expected {} (1*3*224*224 fp32); \
                 set WASI_NN_ORT_SMOKE_SKIP_INPUT_CHECK=1 to bypass",
                input_bytes.len(),
                EXPECTED_INPUT_LEN
            ));
        }

        MOBILENET_GRAPH_CACHE.with_borrow_mut(|cache| {
            let need_reload = match cache.as_ref() {
                Some(entry) => entry.model_path != model_path,
                None => true,
            };
            if need_reload {
                let model_bytes = load_model_bytes()?;
                let graph = graph::load(
                    &[model_bytes],
                    GraphEncoding::Onnx,
                    ExecutionTarget::Gpu,
                )
                .map_err(|e| format!("graph::load(mobilenetv2) failed: {}", wasi_err_string(&e)))?;
                let ctx = graph
                    .init_execution_context()
                    .map_err(|e| format!("init-execution-context failed: {}", wasi_err_string(&e)))?;
                *cache = Some(MobilenetGraphCache {
                    model_path: model_path.to_string(),
                    graph,
                    ctx,
                });
            }

            let entry = cache.as_ref().expect("cache populated above");
            let input_tensor = Tensor::new(
                &input_shape(),
                TensorType::Fp32,
                input_bytes,
            );
            let outputs = entry
                .ctx
                .compute(vec![(input_name(), input_tensor)])
                .map_err(|e| format!("compute failed: {}", wasi_err_string(&e)))?;
            extract_argmax(outputs)
        })
    }

    /// Shared argmax extraction — same logic used by both the cached
    /// and one-shot paths.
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

        if sample_count as usize != EXPECTED_OUTPUT_LEN {
            return Ok(SmokeResult {
                sample_count,
                argmax_index: u32::MAX,
                argmax_value: f32::NAN,
                note: format!(
                    "unexpected output length: got {} logits, expected {}; {output_note}",
                    sample_count, EXPECTED_OUTPUT_LEN
                ),
            });
        }

        let logits = bytes_to_f32s(&logits_bytes);
        let (idx, val) = logits
            .iter()
            .enumerate()
            .fold((0usize, f32::NEG_INFINITY), |(bi, bv), (i, v)| {
                if *v > bv { (i, *v) } else { (bi, bv) }
            });

        Ok(SmokeResult {
            sample_count,
            argmax_index: idx as u32,
            argmax_value: val,
            note: output_note,
        })
    }

    /// The load-then-compute path — factored out so the `Result` return
    /// stays legible AND both entry points (`wasi:cli/run` and
    /// `tester.run`) share the exact same load+init+compute sequence.
    fn smoke_impl(model_bytes: Vec<u8>, input_bytes: Vec<u8>) -> Result<SmokeResult, String> {
        // Input length gate — the fixture must match the MobileNetV2
        // input shape 1x3x224x224 fp32. Skipped when the smoke is being
        // driven with a non-MobileNet model (e.g. mnist.ort for a
        // load-path isolation test) — the env var below disables the
        // check.
        if std::env::var("WASI_NN_ORT_SMOKE_SKIP_INPUT_CHECK").is_err()
            && input_bytes.len() != EXPECTED_INPUT_LEN
        {
            return Err(format!(
                "input length {} != expected {} (1*3*224*224 fp32); \
                 set WASI_NN_ORT_SMOKE_SKIP_INPUT_CHECK=1 to bypass",
                input_bytes.len(),
                EXPECTED_INPUT_LEN
            ));
        }

        // 1. Load the graph via wasi:nn.  ORT is spec-native for the
        //    ONNX encoding arm — no envelope, no sidecar; the satisfier
        //    hands the raw bytes to `host:onnx-runtime.session::load`.
        //
        //    Target = GPU: the composed ORT-wasm producer registers
        //    the browser-webgpu EP (falling back to CPU silently if
        //    the EP isn't linked).
        let g = graph::load(
            &[model_bytes],
            GraphEncoding::Onnx,
            ExecutionTarget::Gpu,
        )
        .map_err(|e| format!("graph::load(mobilenetv2) failed: {}", wasi_err_string(&e)))?;

        // 2. Init an execution context. Per plan §5.13 the target is
        //    already bound at load time; init here is state-carrying
        //    only.
        let ctx = g
            .init_execution_context()
            .map_err(|e| format!("init-execution-context failed: {}", wasi_err_string(&e)))?;

        // 3. Build the input tensor. MobileNetV2 declares its single
        //    input as `data`: fp32 [1, 3, 224, 224], NCHW.
        let input_tensor = Tensor::new(
            &input_shape(),
            TensorType::Fp32,
            &input_bytes,
        );

        // 4. Compute — the load-bearing wasi:nn call. Output list
        //    should be one named-tensor with the classifier logits
        //    payload.
        let outputs = ctx
            .compute(vec![(input_name(), input_tensor)])
            .map_err(|e| format!("compute failed: {}", wasi_err_string(&e)))?;

        extract_argmax(outputs)
    }

    // ── tester export ─────────────────────────────────────────────────
    //
    // Path A per M17.11 — the adopt-mode Node+JSPI bench harness at
    // `web/test/bench-adopt-wasi-nn-ort-webgpu.mjs` invokes this via
    // `boot.driver.callExport(instanceHandle, 'tegmentum:wasi-nn-ort-mobilenet-smoke/tester#run', argFrame)`
    // where `argFrame` encodes two string arguments (model-path,
    // input-path). Same load+init+compute path as the wasi:cli/run
    // entry point (they share `smoke_impl`) — only the transport
    // layer and the surfaced record type differ.
    //
    // Return type is the WIT-generated `SmokeResult` record (see
    // `wit/world.wit`'s `tester` interface); the harness's decoder in
    // `web/src/adopt/codec.js` unpacks it into a JS object.
    impl TesterGuest for Component {
        fn run(model_path: String, input_path: String) -> Result<WitSmokeResult, String> {
            let input_bytes = std::fs::read(&input_path)
                .map_err(|e| format!("read input {input_path}: {e}"))?;
            // Route through the cached-graph path so future adopt-mode
            // benches with INNER_RUNS discipline skip the ONNX re-read
            // + session::load + init on warm iterations. `run-split`
            // continues to use `smoke_impl` internally — its
            // per-invocation batching does not compose with the cache
            // (single graph::load + N compute calls IN one invocation
            // already achieves the same effect within its lifetime).
            let res = compute_mobilenet_cached(
                &model_path,
                || std::fs::read(&model_path).map_err(|e| format!("read model {model_path}: {e}")),
                &input_bytes,
            )?;
            Ok(WitSmokeResult {
                sample_count: res.sample_count,
                argmax: res.argmax_index,
                argmax_value: res.argmax_value,
                note: res.note,
            })
        }

        /// Split-timing variant of `run` — see wit/world.wit
        /// docstrings for the honest-baselines motivation. Loads the
        /// graph + inits the execution context ONCE (measured), then
        /// calls `compute()` `iters` times on the same context (each
        /// measured individually). Guarantees `iters >= 1`.
        fn run_split(
            model_path: String,
            input_path: String,
            iters: u32,
        ) -> Result<WitSplitSmokeResult, String> {
            let iters = iters.max(1) as usize;

            let model_bytes = std::fs::read(&model_path)
                .map_err(|e| format!("read model {model_path}: {e}"))?;
            let input_bytes = std::fs::read(&input_path)
                .map_err(|e| format!("read input {input_path}: {e}"))?;

            // Input length gate — same check the one-shot path applies
            // (guarded by WASI_NN_ORT_SMOKE_SKIP_INPUT_CHECK for the
            // load-path-isolation smoke that drives non-MobileNet
            // graphs).
            if std::env::var("WASI_NN_ORT_SMOKE_SKIP_INPUT_CHECK").is_err()
                && input_bytes.len() != EXPECTED_INPUT_LEN
            {
                return Err(format!(
                    "input length {} != expected {} (1*3*224*224 fp32); \
                     set WASI_NN_ORT_SMOKE_SKIP_INPUT_CHECK=1 to bypass",
                    input_bytes.len(),
                    EXPECTED_INPUT_LEN
                ));
            }

            // ── session load span ────────────────────────────────────
            //
            // `graph::load` triggers the ORT session::load in the
            // composed satisfier (which registers the WebGPU EP as a
            // side effect). `init_execution_context` binds a fresh
            // per-call state onto that already-loaded graph — the
            // industry-baseline convention (onnxruntime-web,
            // onnxruntime python) folds both into their
            // `session_create` measurement, so we do too.
            let load_t0 = std::time::Instant::now();
            let g = graph::load(
                &[model_bytes],
                GraphEncoding::Onnx,
                ExecutionTarget::Gpu,
            )
            .map_err(|e| format!("graph::load(mobilenetv2) failed: {}", wasi_err_string(&e)))?;
            let ctx = g
                .init_execution_context()
                .map_err(|e| format!("init-execution-context failed: {}", wasi_err_string(&e)))?;
            let session_load_ms = (load_t0.elapsed().as_secs_f64() * 1000.0) as f32;

            // ── steady-inference loop ────────────────────────────────
            let mut inference_ms_list: Vec<f32> = Vec::with_capacity(iters);
            let mut last_outputs = None;
            for _ in 0..iters {
                // A fresh input tensor per call — `compute` takes the
                // `Vec<NamedTensor>` by value (the wit-bindgen
                // `Tensor` resource is a `[resource-drop]`-owning
                // handle). Building it from the already-in-memory
                // `input_bytes` is a memcpy plus a resource alloc —
                // cheap relative to the compute itself; the
                // industry-baseline drivers do the same
                // (`ort.Tensor` per call).
                let input_tensor = Tensor::new(
                    &input_shape(),
                    TensorType::Fp32,
                    &input_bytes,
                );
                let compute_t0 = std::time::Instant::now();
                let outputs = ctx
                    .compute(vec![(input_name(), input_tensor)])
                    .map_err(|e| format!("compute failed: {}", wasi_err_string(&e)))?;
                let compute_ms = (compute_t0.elapsed().as_secs_f64() * 1000.0) as f32;
                inference_ms_list.push(compute_ms);
                last_outputs = Some(outputs);
            }

            let outputs = last_outputs.expect("iters.max(1) guarantees at least one compute");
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

            if sample_count as usize != EXPECTED_OUTPUT_LEN {
                return Ok(WitSplitSmokeResult {
                    sample_count,
                    argmax: u32::MAX,
                    argmax_value: f32::NAN,
                    note: format!(
                        "unexpected output length: got {} logits, expected {}; {output_note}",
                        sample_count, EXPECTED_OUTPUT_LEN
                    ),
                    session_load_ms,
                    inference_ms_list,
                });
            }

            let logits = bytes_to_f32s(&logits_bytes);
            let (idx, val) = logits
                .iter()
                .enumerate()
                .fold((0usize, f32::NEG_INFINITY), |(bi, bv), (i, v)| {
                    if *v > bv { (i, *v) } else { (bi, bv) }
                });

            Ok(WitSplitSmokeResult {
                sample_count,
                argmax: idx as u32,
                argmax_value: val,
                note: output_note,
                session_load_ms,
                inference_ms_list,
            })
        }
    }

    // ── wasi:cli/run entry point ──────────────────────────────────────
    //
    // browser-webgpu-host's `run_component` instantiates the composed
    // artifact as a `wasi:cli/command` and calls `wasi:cli/run.run()`.
    // Precedence for path resolution:
    //   1. `argv[1]` / `argv[2]` — positional CLI args (what the M17.10
    //      gate uses via `browser-webgpu-host <wasm> <model> <input>`).
    //   2. `WASI_NN_ORT_SMOKE_MODEL_PATH` / `..._INPUT_PATH` env vars —
    //      fallback for ad-hoc runs.
    //   3. Default `"/models/mobilenetv2.ort"` /
    //      `"/models/mobilenetv2_sample.bin"` — matches the fixture
    //      layout the task instructions preopen at `/models`.
    //
    // Return values map to `wasi:cli/run.run() -> result`:
    //   `Ok(())`  → wasmtime exit 0
    //   `Err(())` → wasmtime exit 1
    // On `Err`, the failure detail is printed to stderr before return
    // so the standalone-host caller can diagnose without a debugger.
    impl bindings::exports::wasi::cli::run::Guest for Component {
        fn run() -> Result<(), ()> {
            let args: Vec<String> = std::env::args().collect();
            // browser-webgpu-host's `run_component_with_wasi_config`
            // passes user argv verbatim — it does NOT prepend the
            // component's binary name at args[0] (see
            // browser-wit/browser-webgpu-host/src/lib.rs `new_with_wasi`
            // docstring). So on the M17.10 gate invocation
            //     browser-webgpu-host <wasm> MODEL INPUT
            // the guest sees std::env::args() = [MODEL, INPUT]. If a
            // POSIX-normal caller ever prepends argv[0] as the program
            // name we still want to work, so we heuristically probe
            // both layouts: prefer positions [0]/[1]; if [0] doesn't
            // look like a path (e.g. is a bare program-name basename
            // with no slash) fall through to [1]/[2].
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

            let env_model = std::env::var("WASI_NN_ORT_SMOKE_MODEL_PATH").ok();
            let env_input = std::env::var("WASI_NN_ORT_SMOKE_INPUT_PATH").ok();

            let model_path = arg_model
                .or(env_model)
                .unwrap_or_else(|| "/models/mobilenetv2.ort".to_string());
            let input_path = arg_input
                .or(env_input)
                .unwrap_or_else(|| "/models/mobilenetv2_sample.bin".to_string());

            eprintln!("wasi-nn-ort-mobilenet-smoke: model={model_path}");
            eprintln!("wasi-nn-ort-mobilenet-smoke: input={input_path}");

            let model_bytes = match std::fs::read(&model_path) {
                Ok(b) => b,
                Err(e) => {
                    eprintln!(
                        "wasi-nn-ort-mobilenet-smoke: FAILED to read model {model_path}: {e}"
                    );
                    return Err(());
                }
            };
            let input_bytes = match std::fs::read(&input_path) {
                Ok(b) => b,
                Err(e) => {
                    eprintln!(
                        "wasi-nn-ort-mobilenet-smoke: FAILED to read input {input_path}: {e}"
                    );
                    return Err(());
                }
            };

            eprintln!(
                "wasi-nn-ort-mobilenet-smoke: model bytes={}, input bytes={}",
                model_bytes.len(),
                input_bytes.len()
            );

            let t0 = std::time::Instant::now();
            let result = smoke_impl(model_bytes, input_bytes);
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
                    eprintln!("wasi-nn-ort-mobilenet-smoke: FAILED: {msg}");
                    Err(())
                }
            }
        }
    }

    // ── bindings export ───────────────────────────────────────────────
    #[cfg(target_family = "wasm")]
    bindings::export!(Component with_types_in bindings);
}
