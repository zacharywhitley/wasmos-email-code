//! Guest-inference variant of the ViT image-classification
//! stack. Same `tegmentum:ai/image-classification` export as
//! `cognition-vit-component-ort`, but the classify call
//! dispatches through the standard `wasi:nn` interface
//! instead of the cognition-specific `host:onnx-runtime`
//! import.
//!
//! # Backends
//!
//! The single wasm bundle runs against ANY wasi:nn provider:
//!
//!   * `cognition-wasi-nn-native-host` — wasmtime-wasi-nn's
//!     built-in ORT / OpenVINO / PyTorch backends. Runs the
//!     ONNX graph natively.
//!   * `wasi-nn-ort-component + wac plug` — a component-level
//!     provider that satisfies wasi:nn on top of
//!     `host:onnx-runtime`. Composed layers, same native ORT
//!     dylib as `cognition-vit-component-ort`.
//!   * `wasi-nn-litert-component-static` — LiteRT compiled to
//!     wasm-static. Inference runs INSIDE the wasm sandbox.
//!     True guest-side inference.
//!   * `wasi-nn-tvm-*` — Apache TVM's wasm-compiled graphs.
//!     Also fully guest-side.
//!
//! # Model discovery
//!
//! `MODEL_PATH` (default `/models/vit/model.onnx`). Read
//! once via wasi:filesystem, handed to `graph::load(bytes,
//! Onnx, Cpu)`. Graph + execution context are cached
//! thread-local across classify() calls so subsequent
//! invocations skip load.
//!
//! # Precision / shape
//!
//! Caller hands `list<f32>` pixel data plus `height` +
//! `width`. Guest converts to little-endian f32 bytes,
//! packages as `Tensor` with NCHW shape `[1, 3, H, W]`, and
//! dispatches. Output is a `[1, N_classes]` f32 tensor;
//! softmax + top-K + return as `list<class-score>`.

#[cfg(target_arch = "wasm32")]
#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "vit-component-wasi-nn",
        path: "wit",
        generate_all,
    });
}

#[cfg(target_arch = "wasm32")]
mod wasm_export {
    use std::cell::RefCell;
    use std::fs;

    use crate::bindings::exports::tegmentum::ai::image_classification as ic;
    use crate::bindings::wasi::nn::errors::Error as WasiNnError;
    use crate::bindings::wasi::nn::graph::{
        self as nn_graph, ExecutionTarget, GraphEncoding,
    };
    use crate::bindings::wasi::nn::tensor::{Tensor, TensorType};

    const DEFAULT_MODEL_PATH: &str = "/models/vit/model.onnx";
    const MODEL_PATH_ENV: &str = "MODEL_PATH";
    /// wasi:nn input name — HF MobileNetV2 uses `data`; ViT
    /// exports use `pixel_values`. Override via env for
    /// exports that differ.
    const INPUT_NAME_ENV: &str = "WASI_NN_INPUT_NAME";
    const DEFAULT_INPUT_NAME: &str = "pixel_values";
    /// wasi:nn execution target — Cpu is the safe default;
    /// backends that support Gpu ignore Cpu-typed contexts.
    /// Override via env.
    const EXECUTION_TARGET_ENV: &str = "WASI_NN_EXECUTION_TARGET";
    const DEFAULT_TOP_K: u32 = 5;
    const MAX_TOP_K: u32 = 100;

    thread_local! {
        /// Loaded graph + execution context cache. Key = the
        /// model_path — a runtime env change → cache miss +
        /// reload. Field order: `graph` MUST come before `ctx`
        /// (Rust drops fields in declaration order → ctx drops
        /// first → outlives its parent graph, matching wasi:nn's
        /// requirement).
        static GRAPH_CACHE: RefCell<Option<GraphCache>> = const { RefCell::new(None) };
    }

    struct GraphCache {
        model_path: String,
        #[allow(dead_code)]
        graph: nn_graph::Graph,
        ctx: nn_graph::GraphExecutionContext,
    }

    struct Component;

