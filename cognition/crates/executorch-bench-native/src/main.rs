//! Minimal native ExecuTorch bench harness.
//!
//! Usage:
//!
//!     executorch-bench-native <path/to/model.pte> [runs]
//!
//! Reads the `.pte` bytes, spins up an `executorch::module::Module`,
//! synthesizes an ImageNet-shaped input (1x3x224x224 fp32 ramp when
//! the shape looks like MobileNetV2; a small 1x4 ramp when the shape
//! looks like the identity fixture), runs `forward` `runs+1` times
//! (first run is a warmup and reported separately), and emits a
//! single-line `BENCH:` marker on stdout. Format mirrors cognition's
//! ORT lane so downstream aggregators can slot it into the same
//! comparison table.
//!
//! Exit codes:
//!   0 — success, BENCH: line printed
//!   1 — load / execute error (message on stderr)
//!   2 — bad CLI usage
//!
//! ── Design notes ────────────────────────────────────────────────────
//!
//! * Uses `executorch::module::Module` (the high-level API), same as
//!   `crates/executorch-runtime-native/src/lib.rs`. `Module::forward`
//!   is the PyTorch-convention shortcut for `execute("forward", ...)`.
//! * Input tensor: `ExecuTorch::tensor::TensorPtr::from_array(nd)` +
//!   `EValue::new(tensor_ptr.as_tensor())` — same shape as the
//!   embedder crate's run path.
//! * Argmax is computed over the first tensor output — matches the
//!   ORT lane's smoke discipline (fixture argmax = pinned reference).
//! * Median + min wall-clock reported over the warm-only iterations
//!   (cold iteration reported separately). No cold-of-day env-var
//!   gate — leave that for the wasm-composed bench harness.

use std::path::PathBuf;
use std::time::Instant;

use anyhow::{Context, Result};

use executorch::evalue::EValue;
use executorch::module::Module;
use executorch::ndarray::Array;
use executorch::tensor::TensorPtr;

const USAGE: &str = "usage: executorch-bench-native <path/to/model.pte> [runs=5]";

fn main() {
    let mut args = std::env::args_os().skip(1);
    let Some(path_os) = args.next() else {
        eprintln!("{USAGE}");
        std::process::exit(2);
    };
    let path = PathBuf::from(&path_os);

    let runs: usize = match args.next() {
        None => 5,
        Some(s) => match s.into_string().ok().and_then(|s| s.parse().ok()) {
            Some(n) if n >= 1 => n,
            _ => {
                eprintln!("runs must be a positive integer\n{USAGE}");
                std::process::exit(2);
            }
        },
    };

    if let Err(err) = run(&path, runs) {
        eprintln!("executorch-bench-native: {err:#}");
        std::process::exit(1);
    }
}

