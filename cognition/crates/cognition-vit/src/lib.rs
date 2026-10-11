//! ViT-family image-classification runtime — the target Rust
//! component for the `ViTTemplate` HF import (model_types:
//! `vit`, `deit`, `swin`, `swinv2`, `beit`).
//!
//! # Slice split
//!
//! - **Slice 1 (this crate)** — trait mirror + MockBackend.
//!   Consumers wire against the seam today + swap in the
//!   real ONNX classifier when it lands.
//!
//! - **Slice 2** — real ONNX classifier loop. Ships an
//!   `OrtViTBackend` behind `host:onnx-runtime@0.1.0` (via
//!   `wasmos-host-primitives-w48`'s satisfier on wasmtime
//!   consumers, `web/src/adopt/onnx-runtime-impl.js` on the
//!   browser lane). Loads the `onnx/model.onnx` artifact +
//!   consumes normalized pixel-value tensors from the shared
//!   preprocessor (same one image-classify wasi-nn already
//!   uses).
//!
//! - **Slice 3** — cargo-component-driven build producing a
//!   wasi-p2 component `dist/image-classification.vit.wasm`
//!   (mirrors `dist/text-generation.t5.wasm`).
//!
//! # Same output shape as image-classify lanes
//!
//! ViT exposes `tegmentum:ai/image-classification@0.1.0`
//! (top-k `(label_id, score)` pairs) — the same output shape
//! the image-classify wasi-nn lanes already surface. From the
//! caller's perspective (a semantic-model consumer using
//! `pipeline("image-classification", "vit-base-patch16-224")`)
//! all classifier engines are interchangeable via
//! TASK_TO_CAPABILITY dispatch.
//!
//! # Why a separate crate
//!
//! ViT + DeiT + Swin + BEiT share the same classifier head
//! (logits over 1000 ImageNet classes by default) but differ
//! from decoder-only text-generation (cognition-ggml-adapter,
//! cognition-t5) in every important way: single-shot forward
//! pass, no KV cache, no sampling, image tensor input, no
//! tokenizer at all. A dedicated `cognition-vit` crate owns
//! the classifier-specific plumbing + ships behind its own
//! WIT surface.

use std::fmt;

use thiserror::Error;

/// Preprocessed input tensor for a ViT model. The
/// preprocessor step (image bytes → normalized f32 pixel
/// tensor) is a separate concern owned by the shared
/// `wasmos:image` host primitive (browser lane + native lane
/// both wire this up). Slice 1 accepts the tensor directly so
/// the trait is engine-neutral — slice 2's OrtViTBackend
/// hands the tensor straight to ORT's input binding.
///
/// Shape convention: `[batch=1, channels=3, height, width]`
/// in NCHW layout, values normalized per the model's
/// `preprocessor_config.json` (typically mean=[0.5,0.5,0.5],
/// std=[0.5,0.5,0.5] for ViT; ImageNet stats for DeiT/Swin).
#[derive(Debug, Clone)]
pub struct PixelTensor {
    pub data: Vec<f32>,
    pub height: u32,
    pub width: u32,
}

/// Top-K knob — same shape image-classify wasi-nn surfaces.
#[derive(Debug, Clone, PartialEq)]
pub struct ClassifyOptions {
    /// How many top scoring classes to return. `None` = default
    /// of 5 (matches the image-classify wasi-nn lanes).
    pub top_k: Option<u32>,
}

impl Default for ClassifyOptions {
    fn default() -> Self {
        Self { top_k: None }
    }
}

/// One (label, score) pair from the top-K result. `label_id`
/// is the ONNX model's raw class index; the vocabulary
/// (id2label mapping) lives in the model's `config.json` and
/// is out-of-band from this crate — the trait stays generic
/// so the same MockBackend serves any 1000-class or
/// 21841-class (ImageNet-21k) variant.
#[derive(Debug, Clone, PartialEq)]
pub struct ClassScore {
    pub label_id: u32,
    pub score: f32,
}

/// Errors a ViT backend surfaces.
#[derive(Debug, Error)]
pub enum BackendError {
    #[error("engine load failed: {0}")]
    Load(String),
    #[error("tensor shape mismatch: {0}")]
    Shape(String),
    #[error("classifier run failed: {0}")]
    Run(String),
}

/// Rust-side mirror of the ViT image-classification surface.
/// Slice 2 binds this to `wit-bindgen`'s generated `Guest`
/// trait so a single impl serves both native + wasm callers.
pub trait ViTBackend {
    /// Run the classifier over a preprocessed pixel tensor +
    /// return the top-K `(label_id, score)` pairs sorted
    /// descending by score.
    fn classify(
        &self,
        pixels: &PixelTensor,
        options: &ClassifyOptions,
    ) -> Result<Vec<ClassScore>, BackendError>;
}

/// Deterministic synthetic-classifier backend for smoke
/// testing. Returns top-K synthetic `(label_id, score)` pairs
/// where scores decay geometrically + label ids are seeded
/// from the pixel-tensor length. Enough for consumers to wire
/// against the seam without depending on a real ONNX
/// runtime.
#[derive(Debug, Default)]
pub struct MockViTBackend;