    impl ic::Guest for Component {
        fn classify(
            data: Vec<f32>,
            height: u32,
            width: u32,
            options: ic::ClassifyOptions,
        ) -> Result<Vec<ic::ClassScore>, ic::ClassifyError> {
            let expected = (height as usize)
                .checked_mul(width as usize)
                .and_then(|hw| hw.checked_mul(3))
                .ok_or_else(|| ic::ClassifyError::Shape("dims overflow".into()))?;
            if data.len() != expected {
                return Err(ic::ClassifyError::Shape(format!(
                    "expected {expected} floats for {height}x{width}x3, got {}",
                    data.len()
                )));
            }
            let k = options.top_k.unwrap_or(DEFAULT_TOP_K).min(MAX_TOP_K).max(1);

            // Convert the caller's f32 pixel data into
            // little-endian bytes for wasi:nn's Tensor::new.
            let input_bytes = f32_slice_to_le_bytes(&data);

            with_cached_graph(|cache| {
                let input_name = std::env::var(INPUT_NAME_ENV)
                    .unwrap_or_else(|_| DEFAULT_INPUT_NAME.to_string());
                let input_tensor = Tensor::new(
                    &[1, 3, height, width],
                    TensorType::Fp32,
                    &input_bytes,
                );
                let outputs = cache
                    .ctx
                    .compute(vec![(input_name, input_tensor)])
                    .map_err(|e| runtime_err(e, "compute"))?;
                let (_name, logits_tensor) = outputs
                    .into_iter()
                    .next()
                    .ok_or_else(|| ic::ClassifyError::Run("compute returned no outputs".into()))?;
                if logits_tensor.ty() != TensorType::Fp32 {
                    return Err(ic::ClassifyError::Run(format!(
                        "logits tensor was not fp32 (got {:?})",
                        logits_tensor.ty()
                    )));
                }
                let logits = le_bytes_to_f32_vec(&logits_tensor.data());
                Ok(top_k(&softmax_last_row(&logits), k))
            })
        }
    }

    fn with_cached_graph<R, F>(f: F) -> Result<R, ic::ClassifyError>
    where
        F: FnOnce(&GraphCache) -> Result<R, ic::ClassifyError>,
    {
        let model_path = std::env::var(MODEL_PATH_ENV)
            .unwrap_or_else(|_| DEFAULT_MODEL_PATH.to_string());

        GRAPH_CACHE.with(|slot| {
            let mut borrow = slot.borrow_mut();
            let need_reload = match borrow.as_ref() {
                Some(entry) => entry.model_path != model_path,
                None => true,
            };
            if need_reload {
                let model_bytes = fs::read(&model_path).map_err(|e| {
                    ic::ClassifyError::Run(format!(
                        "read model at {model_path:?}: {e}"
                    ))
                })?;
                let target = parse_execution_target(
                    &std::env::var(EXECUTION_TARGET_ENV)
                        .unwrap_or_else(|_| "cpu".into()),
                );
                let graph = nn_graph::load(
                    &[model_bytes],
                    GraphEncoding::Onnx,
                    target,
                )
                .map_err(|e| runtime_err(e, "graph::load"))?;
                let ctx = graph
                    .init_execution_context()
                    .map_err(|e| runtime_err(e, "init_execution_context"))?;
                *borrow = Some(GraphCache {
                    model_path: model_path.clone(),
                    graph,
                    ctx,
                });
            }
            let entry = borrow.as_ref().expect("cache populated above");
            f(entry)
        })
    }

    fn parse_execution_target(s: &str) -> ExecutionTarget {
        match s.to_ascii_lowercase().as_str() {
            "gpu" => ExecutionTarget::Gpu,
            "tpu" => ExecutionTarget::Tpu,
            _ => ExecutionTarget::Cpu,
        }
    }

    fn runtime_err(e: WasiNnError, step: &str) -> ic::ClassifyError {
        // wasi:nn error taxonomy overlaps our ClassifyError:
        // invalid-argument-* + tensor / graph shape mismatches
        // → Shape; anything else surfaces as Run.
        let code = e.code();
        let msg = format!("wasi:nn {step} error {code:?}: {}", e.data());
        // Match on the wasi:nn error-code enum; treating
        // InvalidArgument as Shape gives callers a
        // structured error path.
        use crate::bindings::wasi::nn::errors::ErrorCode;
        match code {
            ErrorCode::InvalidArgument => ic::ClassifyError::Shape(msg),
            _ => ic::ClassifyError::Run(msg),
        }
    }

    fn f32_slice_to_le_bytes(v: &[f32]) -> Vec<u8> {
        let mut out = Vec::with_capacity(v.len() * 4);
        for f in v {
            out.extend_from_slice(&f.to_le_bytes());
        }
        out
    }

    fn le_bytes_to_f32_vec(bytes: &[u8]) -> Vec<f32> {
        let mut out = Vec::with_capacity(bytes.len() / 4);
        for chunk in bytes.chunks_exact(4) {
            let mut buf = [0u8; 4];
            buf.copy_from_slice(chunk);
            out.push(f32::from_le_bytes(buf));
        }
        out
    }

    /// Softmax over the LAST dimension of a logits vector,
    /// treating it as a single row. Numerically stable via
    /// max-subtraction.
    fn softmax_last_row(logits: &[f32]) -> Vec<f32> {
        if logits.is_empty() {
            return Vec::new();
        }
        let mut max = f32::NEG_INFINITY;
        for &v in logits {
            if v > max {
                max = v;
            }
        }
        let mut out = Vec::with_capacity(logits.len());
        let mut denom = 0.0_f32;
        for &v in logits {
            let e = (v - max).exp();
            denom += e;
            out.push(e);
        }
        if denom > 0.0 {
            for p in out.iter_mut() {
                *p /= denom;
            }
        }
        out
    }

