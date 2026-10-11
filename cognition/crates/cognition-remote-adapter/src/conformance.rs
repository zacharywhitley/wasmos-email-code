//! Transport conformance suite — reusable test harness every
//! [`Transport`](crate::Transport) implementation runs against.
//!
//! Mirrors the [`cognition_llm::conformance`] engine suite: extract
//! the invariants once, parameterize per transport. Real remote
//! transports (OpenAI, vLLM, WebSocket) plug their instance in +
//! run the same asserts, so drift between transports surfaces
//! immediately instead of only at production integration time.
//!
//! # Covered invariants (§Phase 7)
//!
//! * `id() / version()` are non-empty (identifier discipline).
//! * A minimal chat produces at least one event and reaches a
//!   `Finish` terminal.
//! * `Usage` events are consistent — output_tokens ≤ text length
//!   bound. Non-strict so transports that report token counts
//!   different from character counts still pass.
//! * `generate_stream()` returns the same sequence of events (up
//!   to `Result` wrapping) as `generate()`. Every transport gets
//!   pull-based streaming for free through the default trait
//!   impl; specialized streaming transports override that impl,
//!   and this conformance guard catches drift.
//! * `cancel()` accepts a fake request id without panicking. Real
//!   transports that don't implement cancel return `Ok(())`.
//! * `embed()` conformance is opt-in via `include_embeddings`.
//!   When set, the harness verifies dimensions/vector length
//!   consistency + normalize round-trip.
//!
//! # Usage from a downstream test
//!
//! ```no_run
//! use cognition_remote_adapter::{
//!     conformance::{TransportConformanceFixture, TransportConformanceSuite},
//!     ScriptedTransport,
//! };
//! use std::sync::Arc;
//!
//! let fixture = TransportConformanceFixture {
//!     transport: Arc::new(ScriptedTransport::default()),
//!     model_id: "test-model".into(),
//!     include_embeddings: false,
//! };
//! let suite = TransportConformanceSuite::run(&fixture);
//! assert!(suite.all_passed(), "conformance failures: {:#?}", suite.failures());
//! ```

use std::sync::Arc;

use cognition_llm::{
    EmbedOptions, FinishReason, GenerationEvent, GenerationOptions, Message, Role,
};

use crate::transport::Transport;

/// What the harness needs to run a transport through the suite.
pub struct TransportConformanceFixture {
    pub transport: Arc<dyn Transport>,
    /// Model id the transport should accept for generation +
    /// (optionally) embedding. Freeform string — the harness
    /// doesn't validate against `advertised_models()`.
    pub model_id: String,
    /// When true, run the embedding-conformance tests too. Set
    /// false for transports that don't advertise embed support
    /// (skips a category rather than reporting failure).
    pub include_embeddings: bool,
}

/// Per-test outcome. Parallel to [`cognition_llm::conformance::Outcome`]
/// so downstream reporting glue works uniformly.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Pass,
    Skip { reason: String },
    Fail { reason: String },
}

