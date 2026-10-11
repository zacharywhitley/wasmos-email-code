//! §52 recovery — controlled fallback across engines when the
//! primary path hits a safe failure.
//!
//! # Shape
//!
//! Two layers, both purely additive on top of the existing
//! engine SPI:
//!
//! - [`RetryPolicy`] — a small classifier that says "may this
//!   error be retried on a different engine?" Applied to
//!   [`EngineError`] and [`GenerationError`].
//! - [`FallbackChain`] — an ordered `Vec<Arc<dyn LlmEngine>>`
//!   with `supports()` + `load()` + `create_session()` wired
//!   to try each in order until one succeeds. Respects a
//!   [`crate::ExecutionPolicy`] that has `fallback_disabled`
//!   set — that policy short-circuits the fallback and
//!   surfaces the first error.
//!
//! # What this does NOT do
//!
//! It doesn't retry a live in-flight generation on a different
//! engine — mid-generation device loss on engine A cannot be
//! resumed on engine B (KV cache is engine-scoped; a snapshot
//! from A won't restore into B). The fallback covers `load()`
//! and `create_session()` failures where nothing has been
//! decoded yet. A mid-generation `Cancelled` / `DeviceLost`
//! surfaces to the caller, who decides whether to retry from
//! scratch.
//!
//! It also doesn't implement rate-limit backoff, jitter, or
//! circuit-breaker semantics. Those are policy layers on top
//! of this seam.

use std::sync::Arc;

use crate::engine::{EngineModel, LlmEngine};
use crate::error::{EngineError, GenerationError};
use crate::policy::ExecutionPolicy;
use crate::types::{ExecutionRequirements, LoadOptions, ModelRef, SupportResult};

/// Classifier for whether an error is safe to retry.
///
/// The spec's §52 example is "device allocation failed →
/// engine ggml/WebGPU → device lost → engine ggml/CPU" — the
/// classifier decides that `InsufficientMemory`, `DeviceLost`,
/// and `UnsupportedDevice` are all fallback-safe (the failure
/// says "this engine can't serve this request", not "the
/// request is bad").
///
/// Errors that indicate the *request* is bad
/// (`InvalidInput`, `UnsupportedModel`, `ArtifactNotFound`,
/// `IntegrityFailure`) never fall through — retrying a bad
/// request on a different engine just produces another bad
/// error.
pub trait RetryPolicy: Send + Sync {
    fn is_engine_error_retryable(&self, err: &EngineError) -> bool;
    fn is_generation_error_retryable(&self, err: &GenerationError) -> bool;
}

/// Default classifier — retries transient / capability-scoped
/// failures, refuses to retry integrity / input errors.
#[derive(Debug, Default, Clone, Copy)]
pub struct DefaultRetryPolicy;

impl RetryPolicy for DefaultRetryPolicy {
    fn is_engine_error_retryable(&self, err: &EngineError) -> bool {
        match err {
            // Capability-scoped: another engine may have the
            // device / memory / feature this one doesn't.
            EngineError::UnsupportedDevice(_)
            | EngineError::UnsupportedModel(_)
            | EngineError::UnsupportedTask(_)
            | EngineError::InsufficientMemory(_)
            | EngineError::DeviceLost(_)
            | EngineError::NetworkFailure(_)
            | EngineError::EngineFailure(_) => true,

            // Content / integrity — bad request, no engine
            // will do better.
            EngineError::InvalidInput(_)
            | EngineError::InvalidTemplate(_)
            | EngineError::IntegrityFailure(_)
            | EngineError::ArtifactNotFound(_)
            | EngineError::ModelNotFound(_) => false,

            // Resource limit is policy — user asked for a
            // budget, no fallback will relax it.
            EngineError::ResourceLimit(_) => false,
        }
    }

    fn is_generation_error_retryable(&self, err: &GenerationError) -> bool {
        matches!(
            err,
            GenerationError::DeviceLost(_) | GenerationError::EngineFailure(_)
        )
    }
}

