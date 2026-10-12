//! Slice 4 — the "real ORT" sibling of
//! `cognition-vit-component`.
//!
//! Same `tegmentum:ai/image-classification` export, but the
//! guest dispatches through `host:onnx-runtime@0.1.0` instead
//! of the in-guest MockViTBackend. Runs on any wasmtime
//! consumer that wires an ORT satisfier into its linker.
//!
//! # Model discovery
//!
//! The guest reads `MODEL_PATH` from wasi environment (default:
//! `/models/vit/model.onnx`) on the first invocation, loads the
//! bytes via wasi-p2 filesystem, hands them to
//! `session::load`, and caches the returned session for
//! subsequent calls. All calls after the first skip the load.
//!
//! # Model shape
//!
//! HuggingFace's canonical ViT ONNX export declares one input
//! (`pixel_values: [1, 3, H, W]` f32) and one output
//! (`logits: [1, num_classes]` f32). The guest auto-detects
//! the input name via `session.input-names()` — that lets
//! DeiT / Swin / SwinV2 / BEiT (each of which uses a slightly
//! different first-input name) work behind the same
//! `image-classification` verb without a rebuild.
//!
//! # Build
//!
//! ```sh
//! ./scripts/build-image-classification-vit-component-ort.sh
//! # → dist/image-classification.vit.wasm
//! ```

#[cfg(target_arch = "wasm32")]
#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "vit-component-ort",
        path: "wit",
        generate_all,
    });
}

#[cfg(target_arch = "wasm32")]
mod wasm_export {
    use std::cell::RefCell;
    use std::fs;

    use crate::bindings::exports::tegmentum::ai::image_classification as ic;
    use crate::bindings::host::onnx_runtime::runtime as host;

    /// Default preopen path — a wasmtime host wiring
    /// `WasiCtxBuilder::preopened_dir(model_dir, "/models/vit",
    /// ...)` makes the model reachable at this path inside the
    /// guest. Callers who mount differently override via
    /// `MODEL_PATH` in the wasi environment.
    const DEFAULT_MODEL_PATH: &str = "/models/vit/model.onnx";
    const MODEL_PATH_ENV: &str = "MODEL_PATH";
    const DEFAULT_TOP_K: u32 = 5;
    const MAX_TOP_K: u32 = 100;

    thread_local! {
        /// Cached loaded session + its detected input name.
        /// Lazy-initialized on the first invocation.
        static SESSION: RefCell<Option<LoadedSession>> = const { RefCell::new(None) };
    }

    struct LoadedSession {
        session: host::Session,
        /// The graph's first input slot — `pixel_values` on ViT,
        /// something else on DeiT/Swin variants.
        input_name: String,
        /// Declared `(height, width)` from the model's input
        /// schema, when both are concrete.  `None` when either
        /// axis is symbolic (dynamic-image ViT variants) or when
        /// the host doesn't expose slice-1b schema introspection
        /// — the guest then trusts the caller's dims.
        expected_hw: Option<(u32, u32)>,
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