fn run(path: &PathBuf, runs: usize) -> Result<()> {
    if !path.exists() {
        anyhow::bail!("model file does not exist: {path:?}");
    }
    eprintln!("executorch-bench-native: loading {}", path.display());

    let path_str = path
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("path must be UTF-8: {path:?}"))?;

    let t_load = Instant::now();
    let mut module = Module::new(path_str);
    module
        .load(None, None)
        .map_err(|e| anyhow::anyhow!("Module::load failed: {e:?}"))?;
    let load_ms = t_load.elapsed().as_secs_f64() * 1000.0;
    eprintln!("executorch-bench-native: loaded in {load_ms:.1} ms");

    // Introspect the `forward` method's input signature to size the
    // synthetic input tensor. Identity fixture is 1x4 fp32; MobileNetV2
    // is 1x3x224x224 fp32.
    let method_names: std::collections::HashSet<String> = module
        .method_names()
        .map_err(|e| anyhow::anyhow!("method_names failed: {e:?}"))?;
    eprintln!("executorch-bench-native: methods={:?}", method_names);
    if !method_names.contains("forward") {
        anyhow::bail!("no `forward` method in loaded program (found {method_names:?})");
    }

    let meta = module
        .method_meta("forward")
        .map_err(|e| anyhow::anyhow!("method_meta(forward) failed: {e:?}"))?;
    let n_inputs = meta.num_inputs();
    eprintln!("executorch-bench-native: forward has {n_inputs} inputs");
    if n_inputs != 1 {
        anyhow::bail!("bench harness only supports single-input methods (found {n_inputs})");
    }

    let input_info = meta
        .input_tensor_meta(0)
        .map_err(|e| anyhow::anyhow!("input_tensor_meta(0) failed: {e:?}"))?;
    let sizes: Vec<i32> = input_info.sizes().to_vec();
    let element_count: usize = sizes.iter().map(|d| *d as usize).product();
    let shape_usize: Vec<usize> = sizes.iter().map(|d| *d as usize).collect();
    eprintln!(
        "executorch-bench-native: input shape={sizes:?} elements={element_count}"
    );

    // Deterministic ramp — same discipline as the ORT lane's
    // gen_mobilenetv2.py: `0.5 + 0.25 * (j % 4)` is a small periodic
    // signal that produces the same argmax on every run.
    let input_data: Vec<f32> = (0..element_count)
        .map(|j| 0.5f32 + 0.25 * ((j % 4) as f32))
        .collect();

    // Build the tensor. `Array::from_shape_vec` + `TensorPtr::from_array`
    // is the executorch-rs idiomatic path for arbitrary-rank fp32
    // inputs.
    let arr = Array::from_shape_vec(shape_usize.clone(), input_data)
        .map_err(|e| anyhow::anyhow!("Array::from_shape_vec (bad shape): {e}"))?;

    // Preallocate the timings vector so we can push warm-only samples.
    // `warm_ms` = raw `forward()` cost (inference_*_ms in the BENCH:
    // line). `warm_wall_ms` = tensor-alloc-to-output-drop cost, closest
    // native analog to the `wall_ms` the adopt-lane benches measure
    // (which includes wasm-router marshaling on top). Both cells feed
    // the cross-runtime aggregator so LiteRT/ORT/TVM/ExecuTorch rows
    // are cell-comparable.
    let mut warm_ms: Vec<f64> = Vec::with_capacity(runs);
    let mut warm_wall_ms: Vec<f64> = Vec::with_capacity(runs);
    let mut cold_ms: Option<f64> = None;
    let mut cold_wall_ms: Option<f64> = None;
    let mut argmax_idx: usize = usize::MAX;
    let mut argmax_val: f32 = f32::NEG_INFINITY;
    let mut sample_count: usize = 0;

    for i in 0..=runs {
        let t_wall = Instant::now();
        // Fresh TensorPtr per iteration — the previous outputs may still
        // borrow storage from prior EValues and dropping them cleans up.
        let tensor_ptr = TensorPtr::from_array(arr.clone())
            .map_err(|e| anyhow::anyhow!("TensorPtr::from_array failed at iter {i}: {e:?}"))?;
        let evalues = vec![EValue::new(tensor_ptr.as_tensor())];

        let t_run = Instant::now();
        let outputs = module
            .forward(&evalues)
            .map_err(|e| anyhow::anyhow!("forward failed at iter {i}: {e:?}"))?;
        let run_ms = t_run.elapsed().as_secs_f64() * 1000.0;

        if i == 0 {
            cold_ms = Some(run_ms);
            eprintln!("executorch-bench-native: cold iter run_ms={run_ms:.2}");
        } else {
            warm_ms.push(run_ms);
        }

        // Extract the first output tensor for argmax (on the cold iter
        // only — argmax should be stable across all iters).
        if i == 0 {
            let first_out = outputs
                .first()
                .ok_or_else(|| anyhow::anyhow!("forward returned zero outputs"))?;
            let tensor_any = first_out.as_tensor();
            let numel = tensor_any.numel();
            let typed = tensor_any.into_typed::<f32>();
            let ptr: *const f32 = typed.as_data_ptr();
            // SAFETY: numel f32 elements live at ptr for the borrow of
            // `outputs`; we consume them into the argmax scalars before
            // `outputs` drops.
            let slice: &[f32] = unsafe { std::slice::from_raw_parts(ptr, numel) };
            sample_count = slice.len();
            for (j, v) in slice.iter().enumerate() {
                if *v > argmax_val {
                    argmax_val = *v;
                    argmax_idx = j;
                }
            }
            eprintln!(
                "executorch-bench-native: output samples={sample_count} argmax={argmax_idx} argmax_value={argmax_val:.4}"
            );
        }

        // Close the wall-clock span AFTER argmax extraction so the
        // wall_ms metric captures the same "did we get an answer yet"
        // interval the adopt-lane wall_ms measures.
        let wall_ms = t_wall.elapsed().as_secs_f64() * 1000.0;
        if i == 0 {
            cold_wall_ms = Some(wall_ms);
        } else {
            warm_wall_ms.push(wall_ms);
        }
    }

    // Median + min over warm samples.
    warm_ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
    warm_wall_ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let median_from = |v: &[f64]| -> f64 {
        if v.is_empty() {
            f64::NAN
        } else if v.len() % 2 == 1 {
            v[v.len() / 2]
        } else {
            let hi = v.len() / 2;
            (v[hi - 1] + v[hi]) / 2.0
        }
    };
    let median = median_from(&warm_ms);
    let min = warm_ms.first().copied().unwrap_or(f64::NAN);
    let max = warm_ms.last().copied().unwrap_or(f64::NAN);
    let cold = cold_ms.unwrap_or(f64::NAN);
    let wall_median = median_from(&warm_wall_ms);
    let wall_min = warm_wall_ms.first().copied().unwrap_or(f64::NAN);
    let wall_max = warm_wall_ms.last().copied().unwrap_or(f64::NAN);
    let cold_wall = cold_wall_ms.unwrap_or(f64::NAN);

    // Emit the BENCH: marker — single line, key=value shape, mirrors
    // scripts/bench-wasi-nn-ort-webgpu.sh's output format so a
    // downstream aggregator can slot ExecuTorch numbers into the same
    // comparison table. wall_* fields added to match the ORT/adopt-lane
    // wall_ms metric so scripts/bench-mobilenetv2-all-runtimes.sh
    // populates the wall_med/wall_min cells for this row.
    let model_tag = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown");
    // Provider tag defaults to `executorch-native-cpu` (kept for
    // backward compat with older aggregator rows), but the caller can
    // override via `EXECUTORCH_BENCH_PROVIDER_TAG` — e.g. the shell
    // wrapper `scripts/bench-wasi-nn-executorch-cpu.sh` sets it to
    // `executorch-native-gpu` for the CoreML leg so the cross-runtime
    // aggregator can distinguish the two rows.
    let provider_tag = std::env::var("EXECUTORCH_BENCH_PROVIDER_TAG")
        .unwrap_or_else(|_| "executorch-native-cpu".to_string());
    println!(
        "BENCH: provider={provider_tag} model={model_tag} runs={runs} \
         inference_median_ms={median:.2} inference_min_ms={min:.2} inference_max_ms={max:.2} \
         wall_median_ms={wall_median:.2} wall_min_ms={wall_min:.2} wall_max_ms={wall_max:.2} \
         cold_inference_ms={cold:.2} cold_wall_ms={cold_wall:.2} samples={sample_count} \
         argmax={argmax_idx} argmax_value={argmax_val:.4}"
    );

    Ok(())
}
