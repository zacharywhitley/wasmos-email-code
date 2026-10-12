//! Phase 4 — Guest wasm component exporting
//! `tegmentum:cognition-decision@0.1.0#decision`.
//!
//! Wraps a `DecisionModel` from the semantic-core crate and
//! reflects its behavior through the WIT interface.  Every
//! WIT type maps 1:1 to its Rust counterpart; the guest is
//! the boundary at which Rust types cross into the
//! component-model ABI.
//!
//! # Default backend
//!
//! Ships with `MockDecisionModel::uniform()` so the
//! component composes and runs end-to-end without a real
//! inference engine.  A composed pipeline that plugs in a
//! real satisfier (candidate-logits over ggml-webgpu,
//! native head, remote Jev endpoint) replaces
//! [`current_model`] at build time.
//!
//! # Async → sync at the WIT seam
//!
//! WIT functions are sync, the semantic core is async.  The
//! guest uses `pollster::block_on` to drive each call
//! synchronously — safe for the mock (immediate future) and
//! for a future ggml-webgpu satisfier that yields to
//! wasi-io while awaiting a JSPI callback.

// The wasm-target block generates bindings + wires exports.
// On native (`cargo test`) we skip both — the guest is
// build-validated on wasm, unit-tested via the semantic-core
// crate directly.  A native `rlib` build stays available for
// projects that want to embed the projection helpers.

// The `real-backend` feature swaps which of the two worlds
// in `wit/world.wit` we generate bindings for: `decision-guest`
// (mock only, no host imports) versus `decision-guest-llama`
// (imports host:llama-runtime, drives CandidateLogitsStrategy
// through the `session.candidate-logprob` verb).  The
// `native-head` feature stays on the mock world since
// `open_jev` is pure-Rust — no host imports.
#[cfg(all(target_arch = "wasm32", not(feature = "real-backend")))]
#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "decision-guest",
        path: "wit",
        generate_all,
    });
}

#[cfg(all(target_arch = "wasm32", feature = "real-backend"))]
#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "decision-guest-llama",
        path: "wit",
        generate_all,
    });
}

#[cfg(target_arch = "wasm32")]
mod wasm_export {
    use cognition_decision::batch::{DecisionOp, DecisionOutcome};
    #[cfg(all(not(feature = "real-backend"), not(feature = "native-head")))]
    use cognition_decision::strategies::MockDecisionModel;
    #[cfg(feature = "native-head")]
    use cognition_decision::strategies::NativeHeadStrategy;
    use cognition_decision::{
        projections, Calibration as CoreCal, CalibrationMethod as CoreCalMethod,
        Candidate as CoreCandidate, ConfidenceMethod as CoreConfMethod,
        DecisionError as CoreError, DecisionModel, Distribution, Question as CoreQuestion,
        ScoreLevel as CoreRung, State as CoreState,
    };
    use pollster::FutureExt as _;

    use crate::bindings::exports::tegmentum::cognition_decision::decision as wit;

    #[cfg(feature = "real-backend")]
    mod real_backend {
        //! Wire the guest to `host:llama-runtime` via the
        //! `session.candidate-logprob` verb.
        //!
        //! # Model discovery
        //!
        //! Reads `MODEL_PATH` from the wasi environment
        //! (default `/models/llm/model.gguf`), loads the
        //! GGUF bytes through wasi:filesystem, hands them to
        //! `session::load`, and caches the session for the
        //! guest lifetime.  Mirrors the model-discovery
        //! shape `cognition-text-generation-component-llama`
        //! uses.
        //!
        //! # Concurrency
        //!
        //! Guest is single-threaded; the OnceCell holds the
        //! session across calls.  A composed pipeline that
        //! instances the guest per-request gets one session
        //! per instance — matches wasi-p2's
        //! store-per-invocation contract.

        use std::cell::OnceCell;
        use std::fs;
        use std::future::Future;

        use cognition_decision::strategies::{CandidateLogitsStrategy, LogitsSource};
        use cognition_decision::{
            calibration::CalibrationMethod, Calibration, ConfidenceMethod,
            DecisionError as CoreError,
        };

        use crate::bindings::host::llama_runtime::runtime as host;

        const DEFAULT_MODEL_PATH: &str = "/models/llm/model.gguf";
        const MODEL_PATH_ENV: &str = "MODEL_PATH";

        thread_local! {
            /// Lazily-loaded session.  A guest instance that
            /// never dispatches never loads the model.
            static SESSION: OnceCell<Result<host::Session, String>> =
                const { OnceCell::new() };
        }

