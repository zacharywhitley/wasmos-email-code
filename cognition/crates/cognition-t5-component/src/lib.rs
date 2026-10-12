//! WIT-facing wrap of `cognition-t5`'s T5Backend surface —
//! slice 3 of the T5 roadmap.
//!
//! # Slice split
//!
//! - **Slice 1** — cognition-t5 shipped the T5Backend trait +
//!   MockT5Backend + StopReason / SamplingOptions /
//!   GenerationEvent Rust types.
//! - **Slice 2 + 2.5** — cognition-t5 shipped OrtT5Backend
//!   (no-cache) and OrtT5PastKvBackend (KV-cached), both
//!   feature-gated behind `--features ort-rt`.
//! - **Slice 3 (this crate)** — WIT-facing wrap. Exports the
//!   standard `tegmentum:ai/text-generation@0.1.0` interface
//!   (same shape as
//!   `cognition-text-generation-component`) so a composed
//!   pipeline can substitute T5 for llama-cpp behind the same
//!   capability with zero rewire on the caller side. Backed
//!   by MockT5Backend today.
//! - **Slice 4 (planned)** — swap MockT5Backend for
//!   OrtT5Backend behind a `host:onnx-runtime@0.1.0` import,
//!   analogous to slice 5d for llama.cpp.
//!
//! # Building the component (slice 3)
//!
//! ```sh
//! ./scripts/build-text-generation-t5-component.sh
//! # → dist/text-generation.t5.mock.wasm
//! ```
//!
//! The script runs `cargo component build --release`, verifies
//! the exported interface via `wasm-tools component wit`, and
//! stages the artifact under `dist/` for downstream `wac plug`
//! composers to pick up.
//!
//! # Interchangeable with cognition-text-generation-component
//!
//! Both components export the identical
//! `tegmentum:ai/text-generation` interface. `wac plug` will
//! accept either as the T5-shaped side of a pipeline, so the
//! only migration cost of moving from llama.cpp to T5 is a
//! substituted `dist/...` path in the pack manifest. Runtime
//! output shape is byte-compatible.

#[cfg(target_arch = "wasm32")]
#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "t5-component",
        path: "wit",
        generate_all,
    });
}

#[cfg(target_arch = "wasm32")]
mod wasm_export {
    use cognition_t5::{
        GenerationEvent, MockT5Backend, SamplingOptions, StopReason, T5Backend,
    };

    use crate::bindings::exports::tegmentum::ai::text_generation as tg;

    struct Component;

    impl tg::Guest for Component {
        fn generate(prompt: String, options: tg::SamplingOptions) -> Vec<tg::Event> {
            let backend = MockT5Backend;
            let rust_options = SamplingOptions {
                max_tokens: options.max_tokens,
                temperature: options.temperature,
                top_p: options.top_p,
                top_k: options.top_k,
                seed: options.seed,
                stop_sequences: options.stop_sequences,
            };
            match backend.generate(&prompt, &rust_options) {
                Ok(events) => events.into_iter().map(project_event).collect(),
                Err(e) => vec![tg::Event::Error(format!("{e}"))],
            }
        }

        fn embed(text: String) -> Vec<f32> {
            MockT5Backend.embed(&text).unwrap_or_default()
        }
    }

    fn project_event(e: GenerationEvent) -> tg::Event {
        match e {
            GenerationEvent::Token(s) => tg::Event::Token(s),
            GenerationEvent::Done(sr) => tg::Event::Done(project_stop_reason(sr)),
            GenerationEvent::Error(s) => tg::Event::Error(s),
        }
    }

    fn project_stop_reason(sr: StopReason) -> tg::StopReason {
        match sr {
            StopReason::StopToken => tg::StopReason::StopToken,
            StopReason::MaxTokens => tg::StopReason::MaxTokens,
            StopReason::Cancelled => tg::StopReason::Cancelled,
            StopReason::OutOfCache => tg::StopReason::OutOfCache,
        }
    }

    #[cfg(target_family = "wasm")]
    crate::bindings::export!(Component with_types_in crate::bindings);
}

// Native-side rlib re-exports so consumers can wire against the
// same Rust surface the wasm Guest impl uses. Kept intentionally
// thin — no new types here; everything lives in `cognition-t5`.
pub use cognition_t5::{
    GenerationEvent, MockT5Backend, SamplingOptions, StopReason, T5Backend,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn re_exports_mock_backend() {
        let b = MockT5Backend;
        let events = b
            .generate("hi", &SamplingOptions { max_tokens: Some(2), ..Default::default() })
            .unwrap();
        // 2 tokens + 1 done.
        assert_eq!(events.len(), 3);
        assert!(matches!(events[2], GenerationEvent::Done(StopReason::StopToken)));
    }

    #[test]
    fn re_exports_embed() {
        let v = MockT5Backend.embed("hello").unwrap();
        assert_eq!(v.len(), 8);
    }
}