const DEFAULT_TOP_K: u32 = 5;
const MAX_TOP_K: u32 = 100;

impl ViTBackend for MockViTBackend {
    fn classify(
        &self,
        pixels: &PixelTensor,
        options: &ClassifyOptions,
    ) -> Result<Vec<ClassScore>, BackendError> {
        if pixels.data.is_empty() {
            return Err(BackendError::Shape(
                "MockViTBackend: empty pixel tensor".into(),
            ));
        }
        let expected = (pixels.height as usize)
            .checked_mul(pixels.width as usize)
            .and_then(|hw| hw.checked_mul(3))
            .ok_or_else(|| BackendError::Shape("dims overflow".into()))?;
        if pixels.data.len() != expected {
            return Err(BackendError::Shape(format!(
                "MockViTBackend: expected {} floats for {}x{}x3, got {}",
                expected,
                pixels.height,
                pixels.width,
                pixels.data.len()
            )));
        }
        let k = options.top_k.unwrap_or(DEFAULT_TOP_K).min(MAX_TOP_K).max(1);
        // Seed a deterministic label offset from the first
        // few pixels so different fixtures produce different
        // top-1 predictions.
        let mut seed: u32 = 0;
        for (i, v) in pixels.data.iter().take(16).enumerate() {
            seed = seed.wrapping_add(((v.abs() * 1000.0) as u32).wrapping_mul(i as u32 + 1));
        }
        let mut out = Vec::with_capacity(k as usize);
        for i in 0..k {
            let label_id = (seed.wrapping_add(i)) % 1000;
            // Geometric-decay score: top-1 ~0.5, top-2 ~0.25, ...
            let score = 0.5_f32.powi(i as i32 + 1);
            out.push(ClassScore { label_id, score });
        }
        Ok(out)
    }
}

impl fmt::Display for ClassScore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}={:.4}", self.label_id, self.score)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_pixels(h: u32, w: u32) -> PixelTensor {
        let n = (h * w * 3) as usize;
        let mut data = Vec::with_capacity(n);
        for i in 0..n {
            data.push((i as f32) / (n as f32));
        }
        PixelTensor { data, height: h, width: w }
    }

    #[test]
    fn mock_classify_returns_default_five_scores() {
        let b = MockViTBackend;
        let scores = b
            .classify(&synthetic_pixels(4, 4), &ClassifyOptions::default())
            .unwrap();
        assert_eq!(scores.len(), 5);
    }

    #[test]
    fn mock_classify_honors_top_k() {
        let b = MockViTBackend;
        let scores = b
            .classify(
                &synthetic_pixels(4, 4),
                &ClassifyOptions { top_k: Some(3) },
            )
            .unwrap();
        assert_eq!(scores.len(), 3);
    }

    #[test]
    fn mock_classify_caps_at_100() {
        let b = MockViTBackend;
        let scores = b
            .classify(
                &synthetic_pixels(4, 4),
                &ClassifyOptions { top_k: Some(1000) },
            )
            .unwrap();
        assert_eq!(scores.len(), 100);
    }

    #[test]
    fn mock_classify_min_one() {
        let b = MockViTBackend;
        let scores = b
            .classify(
                &synthetic_pixels(4, 4),
                &ClassifyOptions { top_k: Some(0) },
            )
            .unwrap();
        assert_eq!(scores.len(), 1);
    }

    #[test]
    fn mock_classify_empty_tensor_errors() {
        let b = MockViTBackend;
        let err = b
            .classify(
                &PixelTensor { data: vec![], height: 0, width: 0 },
                &ClassifyOptions::default(),
            )
            .unwrap_err();
        matches!(err, BackendError::Shape(_));
    }

    #[test]
    fn mock_classify_shape_mismatch_errors() {
        let b = MockViTBackend;
        let err = b
            .classify(
                &PixelTensor {
                    data: vec![0.0; 10],
                    height: 4,
                    width: 4,
                },
                &ClassifyOptions::default(),
            )
            .unwrap_err();
        matches!(err, BackendError::Shape(_));
    }

    #[test]
    fn mock_classify_scores_are_descending() {
        let b = MockViTBackend;
        let scores = b
            .classify(&synthetic_pixels(8, 8), &ClassifyOptions { top_k: Some(6) })
            .unwrap();
        for pair in scores.windows(2) {
            assert!(pair[0].score > pair[1].score);
        }
    }

    #[test]
    fn mock_classify_is_deterministic_per_input() {
        let b = MockViTBackend;
        let opts = ClassifyOptions::default();
        assert_eq!(
            b.classify(&synthetic_pixels(4, 4), &opts).unwrap(),
            b.classify(&synthetic_pixels(4, 4), &opts).unwrap()
        );
    }

    #[test]
    fn class_score_display_is_id_equals_score() {
        let s = ClassScore { label_id: 42, score: 0.5 };
        assert_eq!(s.to_string(), "42=0.5000");
    }
}