        fn model_path() -> String {
            std::env::var(MODEL_PATH_ENV)
                .ok()
                .unwrap_or_else(|| DEFAULT_MODEL_PATH.to_owned())
        }

        fn with_session<R>(f: impl FnOnce(&host::Session) -> R) -> Result<R, CoreError> {
            SESSION.with(|cell| {
                let entry = cell.get_or_init(|| {
                    let path = model_path();
                    let bytes = fs::read(&path).map_err(|e| {
                        format!("read {path}: {e}")
                    })?;
                    host::Session::load(&bytes).map_err(|e| runtime_err_to_string(&e))
                });
                match entry {
                    Ok(s) => Ok(f(s)),
                    Err(msg) => {
                        Err(CoreError::backend(format!("llama session load: {msg}")))
                    }
                }
            })
        }

        fn runtime_err_to_string(e: &host::RuntimeError) -> String {
            match e {
                host::RuntimeError::InvalidModel(m) => format!("invalid-model: {m}"),
                host::RuntimeError::InvalidInput(m) => format!("invalid-input: {m}"),
                host::RuntimeError::ExecutionFailed(m) => format!("execution-failed: {m}"),
                host::RuntimeError::Unsupported(m) => format!("unsupported: {m}"),
                host::RuntimeError::InternalError(m) => format!("internal-error: {m}"),
            }
        }

        /// Semantic-core [`LogitsSource`] backed by
        /// `host:llama-runtime/runtime.session#candidate-logprob`.
        pub struct LlamaHostLogitsSource;

