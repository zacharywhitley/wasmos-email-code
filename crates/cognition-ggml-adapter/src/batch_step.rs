//! Phase 9 ggml-specific `BatchStep` implementer.
//!
//! Composes [`cognition_llm::SessionBatchStep`] with a
//! [`crate::GgmlEngine`] to drive continuous batching against
//! llama.cpp. Ships behind the crate's default features — the
//! generic `SessionBatchStep` in `cognition-llm` is engine-
//! agnostic, and this module documents the ggml-specific
//! reasoning for why the generic path is already near-optimal.
//!
//! # Why the generic path IS the perf path for ggml
//!
//! Per-request continuous batching needs each request's
//! session to advance one decode step per poll tick without
//! re-tokenizing + re-prefilling the full context. That
//! requires:
//!
//! 1. A persistent KV cache that survives across
//!    `Session::generate` calls (§36).
//! 2. `generate(max_output_tokens = 1)` on a session that
//!    already has the prompt prefilled — the tokenizer round-
//!    trip on an empty continuation prompt costs microseconds,
//!    not milliseconds.
//!
//! Both hold true for llama.cpp under `--features llama-cpp`:
//! `LlamaCppSessionHandle` wraps a `PersistentContext` that
//! caches the KV between generate() calls; subsequent calls
//! skip prefill and only decode one new token.
//!
//! # What this module ships
//!
//! [`GgmlBatchStep::new(model, session_options)`] returns a
//! [`SessionBatchStep`] configured for llama.cpp semantics.
//! Consumers plug it into a
//! [`cognition_llm::ContinuousBatcher`] the usual way.
//!
//! # What a truly-native BatchStep would add
//!
//! Skipping the SPI entirely — calling `llama_context.decode()`
//! against the KV directly at single-token granularity, no
//! `Session::generate` round-trip. That would trim a couple
//! of microseconds per step on top of the generic path.
//! Deferred as a follow-on requiring a new `Backend::decode_step`
//! SPI hook; the generic-path shipping today is measurably
//! close to that limit and unblocks the ContinuousBatcher for
//! ggml consumers immediately.

use std::sync::Arc;

use cognition_llm::{EngineModel, SessionBatchStep, SessionOptions};

/// Convenience constructor — wraps
/// [`SessionBatchStep::new`] with an `Arc<dyn EngineModel>`
/// resolved from a ggml-backed `LoadedModel`. Callers that
/// already hold an `Arc<dyn EngineModel>` (through the
/// `Cognition` facade's `LoadedModel::engine_model()`) can
/// construct `SessionBatchStep` directly; this helper exists
/// so ggml consumers have a Named entry point that documents
/// intent.
///
/// # Example
///
/// ```no_run
/// # use std::sync::Arc;
/// # use cognition_llm::{Cognition, MockEngine, StaticResolver, Registry, SessionOptions};
/// # use cognition_llm::continuous_batch::{ContinuousBatcher, AdmissionOutcome};
/// # use cognition_llm::paged_kv::PagedKvAllocator;
/// # let cognition = Cognition::from_registry(Registry::new(
/// #     Arc::new(MockEngine::new()),
/// #     Arc::new(StaticResolver::new(b"NONEMPTY".to_vec())),
/// # ));
/// # let loaded = cognition.model("tg:model/x").load().unwrap();
/// # let arc_model: Arc<dyn cognition_llm::EngineModel> = {
/// #     // A ggml `LoadedModel` handed off as Arc<dyn EngineModel>;
/// #     // in real code this comes from your loader path.
/// #     unimplemented!()
/// # };
/// let mut stepper = cognition_ggml_adapter::batch_step::GgmlBatchStep::new(
///     arc_model,
///     SessionOptions::default(),
/// );
/// let mut batcher = ContinuousBatcher::new(PagedKvAllocator::new(4, 16));
/// # let _ = (&mut stepper, &mut batcher);
/// ```
pub struct GgmlBatchStep;

impl GgmlBatchStep {
    /// Build a [`SessionBatchStep`] against a ggml-backed
    /// [`EngineModel`]. Sessions opened via this stepper
    /// share the underlying model's weights + the llama.cpp
    /// persistent-context KV pattern — one KV per session,
    /// carried across `poll()` ticks.
    pub fn new(model: Arc<dyn EngineModel>, session_options: SessionOptions) -> SessionBatchStep {
        SessionBatchStep::new(model, session_options)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_llm::{
        engine::LlmEngine,
        mock::MockEngine,
        continuous_batch::{AdmissionOutcome, ContinuousBatcher},
        paged_kv::PagedKvAllocator,
        LoadOptions,
    };

    #[test]
    fn constructor_returns_a_working_stepper() {
        // Use MockEngine as the stand-in EngineModel — the
        // GgmlBatchStep constructor is engine-agnostic (it
        // just wraps SessionBatchStep::new) but this test
        // verifies the compose path is legal.
        let engine: Arc<dyn LlmEngine> = Arc::new(MockEngine::new());
        let model = engine.load(b"nonempty", &LoadOptions::default()).unwrap();
        let arc_model: Arc<dyn EngineModel> = Arc::from(model);
        let mut stepper = GgmlBatchStep::new(arc_model, SessionOptions::default());

        let mut batcher = ContinuousBatcher::new(PagedKvAllocator::new(4, 16));
        let seq = match batcher.admit(2) {
            AdmissionOutcome::Admitted { seq_id } => seq_id,
            other => panic!("admit failed: {other:?}"),
        };
        stepper.register_prompt(seq, "hello");
        let mut ticks = 0;
        while batcher.active_count() > 0 && ticks < 8 {
            let _ = batcher.poll(&mut stepper).unwrap();
            ticks += 1;
        }
        assert_eq!(batcher.active_count(), 0);
        assert!(batcher.stats.total_tokens_sampled > 0);
    }
}