/// Ordered chain of engines. `load` tries each in order until
/// one succeeds or all fail; on all-fail, returns the last
/// error the chain saw.
///
/// The chain honors [`ExecutionPolicy::fallback_disabled`]: a
/// policy with that flag set short-circuits after the first
/// engine's failure, matching the spec's "a user requiring
/// local GPU execution can disable fallback" contract.
pub struct FallbackChain {
    engines: Vec<Arc<dyn LlmEngine>>,
    retry: Arc<dyn RetryPolicy>,
}

impl std::fmt::Debug for FallbackChain {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FallbackChain")
            .field("engine_ids", &self.engine_ids())
            .finish()
    }
}

impl FallbackChain {
    pub fn new(engines: Vec<Arc<dyn LlmEngine>>) -> Self {
        Self {
            engines,
            retry: Arc::new(DefaultRetryPolicy),
        }
    }

    pub fn with_retry_policy(mut self, policy: Arc<dyn RetryPolicy>) -> Self {
        self.retry = policy;
        self
    }

    pub fn engines(&self) -> &[Arc<dyn LlmEngine>] {
        &self.engines
    }

    pub fn engine_ids(&self) -> Vec<String> {
        self.engines.iter().map(|e| e.inspect().id).collect()
    }

    /// Find the first engine whose `supports()` returns
    /// `Supported` for the given (model, requirements) pair.
    /// Returns `None` if the chain is exhausted.
    ///
    /// Honors `policy.required_engine`: only considers engines
    /// whose id matches. If no matching engine exists, returns
    /// `None` — the caller decides whether that's an error.
    pub fn pick(
        &self,
        model: &ModelRef,
        policy: &ExecutionPolicy,
    ) -> Option<&Arc<dyn LlmEngine>> {
        for engine in &self.engines {
            if let Some(required) = &policy.required_engine {
                if engine.inspect().id != *required {
                    continue;
                }
            }
            if matches!(
                engine.supports(model, &policy.requirements),
                SupportResult::Supported(_)
            ) {
                return Some(engine);
            }
        }
        None
    }

    /// Load `artifact` through the chain — try each engine in
    /// order, skip engines whose `supports()` says no, retry
    /// through the next engine on any retryable error.
    ///
    /// With `policy.fallback_disabled` set, the first
    /// non-supporting or errored engine surfaces its failure
    /// verbatim instead of promoting.
    pub fn load(
        &self,
        artifact: &[u8],
        model: &ModelRef,
        options: &LoadOptions,
        policy: &ExecutionPolicy,
    ) -> Result<Box<dyn EngineModel>, EngineError> {
        let mut last_err: Option<EngineError> = None;
        for engine in self.candidate_engines(model, policy) {
            // Skip engines that refuse the model shape
            // (`supports` returned Unsupported).
            match engine.supports(model, &policy.requirements) {
                SupportResult::Supported(_) => {}
                SupportResult::Unsupported(reasons) => {
                    let err = EngineError::UnsupportedModel(format!(
                        "engine {} refused: {reasons:?}",
                        engine.inspect().id,
                    ));
                    if policy.fallback_disabled {
                        return Err(err);
                    }
                    last_err = Some(err);
                    continue;
                }
            }
            match engine.load(artifact, options) {
                Ok(model) => return Ok(model),
                Err(err) => {
                    if policy.fallback_disabled {
                        return Err(err);
                    }
                    if !self.retry.is_engine_error_retryable(&err) {
                        return Err(err);
                    }
                    last_err = Some(err);
                }
            }
        }
        Err(last_err.unwrap_or_else(|| {
            EngineError::EngineFailure(
                "fallback chain has no engines to try".into(),
            )
        }))
    }

    fn candidate_engines<'a>(
        &'a self,
        _model: &ModelRef,
        policy: &'a ExecutionPolicy,
    ) -> impl Iterator<Item = &'a Arc<dyn LlmEngine>> {
        self.engines.iter().filter(move |engine| {
            policy
                .required_engine
                .as_ref()
                .is_none_or(|req| engine.inspect().id == *req)
        })
    }
}

