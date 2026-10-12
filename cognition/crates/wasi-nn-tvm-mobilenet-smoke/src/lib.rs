//! `wasi-nn-tvm-mobilenet-smoke` — wasi:nn consumer for the TVM lane.
//!
//! Sibling of `crates/wasi-nn-ort-mobilenet-smoke/` — same MobileNetV2
//! workload, same argmax gold (470 / 15205.5078), same tester export
//! shape. Wac-plugs onto:
//!
//!   * `crates/wasi-nn-tvm-component` — the wasi:nn satisfier that
//!     dispatches `Autodetect` encoding to a raw-tar loader.
//!   * `crates/tvm-runtime-component` built with
//!     `TVM_MODEL_VARIANT=mobilenet TVM_MODEL_KERNELS_LIB=<mob_.a>` —
//!     the single-graph mobilenet variant (piece b + c).
//!
//! # Two shape differences from the ORT sibling
//!
//!  1. `GraphEncoding::Autodetect` (not `Onnx`) — the wasi:nn-tvm
//!     satisfier peeks the byte header. Raw `.tar` bytes route through
//!     `load_raw_tar`.
//!  2. Input name `"input_0"` (not `"data"`) — raw-tar loads have no
//!     metadata sidecar, so the satisfier requires positional names.
//!
//! # Cache pattern
//!
//! `MobilenetGraphCache` thread_local mirrors the ORT sibling exactly —
//! future INFLECT_INNER_RUNS-shaped benches skip re-load on warm
//! iterations. Not exercised today (adopt-mode wasi-nn benches are
//! one-shot-per-subprocess); the cache is preemptive.

#[cfg(target_family = "wasm")]
mod component {
    #[allow(warnings)]
    mod bindings {
        wit_bindgen::generate!({
            world: "wasi-nn-tvm-mobilenet-smoke",
            path: "wit",
            generate_all,
        });
    }

    use bindings::wasi::nn::errors::Error as WasiError;
    use bindings::wasi::nn::graph::{self as graph, ExecutionTarget, GraphEncoding};
    use bindings::wasi::nn::tensor::{Tensor, TensorType};

    use bindings::exports::tegmentum::wasi_nn_tvm_mobilenet_smoke::tester::{
        Guest as TesterGuest, SmokeResult as WitSmokeResult,
        SplitSmokeResult as WitSplitSmokeResult,
    };

    struct Component;

    const EXPECTED_INPUT_LEN: usize = 1 * 3 * 224 * 224 * 4;
    /// Positional input name for TVM raw-tar loads — see
    /// `wasi-nn-tvm-component::resolve_position` raw-tar fallback.
    const INPUT_NAME: &str = "input_0";
    const EXPECTED_OUTPUT_LEN: usize = 1000;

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

    struct SmokeResult {
        sample_count: u32,
        argmax_index: u32,
        argmax_value: f32,
        note: String,
    }

    // Cache-order note: graph MUST be declared BEFORE ctx. Rust drops
    // fields in declaration order (ctx first, then graph), preserving
    // the wasi:nn requirement that the execution context outlive its
    // parent graph.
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