    fn top_k(scores: &[f32], k: u32) -> Vec<ic::ClassScore> {
        let mut idx: Vec<(u32, f32)> = scores
            .iter()
            .enumerate()
            .map(|(i, &s)| (i as u32, s))
            .collect();
        idx.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        idx.truncate(k as usize);
        idx.into_iter()
            .map(|(label_id, score)| ic::ClassScore { label_id, score })
            .collect()
    }

    #[cfg(target_family = "wasm")]
    crate::bindings::export!(Component with_types_in crate::bindings);
}

// Native-side helpers so the pure logic (softmax + top-K +
// LE conversions) is unit-testable on any host without wasm
// bindings.
pub fn softmax_last_row(logits: &[f32]) -> Vec<f32> {
    if logits.is_empty() {
        return Vec::new();
    }
    let mut max = f32::NEG_INFINITY;
    for &v in logits {
        if v > max {
            max = v;
        }
    }
    let mut out = Vec::with_capacity(logits.len());
    let mut denom = 0.0_f32;
    for &v in logits {
        let e = (v - max).exp();
        denom += e;
        out.push(e);
    }
    if denom > 0.0 {
        for p in out.iter_mut() {
            *p /= denom;
        }
    }
    out
}

pub fn top_k_indices(scores: &[f32], k: usize) -> Vec<(u32, f32)> {
    let mut idx: Vec<(u32, f32)> = scores
        .iter()
        .enumerate()
        .map(|(i, &s)| (i as u32, s))
        .collect();
    idx.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    idx.truncate(k);
    idx
}

pub fn f32_slice_to_le_bytes(v: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(v.len() * 4);
    for f in v {
        out.extend_from_slice(&f.to_le_bytes());
    }
    out
}

pub fn le_bytes_to_f32_vec(bytes: &[u8]) -> Vec<f32> {
    let mut out = Vec::with_capacity(bytes.len() / 4);
    for chunk in bytes.chunks_exact(4) {
        let mut buf = [0u8; 4];
        buf.copy_from_slice(chunk);
        out.push(f32::from_le_bytes(buf));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn softmax_uniform_is_uniform() {
        let out = softmax_last_row(&[1.0, 1.0, 1.0, 1.0]);
        for p in &out {
            assert!((p - 0.25).abs() < 1e-6);
        }
    }

    #[test]
    fn softmax_sums_to_one() {
        let out = softmax_last_row(&[3.0, 1.0, -1.0, 0.5]);
        let sum: f32 = out.iter().sum();
        assert!((sum - 1.0).abs() < 1e-5);
    }

    #[test]
    fn softmax_argmax_matches_input_argmax() {
        let out = softmax_last_row(&[0.1, 0.9, 0.2, 0.3]);
        let best = out.iter().enumerate().fold((0, f32::NEG_INFINITY), |acc, (i, &v)| {
            if v > acc.1 { (i, v) } else { acc }
        });
        assert_eq!(best.0, 1);
    }

    #[test]
    fn softmax_handles_large_positive_values() {
        let out = softmax_last_row(&[1000.0, 999.0, 998.0]);
        let sum: f32 = out.iter().sum();
        assert!((sum - 1.0).abs() < 1e-4);
    }

    #[test]
    fn top_k_returns_descending() {
        let out = top_k_indices(&[0.1, 0.5, 0.2, 0.9, 0.3], 3);
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].0, 3);
        assert_eq!(out[1].0, 1);
        assert_eq!(out[2].0, 4);
    }

    #[test]
    fn top_k_clamps_to_len() {
        assert_eq!(top_k_indices(&[0.1, 0.2], 10).len(), 2);
    }

    #[test]
    fn top_k_zero_returns_empty() {
        assert!(top_k_indices(&[0.1, 0.2, 0.3], 0).is_empty());
    }

    #[test]
    fn f32_le_round_trip() {
        let input = vec![0.5f32, -0.25, 3.14159, -f32::INFINITY, 0.0];
        let bytes = f32_slice_to_le_bytes(&input);
        assert_eq!(bytes.len(), input.len() * 4);
        let out = le_bytes_to_f32_vec(&bytes);
        assert_eq!(out.len(), input.len());
        for (a, b) in input.iter().zip(out.iter()) {
            // NaN doesn't equal itself; other values must
            // round-trip exactly (LE byte reinterpretation
            // is lossless).
            if a.is_finite() {
                assert_eq!(a.to_bits(), b.to_bits());
            } else {
                assert_eq!(a.to_bits(), b.to_bits());
            }
        }
    }

    #[test]
    fn le_bytes_ignores_trailing_partial_chunk() {
        // 5 bytes = one f32 + 1 leftover; helper drops the
        // partial chunk cleanly.
        let bytes = vec![0x00, 0x00, 0x80, 0x3F, 0xAB];
        let out = le_bytes_to_f32_vec(&bytes);
        assert_eq!(out.len(), 1);
        assert!((out[0] - 1.0).abs() < 1e-6);
    }
}