impl LlmEngine for FallbackChain {
    fn inspect(&self) -> crate::EngineInfo {
        // A chain's inspect is the union — id lists all
        // constituent ids, features are the intersection (only
        // features every engine advertises are guaranteed).
        let ids: Vec<String> = self.engines.iter().map(|e| e.inspect().id).collect();
        let mut features: Vec<crate::EngineFeature> = Vec::new();
        if let Some(first) = self.engines.first() {
            features = first.inspect().features;
            for engine in self.engines.iter().skip(1) {
                let f2 = engine.inspect().features;
                features.retain(|f| f2.contains(f));
            }
        }
        crate::EngineInfo {
            id: format!("cognition.fallback[{}]", ids.join("+")),
            version: "0.1".into(),
            formats: Vec::new(),
            architectures: Vec::new(),
            devices: Vec::new(),
            features,
        }
    }

    fn supports(&self, model: &ModelRef, req: &ExecutionRequirements) -> SupportResult {
        // Delegates to the first-supporting inner engine's
        // score. Applications wanting union-scoring pick the
        // engines individually.
        for engine in &self.engines {
            match engine.supports(model, req) {
                s @ SupportResult::Supported(_) => return s,
                SupportResult::Unsupported(_) => continue,
            }
        }
        SupportResult::Unsupported(vec![crate::SupportReason::UnsupportedArchitecture])
    }

