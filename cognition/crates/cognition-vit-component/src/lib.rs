//! WIT-facing wrap of `cognition-vit`'s ViTBackend surface —
//! slice 3 of the ViT roadmap.
//!
//! # Slice split
//!
//! - **Slice 1** — cognition-vit shipped the ViTBackend trait +
//!   MockViTBackend + PixelTensor / ClassScore / ClassifyOptions
//!   Rust types.
//! - **Slice 2 (planned)** — cognition-vit's real OrtViTBackend
//!   loading `onnx/model.onnx` behind host:onnx-runtime.
//! - **Slice 3 (this crate)** — WIT-facing wrap. Exports a new
//!   `tegmentum:ai/image-classification@0.1.0` interface with
//!   a `classify` verb that takes a pre-normalized NCHW f32
//!   tensor + returns top-K `(label-id, score)` pairs. Backed
//!   by MockViTBackend today.
//! - **Slice 4 (planned)** — swap MockViTBackend for
//!   OrtViTBackend behind `host:onnx-runtime@0.1.0`.
//!
//! # Building the component (slice 3)
//!
//! ```sh
//! ./scripts/build-image-classification-vit-component.sh
//! # → dist/image-classification.vit.mock.wasm
//! ```
//!
//! # Preprocessing is a separate concern
//!
//! `classify` takes an already-normalized f32 tensor. The
//! image-bytes → tensor step (resize + normalize per the
//! model's preprocessor_config.json) lives in the shared
//! `wasmos:image` primitive that runs alongside — same
//! separation the wasi-nn image-classify lanes already ship.

#[cfg(target_arch = "wasm32")]
#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "vit-component",
        path: "wit",
        generate_all,
    });
}

#[cfg(target_arch = "wasm32")]
mod wasm_export {
    use cognition_vit::{ClassifyOptions, MockViTBackend, PixelTensor, ViTBackend};

    use crate::bindings::exports::tegmentum::ai::image_classification as ic;

    struct Component;

    impl ic::Guest for Component {
        fn classify(
            data: Vec<f32>,
            height: u32,
            width: u32,
            options: ic::ClassifyOptions,
        ) -> Result<Vec<ic::ClassScore>, ic::ClassifyError> {
            let backend = MockViTBackend;
            let tensor = PixelTensor { data, height, width };
            let rust_options = ClassifyOptions { top_k: options.top_k };
            match backend.classify(&tensor, &rust_options) {
                Ok(scores) => Ok(scores
                    .into_iter()
                    .map(|s| ic::ClassScore {
                        label_id: s.label_id,
                        score: s.score,
                    })
                    .collect()),
                Err(e) => Err(project_error(e)),
            }
        }
    }

    fn project_error(e: cognition_vit::BackendError) -> ic::ClassifyError {
        use cognition_vit::BackendError;
        match e {
            BackendError::Load(s) => ic::ClassifyError::Run(s),
            BackendError::Shape(s) => ic::ClassifyError::Shape(s),
            BackendError::Run(s) => ic::ClassifyError::Run(s),
        }
    }

    #[cfg(target_family = "wasm")]
    crate::bindings::export!(Component with_types_in crate::bindings);
}

// Native-side rlib re-exports.
pub use cognition_vit::{
    BackendError, ClassScore, ClassifyOptions, MockViTBackend, PixelTensor, ViTBackend,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn re_exports_mock_backend() {
        let b = MockViTBackend;
        let tensor = PixelTensor {
            data: vec![0.5; 4 * 4 * 3],
            height: 4,
            width: 4,
        };
        let scores = b.classify(&tensor, &ClassifyOptions::default()).unwrap();
        assert_eq!(scores.len(), 5);
    }

    #[test]
    fn re_exports_top_k_override() {
        let b = MockViTBackend;
        let tensor = PixelTensor {
            data: vec![0.5; 4 * 4 * 3],
            height: 4,
            width: 4,
        };
        let scores = b
            .classify(&tensor, &ClassifyOptions { top_k: Some(2) })
            .unwrap();
        assert_eq!(scores.len(), 2);
    }
}