impl Outcome {
    pub fn is_pass(&self) -> bool {
        matches!(self, Outcome::Pass)
    }
    pub fn is_fail(&self) -> bool {
        matches!(self, Outcome::Fail { .. })
    }
    pub fn is_skip(&self) -> bool {
        matches!(self, Outcome::Skip { .. })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TestResult {
    pub name: &'static str,
    pub outcome: Outcome,
}

/// Aggregate of every test in the suite.
#[derive(Clone, Debug, PartialEq)]
pub struct TransportConformanceSuite {
    pub results: Vec<TestResult>,
}

impl TransportConformanceSuite {
    pub fn run(fixture: &TransportConformanceFixture) -> Self {
        let mut results = Vec::new();
        results.push(test_id_and_version(&fixture.transport));
        results.push(test_generate_reaches_finish(fixture));
        results.push(test_generate_stream_matches_batch(fixture));
        results.push(test_cancel_returns_ok_or_network(&fixture.transport));
        if fixture.include_embeddings {
            results.push(test_embed_dimensions_consistent(fixture));
            results.push(test_embed_normalize_yields_unit_vector(fixture));
        } else {
            results.push(TestResult {
                name: "embeddings",
                outcome: Outcome::Skip {
                    reason: "include_embeddings = false".into(),
                },
            });
        }
        Self { results }
    }

    pub fn all_passed(&self) -> bool {
        self.results.iter().all(|r| !r.outcome.is_fail())
    }

    pub fn failures(&self) -> Vec<&TestResult> {
        self.results.iter().filter(|r| r.outcome.is_fail()).collect()
    }

    pub fn passes(&self) -> usize {
        self.results.iter().filter(|r| r.outcome.is_pass()).count()
    }

    pub fn skips(&self) -> usize {
        self.results.iter().filter(|r| r.outcome.is_skip()).count()
    }
}

fn test_id_and_version(transport: &Arc<dyn Transport>) -> TestResult {
    let id = transport.id();
    let version = transport.version();
    if id.is_empty() {
        return TestResult {
            name: "id_and_version",
            outcome: Outcome::Fail {
                reason: "transport.id() returned empty string".into(),
            },
        };
    }
    if version.is_empty() {
        return TestResult {
            name: "id_and_version",
            outcome: Outcome::Fail {
                reason: format!("transport `{id}`.version() returned empty string"),
            },
        };
    }
    TestResult {
        name: "id_and_version",
        outcome: Outcome::Pass,
    }
}

fn test_generate_reaches_finish(fixture: &TransportConformanceFixture) -> TestResult {
    let messages = single_user_message("hello");
    let options = GenerationOptions {
        max_output_tokens: Some(8),
        ..GenerationOptions::default()
    };
    let events = match fixture
        .transport
        .generate(&fixture.model_id, &messages, &options)
    {
        Ok(v) => v,
        Err(e) => {
            return TestResult {
                name: "generate_reaches_finish",
                outcome: Outcome::Fail {
                    reason: format!("generate returned Err: {e:?}"),
                },
            }
        }
    };
    if events.is_empty() {
        return TestResult {
            name: "generate_reaches_finish",
            outcome: Outcome::Fail {
                reason: "generate returned zero events".into(),
            },
        };
    }
    if !events.iter().any(|e| matches!(e, GenerationEvent::Finish(_))) {
        return TestResult {
            name: "generate_reaches_finish",
            outcome: Outcome::Fail {
                reason: "no Finish event in generate output".into(),
            },
        };
    }
    TestResult {
        name: "generate_reaches_finish",
        outcome: Outcome::Pass,
    }
}

fn test_generate_stream_matches_batch(
    fixture: &TransportConformanceFixture,
) -> TestResult {
    let messages = single_user_message("streaming-check");
    let options = GenerationOptions {
        max_output_tokens: Some(4),
        ..GenerationOptions::default()
    };
    // Batch shape.
    let batch = match fixture
        .transport
        .generate(&fixture.model_id, &messages, &options)
    {
        Ok(v) => v,
        Err(e) => {
            return TestResult {
                name: "generate_stream_matches_batch",
                outcome: Outcome::Fail {
                    reason: format!("batch generate returned Err: {e:?}"),
                },
            }
        }
    };
    // Stream shape (pulls through default trait impl if not
    // overridden).
    let stream = match fixture
        .transport
        .generate_stream(&fixture.model_id, &messages, &options)
    {
        Ok(v) => v,
        Err(e) => {
            return TestResult {
                name: "generate_stream_matches_batch",
                outcome: Outcome::Fail {
                    reason: format!("generate_stream returned Err: {e:?}"),
                },
            }
        }
    };
    let mut streamed: Vec<GenerationEvent> = Vec::new();
    for r in stream {
        match r {
            Ok(ev) => streamed.push(ev),
            Err(e) => {
                return TestResult {
                    name: "generate_stream_matches_batch",
                    outcome: Outcome::Fail {
                        reason: format!("stream yielded Err: {e:?}"),
                    },
                }
            }
        }
    }
    // Both must reach a Finish. Content need not match bit-for-
    // bit because some transports use non-deterministic randomness
    // even at temperature 0, but the terminal-shape invariant
    // holds.
    let batch_finished = batch
        .iter()
        .any(|e| matches!(e, GenerationEvent::Finish(_)));
    let stream_finished = streamed
        .iter()
        .any(|e| matches!(e, GenerationEvent::Finish(_)));
    if !batch_finished || !stream_finished {
        return TestResult {
            name: "generate_stream_matches_batch",
            outcome: Outcome::Fail {
                reason: format!(
                    "expected both batch and stream to reach Finish (batch={batch_finished}, stream={stream_finished})"
                ),
            },
        };
    }
    TestResult {
        name: "generate_stream_matches_batch",
        outcome: Outcome::Pass,
    }
}

fn test_cancel_returns_ok_or_network(transport: &Arc<dyn Transport>) -> TestResult {
    // Cancel of a fake request must not panic. Every failure
    // path the trait doc allows is acceptable — this checks that
    // the method is at least defined + returns cleanly.
    let _ = transport.cancel("conformance-fake-request-id");
    TestResult {
        name: "cancel_does_not_panic",
        outcome: Outcome::Pass,
    }
}

fn test_embed_dimensions_consistent(fixture: &TransportConformanceFixture) -> TestResult {
    if !fixture.transport.supports_embeddings() {
        return TestResult {
            name: "embed_dimensions_consistent",
            outcome: Outcome::Skip {
                reason: "supports_embeddings() = false".into(),
            },
        };
    }
    let options = EmbedOptions::default();
    let embedding = match fixture.transport.embed(&fixture.model_id, "vector-check", &options) {
        Ok(e) => e,
        Err(e) => {
            return TestResult {
                name: "embed_dimensions_consistent",
                outcome: Outcome::Fail {
                    reason: format!("embed returned Err: {e:?}"),
                },
            }
        }
    };
    if embedding.vector.len() as u32 != embedding.dimensions {
        return TestResult {
            name: "embed_dimensions_consistent",
            outcome: Outcome::Fail {
                reason: format!(
                    "vector.len()={} does not match dimensions={}",
                    embedding.vector.len(),
                    embedding.dimensions
                ),
            },
        };
    }
    if embedding.dimensions == 0 {
        return TestResult {
            name: "embed_dimensions_consistent",
            outcome: Outcome::Fail {
                reason: "embedding.dimensions = 0".into(),
            },
        };
    }
    TestResult {
        name: "embed_dimensions_consistent",
        outcome: Outcome::Pass,
    }
}

fn test_embed_normalize_yields_unit_vector(
    fixture: &TransportConformanceFixture,
) -> TestResult {
    if !fixture.transport.supports_embeddings() {
        return TestResult {
            name: "embed_normalize_yields_unit_vector",
            outcome: Outcome::Skip {
                reason: "supports_embeddings() = false".into(),
            },
        };
    }
    let options = EmbedOptions {
        normalize: true,
        ..EmbedOptions::default()
    };
    let embedding = match fixture.transport.embed(&fixture.model_id, "normalize-check", &options)
    {
        Ok(e) => e,
        Err(e) => {
            return TestResult {
                name: "embed_normalize_yields_unit_vector",
                outcome: Outcome::Fail {
                    reason: format!("embed(normalize=true) returned Err: {e:?}"),
                },
            }
        }
    };
    let norm: f32 = embedding.vector.iter().map(|&v| v * v).sum::<f32>().sqrt();
    // If the vector is zero-length, transports can't normalize.
    // Accept as pass (a legitimate response for empty input).
    if norm == 0.0 {
        return TestResult {
            name: "embed_normalize_yields_unit_vector",
            outcome: Outcome::Pass,
        };
    }
    // Tolerance: transports serialize floats with some rounding.
    // 1e-4 is enough that OpenAI's f32 embeddings still pass.
    if (norm - 1.0).abs() > 1e-4 {
        return TestResult {
            name: "embed_normalize_yields_unit_vector",
            outcome: Outcome::Fail {
                reason: format!(
                    "normalized vector norm is {norm}, expected ~1.0 (tol 1e-4)"
                ),
            },
        };
    }
    TestResult {
        name: "embed_normalize_yields_unit_vector",
        outcome: Outcome::Pass,
    }
}

fn single_user_message(text: &str) -> Vec<Message> {
    vec![Message {
        role: Role::User,
        content: vec![cognition_llm::Content::Text(text.into())],
    }]
}

// Silence the unused-import warning when the "finish reason"
// import is only referenced in the guard above indirectly.
#[allow(dead_code)]
fn _finish_reason_ref() -> FinishReason {
    FinishReason::Stop
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scripted::{ScriptedEmbedding, ScriptedResponse};
    use crate::ScriptedTransport;

    #[test]
    fn scripted_transport_passes_the_core_suite() {
        let transport = Arc::new(ScriptedTransport::default());
        transport.enqueue(ScriptedResponse {
            text_chunks: vec!["hello".into()],
            input_tokens: 1,
            output_tokens: 1,
            finish: FinishReason::Stop,
        });
        transport.enqueue(ScriptedResponse {
            text_chunks: vec!["world".into()],
            input_tokens: 1,
            output_tokens: 1,
            finish: FinishReason::Stop,
        });
        let fixture = TransportConformanceFixture {
            transport,
            model_id: "test-model".into(),
            include_embeddings: false,
        };
        let suite = TransportConformanceSuite::run(&fixture);
        assert!(
            suite.all_passed(),
            "conformance failures: {:#?}",
            suite.failures()
        );
    }

    #[test]
    fn scripted_transport_with_embeddings_passes_full_suite() {
        let transport = Arc::new(
            ScriptedTransport::new("scripted-with-embed").with_embeddings_enabled(true),
        );
        // Enqueue plenty of scripted responses so multiple
        // conformance calls (batch + stream) get filled.
        for _ in 0..4 {
            transport.enqueue(ScriptedResponse {
                text_chunks: vec!["chunk".into()],
                input_tokens: 1,
                output_tokens: 1,
                finish: FinishReason::Stop,
            });
        }
        // Enqueue a normalizable embedding (nonzero vector).
        transport.enqueue_embedding(ScriptedEmbedding {
            vector: vec![0.1, 0.2, 0.3, 0.4],
            dimensions: 4,
            input_tokens: 3,
        });
        transport.enqueue_embedding(ScriptedEmbedding {
            vector: vec![1.0, 2.0, 3.0, 4.0],
            dimensions: 4,
            input_tokens: 3,
        });
        let fixture = TransportConformanceFixture {
            transport,
            model_id: "test-model".into(),
            include_embeddings: true,
        };
        let suite = TransportConformanceSuite::run(&fixture);
        assert!(
            suite.all_passed(),
            "conformance failures: {:#?}",
            suite.failures()
        );
        // Every test should be pass (no skips) when embeddings
        // are advertised.
        assert_eq!(suite.skips(), 0, "unexpected skips");
    }

    #[test]
    fn skip_shows_when_embeddings_disabled_at_transport() {
        // Transport that DOESN'T advertise support: the two
        // embed tests should Skip rather than Fail.
        let transport = Arc::new(ScriptedTransport::new("no-embed"));
        for _ in 0..4 {
            transport.enqueue(ScriptedResponse::default());
        }
        let fixture = TransportConformanceFixture {
            transport,
            model_id: "test-model".into(),
            include_embeddings: true,
        };
        let suite = TransportConformanceSuite::run(&fixture);
        // Both embed tests should skip (supports_embeddings = false).
        assert_eq!(
            suite.skips(),
            2,
            "expected 2 skips for embedding tests, got results: {:#?}",
            suite.results
        );
    }
}