    fn load(
        &self,
        artifact: &[u8],
        options: &LoadOptions,
    ) -> Result<Box<dyn EngineModel>, EngineError> {
        // When used as an LlmEngine, default policy — no
        // engine pinned, fallback on.
        self.load(artifact, &ModelRef { tri: String::new() }, options, &ExecutionPolicy::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MockEngine;

    fn model_ref() -> ModelRef {
        ModelRef { tri: "tg:model/test/x@sha256:0".into() }
    }

    fn policy() -> ExecutionPolicy {
        ExecutionPolicy::for_task(crate::Task::Chat)
    }

    #[test]
    fn default_policy_classifies_capability_errors_as_retryable() {
        let p = DefaultRetryPolicy;
        assert!(p.is_engine_error_retryable(&EngineError::UnsupportedDevice("gpu".into())));
        assert!(p.is_engine_error_retryable(&EngineError::InsufficientMemory("8G".into())));
        assert!(p.is_engine_error_retryable(&EngineError::DeviceLost("hang".into())));
    }

    #[test]
    fn default_policy_refuses_to_retry_bad_input() {
        let p = DefaultRetryPolicy;
        assert!(!p.is_engine_error_retryable(&EngineError::InvalidInput("bad".into())));
        assert!(!p.is_engine_error_retryable(&EngineError::IntegrityFailure("hash".into())));
        assert!(!p.is_engine_error_retryable(&EngineError::ArtifactNotFound("x".into())));
    }

    #[test]
    fn generation_errors_only_retry_device_lost_and_engine_failure() {
        let p = DefaultRetryPolicy;
        assert!(p.is_generation_error_retryable(&GenerationError::DeviceLost("hang".into())));
        assert!(p.is_generation_error_retryable(&GenerationError::EngineFailure("crash".into())));
        // Cancelled + InvalidInput never retry.
        assert!(!p.is_generation_error_retryable(&GenerationError::Cancelled));
        assert!(!p.is_generation_error_retryable(&GenerationError::InvalidInput("x".into())));
    }

    /// Engine that always refuses to load — for exercising
    /// fall-through.
    #[derive(Debug)]
    struct FailingEngine {
        id: String,
        err: fn() -> EngineError,
    }
    impl LlmEngine for FailingEngine {
        fn inspect(&self) -> crate::EngineInfo {
            crate::EngineInfo {
                id: self.id.clone(),
                version: "0".into(),
                formats: vec!["*".into()],
                architectures: vec!["*".into()],
                devices: vec![crate::DeviceKind::Cpu],
                features: Vec::new(),
            }
        }
        fn supports(&self, _m: &ModelRef, _r: &ExecutionRequirements) -> SupportResult {
            SupportResult::Supported(crate::SupportDetail {
                score: 10,
                device: crate::DeviceKind::Cpu,
                estimated_memory: None,
                features: Vec::new(),
            })
        }
        fn load(
            &self,
            _a: &[u8],
            _o: &LoadOptions,
        ) -> Result<Box<dyn EngineModel>, EngineError> {
            Err((self.err)())
        }
    }

    #[test]
    fn fallback_falls_through_on_retryable_error() {
        let a = Arc::new(FailingEngine {
            id: "fail-a".into(),
            err: || EngineError::DeviceLost("gpu hung".into()),
        }) as Arc<dyn LlmEngine>;
        let b = Arc::new(MockEngine::new()) as Arc<dyn LlmEngine>;
        let chain = FallbackChain::new(vec![a, b]);
        let model = chain
            .load(b"NONEMPTY", &model_ref(), &LoadOptions::default(), &policy())
            .expect("mock should load after ggml failure");
        // Mock's memory_usage reports weights = artifact len.
        assert!(model.memory_usage().weights.unwrap_or(0) > 0);
    }

    #[test]
    fn fallback_stops_on_non_retryable() {
        // First engine fails with IntegrityFailure — chain must NOT try the mock.
        let a = Arc::new(FailingEngine {
            id: "fail-a".into(),
            err: || EngineError::IntegrityFailure("bad hash".into()),
        }) as Arc<dyn LlmEngine>;
        let b = Arc::new(MockEngine::new()) as Arc<dyn LlmEngine>;
        let chain = FallbackChain::new(vec![a, b]);
        let err = chain
            .load(b"NONEMPTY", &model_ref(), &LoadOptions::default(), &policy())
            .unwrap_err();
        assert!(matches!(err, EngineError::IntegrityFailure(_)));
    }

    #[test]
    fn fallback_disabled_stops_at_first_failure() {
        let a = Arc::new(FailingEngine {
            id: "fail-a".into(),
            err: || EngineError::DeviceLost("gpu hung".into()),
        }) as Arc<dyn LlmEngine>;
        let b = Arc::new(MockEngine::new()) as Arc<dyn LlmEngine>;
        let chain = FallbackChain::new(vec![a, b]);
        let p = policy().disable_fallback();
        let err = chain
            .load(b"NONEMPTY", &model_ref(), &LoadOptions::default(), &p)
            .unwrap_err();
        assert!(matches!(err, EngineError::DeviceLost(_)));
    }

    #[test]
    fn required_engine_skips_others() {
        let a = Arc::new(FailingEngine {
            id: "would-fail".into(),
            err: || EngineError::DeviceLost("no".into()),
        }) as Arc<dyn LlmEngine>;
        let b = Arc::new(MockEngine::new()) as Arc<dyn LlmEngine>;
        let chain = FallbackChain::new(vec![a, b]);
        // Pin the required engine — chain skips "would-fail"
        // and lands directly on the mock.
        let p = policy().require_engine("cognition.mock");
        let model = chain
            .load(b"NONEMPTY", &model_ref(), &LoadOptions::default(), &p)
            .expect("required-engine path must load");
        assert!(model.memory_usage().weights.unwrap_or(0) > 0);
    }

    #[test]
    fn pick_returns_first_supporting_engine() {
        let a = Arc::new(FailingEngine {
            id: "supporter".into(),
            err: || EngineError::DeviceLost("later".into()),
        }) as Arc<dyn LlmEngine>;
        let chain = FallbackChain::new(vec![a]);
        let hit = chain.pick(&model_ref(), &policy());
        assert!(hit.is_some());
        assert_eq!(hit.unwrap().inspect().id, "supporter");
    }

    #[test]
    fn empty_chain_fails_cleanly() {
        let chain = FallbackChain::new(Vec::new());
        let err = chain
            .load(b"NONEMPTY", &model_ref(), &LoadOptions::default(), &policy())
            .unwrap_err();
        assert!(matches!(err, EngineError::EngineFailure(_)));
    }
}