    fn extract_argmax(outputs: Vec<(String, Tensor)>) -> Result<SmokeResult, String> {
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
                if *v > bv {
                    (i, *v)
                } else {
                    (bi, bv)
                }
            });

        Ok(SmokeResult {
            sample_count,
            argmax_index: idx as u32,
            argmax_value: val,
            note: output_note,
        })
    }

    fn compute_mobilenet_cached(
        model_path: &str,
        load_model_bytes: impl FnOnce() -> Result<Vec<u8>, String>,
        input_bytes: &[u8],
    ) -> Result<SmokeResult, String> {
        if std::env::var("WASI_NN_TVM_SMOKE_SKIP_INPUT_CHECK").is_err()
            && input_bytes.len() != EXPECTED_INPUT_LEN
        {
            return Err(format!(
                "input length {} != expected {} (1*3*224*224 fp32); \
                 set WASI_NN_TVM_SMOKE_SKIP_INPUT_CHECK=1 to bypass",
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
                // Autodetect + raw .tar bytes — the satisfier peeks
                // ustar magic at offset 257 and routes to load_raw_tar.
                // Execution target Cpu — matches piece (b) mobilenet
                // variant's llvm-CPU target.
                let graph = graph::load(
                    &[model_bytes],
                    GraphEncoding::Autodetect,
                    ExecutionTarget::Cpu,
                )
                .map_err(|e| format!("graph::load(mobilenetv2 .tar) failed: {}", wasi_err_string(&e)))?;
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
            let input_tensor = Tensor::new(&[1u32, 3, 224, 224], TensorType::Fp32, input_bytes);
            let outputs = entry
                .ctx
                .compute(vec![(INPUT_NAME.to_string(), input_tensor)])
                .map_err(|e| format!("compute failed: {}", wasi_err_string(&e)))?;
            extract_argmax(outputs)
        })
    }

    fn smoke_impl(model_bytes: Vec<u8>, input_bytes: Vec<u8>) -> Result<SmokeResult, String> {
        if std::env::var("WASI_NN_TVM_SMOKE_SKIP_INPUT_CHECK").is_err()
            && input_bytes.len() != EXPECTED_INPUT_LEN
        {
            return Err(format!(
                "input length {} != expected {} (1*3*224*224 fp32); \
                 set WASI_NN_TVM_SMOKE_SKIP_INPUT_CHECK=1 to bypass",
                input_bytes.len(),
                EXPECTED_INPUT_LEN
            ));
        }

        let g = graph::load(
            &[model_bytes],
            GraphEncoding::Autodetect,
            ExecutionTarget::Cpu,
        )
        .map_err(|e| format!("graph::load(mobilenetv2 .tar) failed: {}", wasi_err_string(&e)))?;

        let ctx = g
            .init_execution_context()
            .map_err(|e| format!("init-execution-context failed: {}", wasi_err_string(&e)))?;

        let input_tensor = Tensor::new(&[1u32, 3, 224, 224], TensorType::Fp32, &input_bytes);

        let outputs = ctx
            .compute(vec![(INPUT_NAME.to_string(), input_tensor)])
            .map_err(|e| format!("compute failed: {}", wasi_err_string(&e)))?;

        extract_argmax(outputs)
    }

    impl TesterGuest for Component {
        fn run(model_path: String, input_path: String) -> Result<WitSmokeResult, String> {
            let input_bytes = std::fs::read(&input_path)
                .map_err(|e| format!("read input {input_path}: {e}"))?;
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

            if std::env::var("WASI_NN_TVM_SMOKE_SKIP_INPUT_CHECK").is_err()
                && input_bytes.len() != EXPECTED_INPUT_LEN
            {
                return Err(format!(
                    "input length {} != expected {} (1*3*224*224 fp32); \
                     set WASI_NN_TVM_SMOKE_SKIP_INPUT_CHECK=1 to bypass",
                    input_bytes.len(),
                    EXPECTED_INPUT_LEN
                ));
            }

            let load_t0 = std::time::Instant::now();
            let g = graph::load(
                &[model_bytes],
                GraphEncoding::Autodetect,
                ExecutionTarget::Cpu,
            )
            .map_err(|e| format!("graph::load(mobilenetv2 .tar) failed: {}", wasi_err_string(&e)))?;
            let ctx = g
                .init_execution_context()
                .map_err(|e| format!("init-execution-context failed: {}", wasi_err_string(&e)))?;
            let session_load_ms = (load_t0.elapsed().as_secs_f64() * 1000.0) as f32;

            let mut inference_ms_list: Vec<f32> = Vec::with_capacity(iters);
            let mut last_outputs = None;
            for _ in 0..iters {
                let input_tensor =
                    Tensor::new(&[1u32, 3, 224, 224], TensorType::Fp32, &input_bytes);
                let compute_t0 = std::time::Instant::now();
                let outputs = ctx
                    .compute(vec![(INPUT_NAME.to_string(), input_tensor)])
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
                    if *v > bv {
                        (i, *v)
                    } else {
                        (bi, bv)
                    }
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

            let env_model = std::env::var("WASI_NN_TVM_SMOKE_MODEL_PATH").ok();
            let env_input = std::env::var("WASI_NN_TVM_SMOKE_INPUT_PATH").ok();

            let model_path = arg_model
                .or(env_model)
                .unwrap_or_else(|| "/models/mobilenet_v2_wasm.tar".to_string());
            let input_path = arg_input
                .or(env_input)
                .unwrap_or_else(|| "/models/mobilenetv2_sample.bin".to_string());

            eprintln!("wasi-nn-tvm-mobilenet-smoke: model={model_path}");
            eprintln!("wasi-nn-tvm-mobilenet-smoke: input={input_path}");

            let model_bytes = match std::fs::read(&model_path) {
                Ok(b) => b,
                Err(e) => {
                    eprintln!(
                        "wasi-nn-tvm-mobilenet-smoke: FAILED to read model {model_path}: {e}"
                    );
                    return Err(());
                }
            };
            let input_bytes = match std::fs::read(&input_path) {
                Ok(b) => b,
                Err(e) => {
                    eprintln!(
                        "wasi-nn-tvm-mobilenet-smoke: FAILED to read input {input_path}: {e}"
                    );
                    return Err(());
                }
            };

            eprintln!(
                "wasi-nn-tvm-mobilenet-smoke: model bytes={}, input bytes={}",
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
                    eprintln!("wasi-nn-tvm-mobilenet-smoke: FAILED: {msg}");
                    Err(())
                }
            }
        }
    }

    #[cfg(target_family = "wasm")]
    bindings::export!(Component with_types_in bindings);
}