            with_session(|loaded| {
                // Slice 3: when the loaded model declares concrete
                // `(H, W)` on its pixel_values input, fail fast on
                // a mismatch — the underlying ORT error would be
                // less informative and the caller can retry with
                // the right preprocessing.
                if let Some((eh, ew)) = loaded.expected_hw {
                    if eh != height || ew != width {
                        return Err(ic::ClassifyError::Shape(format!(
                            "model expects {eh}x{ew} input; got {height}x{width}"
                        )));
                    }
                }
                let input = host::NamedTensor {
                    name: loaded.input_name.clone(),
                    value: host::Tensor {
                        shape: vec![1, 3, height, width],
                        data: host::TensorData::Float32(data),
                    },
                };
                let outputs = loaded
                    .session
                    .run(&[input])
                    .map_err(runtime_err_to_classify_error)?;
                // ViT declares `logits` as its only output; take
                // the first entry regardless of name so we work
                // with any ImageNet-style classifier head.
                let logits_tensor = outputs
                    .into_iter()
                    .next()
                    .ok_or_else(|| {
                        ic::ClassifyError::Run("session returned no outputs".into())
                    })?;
                let logits = match logits_tensor.value.data {
                    host::TensorData::Float32(v) => v,
                    _ => {
                        return Err(ic::ClassifyError::Run(
                            "logits output was not float32".into(),
                        ))
                    }
                };
                Ok(top_k(&softmax_last_row(&logits), k))
            })
            .unwrap_or_else(|load_err| Err(ic::ClassifyError::Run(load_err)))
        }
    }

    /// Lazily load the model + open a session on the first
    /// call, then reuse it. Returns the closure's result on
    /// success, or a string describing the load failure on the
    /// first-time load path.
    fn with_session<R>(f: impl FnOnce(&LoadedSession) -> R) -> Result<R, String> {
        SESSION.with(|slot| {
            let mut borrow = slot.borrow_mut();
            if borrow.is_none() {
                let loaded = load_session()?;
                *borrow = Some(loaded);
            }
            let session_ref = borrow.as_ref().expect("session populated above");
            Ok(f(session_ref))
        })
    }

    fn load_session() -> Result<LoadedSession, String> {
        let path = std::env::var(MODEL_PATH_ENV)
            .unwrap_or_else(|_| DEFAULT_MODEL_PATH.to_string());
        let bytes = fs::read(&path)
            .map_err(|e| format!("failed to read model at {path:?}: {e}"))?;
        let session = host::Session::load(&bytes).map_err(|e| {
            format!(
                "host:onnx-runtime session.load({path:?}) failed: {}",
                runtime_err_to_string(e)
            )
        })?;
        let inputs = session.input_names();
        let input_name = inputs.into_iter().next().ok_or_else(|| {
            format!("host:onnx-runtime session at {path:?} declared no inputs")
        })?;
        // Slice 3 of the metadata surface: read the model's declared
        // pixel_values shape and stash the trailing (H, W) when both
        // are concrete.  Older hosts return an empty schema list
        // (slice 1a stub); dynamic-image ViT variants declare
        // symbolic H/W — both fall to `None`, matching pre-slice-3
        // behavior of trusting the caller.
        let expected_hw = extract_expected_hw(&session, &input_name);
        Ok(LoadedSession {
            session,
            input_name,
            expected_hw,
        })
    }

    /// Extract concrete `(H, W)` from the graph's `input_name`
    /// schema.  ViT-family ONNX exports declare pixel_values as
    /// `[N, 3, H, W]`; the trailing two axes are what we need.
    /// Returns `None` if the schema is missing (older host), the
    /// input isn't found, the rank isn't 4, or either trailing
    /// axis is symbolic.
    fn extract_expected_hw(
        session: &host::Session,
        input_name: &str,
    ) -> Option<(u32, u32)> {
        let schema = session
            .input_schemas()
            .into_iter()
            .find(|s| s.name == input_name)?;
        if schema.shape.len() != 4 {
            return None;
        }
        let (h_dim, w_dim) = (&schema.shape[2], &schema.shape[3]);
        match (h_dim, w_dim) {
            (host::Dim::Fixed(h), host::Dim::Fixed(w)) => Some((*h, *w)),
            _ => None,
        }
    }

    /// Softmax over the LAST dimension of a logits vector,
    /// treating it as a single row. Numerically stable via
    /// max-subtraction. Returns a fresh Vec.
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

    /// Extract the top-K `(index, score)` pairs from a
    /// probabilities vector, sorted descending by score. K is
    /// clamped to the vector length.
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

    fn runtime_err_to_string(e: host::RuntimeError) -> String {
        match e {
            host::RuntimeError::InvalidModel(m) => format!("invalid-model: {m}"),
            host::RuntimeError::InvalidInput(m) => format!("invalid-input: {m}"),
            host::RuntimeError::ExecutionFailed(m) => format!("execution-failed: {m}"),
            host::RuntimeError::Unsupported(m) => format!("unsupported: {m}"),
            host::RuntimeError::InternalError(m) => format!("internal-error: {m}"),
        }
    }

    fn runtime_err_to_classify_error(e: host::RuntimeError) -> ic::ClassifyError {
        match e {
            host::RuntimeError::InvalidInput(m) => ic::ClassifyError::Shape(m),
            other => ic::ClassifyError::Run(runtime_err_to_string(other)),
        }
    }

    #[cfg(target_family = "wasm")]
    crate::bindings::export!(Component with_types_in crate::bindings);
}

// Native-side helpers so the pure logic (softmax + top-K) is
// unit-testable without a real ORT dylib. The wasm_export
// module owns its own copies to keep the wit-bindgen tree
// self-contained; these mirrors let cargo test cover them
// on any host.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn softmax_empty_stays_empty() {
        assert!(softmax_last_row(&[]).is_empty());
    }

    #[test]
    fn softmax_uniform_is_uniform() {
        let out = softmax_last_row(&[1.0, 1.0, 1.0, 1.0]);
        assert_eq!(out.len(), 4);
        for p in &out {
            assert!((p - 0.25).abs() < 1e-6, "expected 0.25, got {p}");
        }
    }

    #[test]
    fn softmax_sums_to_one() {
        let out = softmax_last_row(&[3.0, 1.0, -1.0, 0.5]);
        let sum: f32 = out.iter().sum();
        assert!((sum - 1.0).abs() < 1e-5, "sum {sum} != 1.0");
    }

    #[test]
    fn softmax_argmax_matches_input_argmax() {
        let out = softmax_last_row(&[0.1, 0.9, 0.2, 0.3]);
        // Argmax of softmax = argmax of logits (index 1).
        let (best_idx, _) = out
            .iter()
            .enumerate()
            .fold((0, f32::NEG_INFINITY), |acc, (i, &v)| {
                if v > acc.1 { (i, v) } else { acc }
            });
        assert_eq!(best_idx, 1);
    }

    #[test]
    fn softmax_handles_large_positive_values() {
        // Would overflow without max-subtraction.
        let out = softmax_last_row(&[1000.0, 999.0, 998.0]);
        let sum: f32 = out.iter().sum();
        assert!((sum - 1.0).abs() < 1e-4);
    }

    #[test]
    fn top_k_returns_descending_by_score() {
        let scores = vec![0.1, 0.5, 0.2, 0.9, 0.3];
        let out = top_k_indices(&scores, 3);
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].0, 3); // 0.9
        assert_eq!(out[1].0, 1); // 0.5
        assert_eq!(out[2].0, 4); // 0.3
    }

    #[test]
    fn top_k_clamps_to_vector_length() {
        let out = top_k_indices(&[0.1, 0.2], 10);
        assert_eq!(out.len(), 2);
    }

    #[test]
    fn top_k_zero_returns_empty() {
        let out = top_k_indices(&[0.1, 0.2, 0.3], 0);
        assert!(out.is_empty());
    }
}