        impl LogitsSource for LlamaHostLogitsSource {
            fn candidate_logprob<'a>(
                &'a self,
                context: &'a str,
                candidate: &'a str,
            ) -> impl Future<Output = Result<f64, CoreError>> + Send + 'a {
                async move {
                    with_session(|session| session.candidate_logprob(context, candidate))?
                        .map_err(|e| CoreError::backend(runtime_err_to_string(&e)))
                }
            }
        }

        /// Build the real-backend DecisionModel.
        pub fn build_model()
            -> CandidateLogitsStrategy<LlamaHostLogitsSource>
        {
            // Candidate-logits over a base LLM is Calibration::None
            // by default.  A caller who fitted a temperature
            // wraps with `.with_temperature(t)` at the model
            // manifest layer — not here, since the guest doesn't
            // know the calibration.
            // Candidate-logits over a base LLM advertises
            // `Calibration::None` by default (see
            // strategies/candidate_logits.rs).  A downstream
            // caller who fitted a temperature would wrap this
            // strategy at the model-manifest layer, not here.
            // Referenced items kept in scope so future
            // maintainers see the calibration surface without
            // having to walk into the semantic-core crate.
            let _ = (Calibration::None, CalibrationMethod::None);
            CandidateLogitsStrategy::new(
                LlamaHostLogitsSource,
                "cognition-decision-guest-llama",
                "cognition:decision/candidate-logits-over-llama",
            )
            .with_confidence_method(Some(ConfidenceMethod::TopProbability))
        }
    }

    /// Build-time swap point: return the DecisionModel the
    /// guest exports.
    ///
    /// - Default lane (`decision-guest`): mock uniform backend.
    /// - `native-head` feature (`decision-guest`): Phase-3
    ///   reference native-head via `open_jev::MockNativeHead`;
    ///   pure Rust, no host imports.  Follow-on drop swaps in
    ///   real Qwen + LoRA + head weights while keeping the
    ///   same feature flag.
    /// - `real-backend` feature (`decision-guest-llama`):
    ///   candidate-logits strategy over the host llama runtime.
    #[cfg(all(not(feature = "real-backend"), not(feature = "native-head")))]
    fn current_model() -> impl DecisionModel + Send + Sync + 'static {
        MockDecisionModel::uniform()
    }

    #[cfg(feature = "native-head")]
    fn current_model() -> impl DecisionModel + Send + Sync + 'static {
        // MockNativeHead::uniform gives a uniform distribution
        // over the caller's candidate set — a legitimate
        // reference implementation until real weights land.
        // A downstream test can plug a caller-supplied scorer
        // by wiring `NativeHeadStrategy` at the embedder layer;
        // the guest side stays generic.
        NativeHeadStrategy::new(
            open_jev::MockNativeHead::uniform(),
            "cognition-decision-guest-native-head",
            "cognition:decision/native-head-mock",
        )
    }

    #[cfg(feature = "real-backend")]
    fn current_model() -> impl DecisionModel + Send + Sync + 'static {
        real_backend::build_model()
    }

    struct Component;

    impl wit::Guest for Component {
        fn describe() -> wit::Capabilities {
            capabilities_to_wit(current_model().capabilities())
        }

        fn evaluate(
            s: wit::State,
            q: wit::Question,
        ) -> Result<Vec<wit::DistributionEntry>, wit::Error> {
            let state = state_from_wit(s);
            let question = question_from_wit(q)?;
            let dist = current_model()
                .evaluate(&state, &question)
                .block_on()
                .map_err(err_to_wit)?;
            Ok(distribution_to_wit(dist))
        }

        fn choose(
            s: wit::State,
            q: wit::Question,
        ) -> Result<wit::ChoiceResult, wit::Error> {
            let state = state_from_wit(s);
            let question = question_from_wit(q)?;
            let out = current_model()
                .choose(&state, &question)
                .block_on()
                .map_err(err_to_wit)?;
            Ok(wit::ChoiceResult {
                winner: out.winner,
                distribution: distribution_to_wit(out.distribution),
                confidence: out.confidence,
            })
        }

        fn score(
            s: wit::State,
            instructions: String,
            rungs: Vec<wit::ScoreLevel>,
        ) -> Result<wit::ScoreResult, wit::Error> {
            let state = state_from_wit(s);
            let core_rungs: Vec<CoreRung> = rungs
                .into_iter()
                .map(|r| CoreRung::new(r.id, r.description))
                .collect();
            let out = current_model()
                .score(&state, &instructions, &core_rungs)
                .block_on()
                .map_err(err_to_wit)?;
            Ok(wit::ScoreResult {
                expected_value: out.expected_value,
                distribution: distribution_to_wit(out.distribution),
                confidence: out.confidence,
            })
        }

        fn judge(
            s: wit::State,
            proposition: String,
        ) -> Result<wit::JudgeResult, wit::Error> {
            let state = state_from_wit(s);
            let out = current_model()
                .judge(&state, &proposition)
                .block_on()
                .map_err(err_to_wit)?;
            Ok(wit::JudgeResult {
                p_true: out.p_true,
                distribution: distribution_to_wit(out.distribution),
                confidence: out.confidence,
            })
        }

        fn decide(
            s: wit::State,
            specs: Vec<wit::DecisionSpec>,
        ) -> Result<Vec<wit::DecisionEntry>, wit::Error> {
            let state = state_from_wit(s);
            let model = current_model();
            let method = model.capabilities().confidence_method;
            let mut out = Vec::with_capacity(specs.len());
            for spec in specs {
                let op = decision_op_from_wit(spec.op)?;
                let q = op.to_question().map_err(err_to_wit)?;
                let dist = model.evaluate(&state, &q).block_on().map_err(err_to_wit)?;
                let outcome = match op {
                    DecisionOp::Choose(_) => {
                        DecisionOutcome::Choose(projections::project_choose(dist, method))
                    }
                    DecisionOp::Score { .. } => {
                        DecisionOutcome::Score(projections::project_score(dist, method))
                    }
                    DecisionOp::Judge { .. } => DecisionOutcome::Judge(
                        projections::project_judge(dist, method).map_err(err_to_wit)?,
                    ),
                    DecisionOp::Evaluate(_) => DecisionOutcome::Evaluate(dist),
                };
                out.push(wit::DecisionEntry {
                    key: spec.key,
                    outcome: outcome_to_wit(outcome),
                });
            }
            Ok(out)
        }
    }

    fn state_from_wit(s: wit::State) -> CoreState {
        match s {
            wit::State::Text(t) => CoreState::Text(t),
            wit::State::Texts(ts) => CoreState::Texts(ts),
            wit::State::Json(j) => CoreState::Json(j),
            wit::State::Bytes(b) => CoreState::Bytes(b),
        }
    }

    fn candidate_from_wit(c: wit::Candidate) -> CoreCandidate {
        match c.description {
            Some(d) => CoreCandidate::with_description(c.id, d),
            None => CoreCandidate::new(c.id),
        }
    }

    fn question_from_wit(q: wit::Question) -> Result<CoreQuestion, wit::Error> {
        let candidates: Vec<CoreCandidate> =
            q.candidates.into_iter().map(candidate_from_wit).collect();
        CoreQuestion::new(q.instructions, candidates).map_err(err_to_wit)
    }

    fn decision_op_from_wit(op: wit::DecisionOp) -> Result<DecisionOp, wit::Error> {
        Ok(match op {
            wit::DecisionOp::Choose(q) => DecisionOp::Choose(question_from_wit(q)?),
            wit::DecisionOp::Score((instructions, rungs)) => DecisionOp::Score {
                instructions,
                rungs: rungs
                    .into_iter()
                    .map(|r| CoreRung::new(r.id, r.description))
                    .collect(),
            },
            wit::DecisionOp::Judge(prop) => DecisionOp::Judge { proposition: prop },
            wit::DecisionOp::Evaluate(q) => DecisionOp::Evaluate(question_from_wit(q)?),
        })
    }

    fn distribution_to_wit(dist: Distribution) -> Vec<wit::DistributionEntry> {
        dist.iter()
            .map(|(id, p)| wit::DistributionEntry {
                id: id.to_owned(),
                probability: p,
            })
            .collect()
    }

    fn outcome_to_wit(out: DecisionOutcome) -> wit::DecisionOutcome {
        match out {
            DecisionOutcome::Choose(c) => wit::DecisionOutcome::Choose(wit::ChoiceResult {
                winner: c.winner,
                distribution: distribution_to_wit(c.distribution),
                confidence: c.confidence,
            }),
            DecisionOutcome::Score(s) => wit::DecisionOutcome::Score(wit::ScoreResult {
                expected_value: s.expected_value,
                distribution: distribution_to_wit(s.distribution),
                confidence: s.confidence,
            }),
            DecisionOutcome::Judge(j) => wit::DecisionOutcome::Judge(wit::JudgeResult {
                p_true: j.p_true,
                distribution: distribution_to_wit(j.distribution),
                confidence: j.confidence,
            }),
            DecisionOutcome::Evaluate(d) => {
                wit::DecisionOutcome::Evaluate(distribution_to_wit(d))
            }
        }
    }

    fn capabilities_to_wit(c: cognition_decision::Capabilities) -> wit::Capabilities {
        wit::Capabilities {
            id: c.id,
            name: c.name,
            max_candidates: c.max_candidates.min(u32::MAX as usize) as u32,
            supports_judge_native: c.supports_judge_native,
            calibration: match c.calibration {
                CoreCal::None => wit::Calibration::None,
                CoreCal::Temperature { t } => wit::Calibration::Temperature(t),
                CoreCal::Platt { a, b } => wit::Calibration::Platt((a, b)),
                CoreCal::Isotonic => wit::Calibration::Isotonic,
                CoreCal::ModelNative => wit::Calibration::ModelNative,
            },
            calibration_method: match c.calibration_method {
                CoreCalMethod::None => wit::CalibrationMethod::None,
                CoreCalMethod::Temperature => wit::CalibrationMethod::Temperature,
                CoreCalMethod::Platt => wit::CalibrationMethod::Platt,
                CoreCalMethod::Isotonic => wit::CalibrationMethod::Isotonic,
                CoreCalMethod::ModelNative => wit::CalibrationMethod::ModelNative,
            },
            confidence_method: c.confidence_method.map(|m| match m {
                CoreConfMethod::TopProbability => wit::ConfidenceMethod::TopProbability,
                CoreConfMethod::Margin => wit::ConfidenceMethod::Margin,
                CoreConfMethod::Entropy => wit::ConfidenceMethod::Entropy,
                CoreConfMethod::ModelNative => wit::ConfidenceMethod::ModelNative,
            }),
        }
    }

    fn err_to_wit(e: CoreError) -> wit::Error {
        match e {
            CoreError::InvalidQuestion(m) => wit::Error::InvalidQuestion(m),
            CoreError::InvalidCandidates(m) => wit::Error::InvalidCandidates(m),
            CoreError::TooManyCandidates { got, max } => wit::Error::TooManyCandidates((
                got.min(u32::MAX as usize) as u32,
                max.min(u32::MAX as usize) as u32,
            )),
            CoreError::InvalidScale(m) => wit::Error::InvalidScale(m),
            CoreError::InvalidDistribution(m) => wit::Error::InvalidDistribution(m),
            CoreError::CalibrationFailed(m) => wit::Error::CalibrationFailed(m),
            CoreError::Backend(m) => wit::Error::Backend(m),
            CoreError::Timeout => wit::Error::Timeout,
            CoreError::Cancelled => wit::Error::Cancelled,
        }
    }

    #[cfg(target_family = "wasm")]
    crate::bindings::export!(Component with_types_in crate::bindings);
}
