//! The top-level [`Cognition`] trait — spec §27.
//!
//! One trait with a method per capability operation.  Every method
//! has a default implementation that returns
//! [`crate::CapabilityError::NoMatch`], so a concrete
//! implementation only overrides the operations it actually
//! supports.  A resolver + adapter chain that supports every
//! operation implements the whole trait; a specialised engine
//! (say, an embedding-only service) implements just `embed`.
//!
//! Plus a track-session accessor: tracking is stateful (spec §14
//! + §25), so the trait returns a [`TrackSession`] handle rather
//! than a bare tracked frame.
//!
//! # Design notes
//!
//! * The trait is object-safe (all methods take `&self` /
//!   `&mut self`, no generic method parameters, no
//!   `Result<impl>`).  Downstream code can hold
//!   `Box<dyn Cognition>` or `Arc<dyn Cognition>` when it wants
//!   pluggable dispatch.
//! * Return types are the semantic result types from
//!   [`crate::result`].  Streaming is out of scope for the
//!   synchronous trait — the streaming API (spec §24) will live
//!   on a sibling trait (`CognitionStream`) landing in phase 5.
//! * `invoke` is the generic escape hatch — a research model
//!   that doesn't fit the 11-op algebra flows through
//!   `NamedInputs → NamedOutputs` (spec §26).

use crate::{
    request::{
        ClassifyRequest, DetectRequest, EmbedRequest, EstimateRequest, ExtractRequest,
        GenerateRequest, RankRequest, RetrieveRequest, SegmentRequest, TrackRequest,
        TransformRequest,
    },
    result::{Classification, Detection, Embedding, Estimate, Segmentation},
    CapabilityError, Result,
};

/// One entry in a ranked result — a candidate reference + score.
///
/// The candidate is identified by its index into the original
/// `RankRequest::candidates` slice; downstream callers can look
/// up the actual value from that slice, keeping the ranked-result
/// wire cheap (no repeated value serialization).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RankedItem {
    /// Index into the original candidate list.
    pub candidate_index: u32,
    /// Score assigned by the ranker.  Higher = more relevant by
    /// convention; adapters that emit distance scores should
    /// invert before returning.
    pub score: f32,
}

/// Result of a [`Cognition::rank`] call.  Items are ordered by
/// descending score by convention.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RankedResults {
    /// Ranked items.
    pub items: Vec<RankedItem>,
}

/// One retrieval hit — a corpus-local identifier + score + optional
/// snippet.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RetrievalHit {
    /// Corpus-local identifier (adapter defines the schema).
    pub id: String,
    /// Relevance score.
    pub score: f32,
    /// Optional inline value — the retriever may materialize the
    /// matching document / span / row here to save the caller a
    /// second fetch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<crate::value::Value>,
}

/// Result of a [`Cognition::retrieve`] call.  Hits are ordered by
/// descending score by convention.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RetrievalResults {
    /// Ranked hits.
    pub hits: Vec<RetrievalHit>,
}

/// Result of an [`Cognition::extract`] call — the structured
/// payload produced against the caller's schema.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Extraction {
    /// Structured value the model produced — must validate
    /// against the request's schema.  Kept as a raw JSON value
    /// for maximum flexibility; adapters may add stricter typed
    /// helpers on top.
    pub value: serde_json::Value,
}

/// Result of one [`TrackSession::push`] — the tracker's updated
/// state for the frame just consumed.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TrackResult {
    /// Tracked entities in this frame.  Empty when the tracker
    /// hasn't identified anything yet.
    pub tracks: Vec<crate::result::DetectedObject>,
}

/// Stateful tracker session — spec §14 + §25.  Returned by
/// [`Cognition::track`]; callers push frames sequentially and
/// receive per-frame updates.  Reset between videos / scenes.
pub trait TrackSession {
    /// Push one frame into the tracker; get back the updated
    /// track state.
    fn push(&mut self, req: TrackRequest) -> Result<TrackResult>;

    /// Reset the session's internal state.  Call between videos /
    /// scenes / conversations to avoid identity bleed.
    fn reset(&mut self);
}

/// The [`Cognition`] trait — spec §27.  Roughly the entire
/// conceptual API; everything else belongs underneath it.
///
/// Every method has a default implementation returning
/// [`CapabilityError::NoMatch`].  Concrete implementations
/// override the ones they support.
///
/// # Object-safety
///
/// The trait is intentionally object-safe: no generic method
/// parameters, no `impl Trait` returns, no `Self`-referencing
/// bounds.  This lets downstream code hold `Box<dyn Cognition>`
/// / `Arc<dyn Cognition>` for pluggable dispatch — the resolver
/// (phase 4) will pick an implementation at runtime and hand it
/// back through this trait.
pub trait Cognition {
    /// Classify a value against a label set (spec §5).
    fn classify(&self, _req: ClassifyRequest) -> Result<Classification> {
        Err(CapabilityError::NoMatch(
            "classify not implemented by this Cognition".into(),
        ))
    }

    /// Project a value into a vector space (spec §9).
    fn embed(&self, _req: EmbedRequest) -> Result<Embedding> {
        Err(CapabilityError::NoMatch(
            "embed not implemented by this Cognition".into(),
        ))
    }

    /// Locate one or more regions of interest within a value
    /// (spec §6).
    fn detect(&self, _req: DetectRequest) -> Result<Detection> {
        Err(CapabilityError::NoMatch(
            "detect not implemented by this Cognition".into(),
        ))
    }

    /// Partition a value into labeled sub-regions (spec §7).
    fn segment(&self, _req: SegmentRequest) -> Result<Segmentation> {
        Err(CapabilityError::NoMatch(
            "segment not implemented by this Cognition".into(),
        ))
    }

    /// Numerical inference — depth, flow, pose, regression, risk
    /// (spec §8).
    fn estimate(&self, _req: EstimateRequest) -> Result<Estimate> {
        Err(CapabilityError::NoMatch(
            "estimate not implemented by this Cognition".into(),
        ))
    }

    /// Create a new artifact from a conditioning context (spec
    /// §12).  Returns a single-shot [`crate::value::Value`]; the
    /// streaming counterpart lives on a sibling trait in phase 5.
    fn generate(&self, _req: GenerateRequest) -> Result<crate::value::Value> {
        Err(CapabilityError::NoMatch(
            "generate not implemented by this Cognition".into(),
        ))
    }

    /// Transform a value while preserving its modality (spec §13).
    fn transform(&self, _req: TransformRequest) -> Result<crate::value::Value> {
        Err(CapabilityError::NoMatch(
            "transform not implemented by this Cognition".into(),
        ))
    }

    /// Streaming counterpart of [`Self::generate`] — Phase 5c
    /// (intra-stage streaming).  Returns a
    /// [`crate::stream::Stream`] yielding
    /// [`crate::stream::OutputEvent`]s (typically `Partial` for
    /// tokens, then `Final` with the full text).
    ///
    /// Default implementation returns `NoMatch`; concrete
    /// generators with a token-stream backend override.  Callers
    /// prefer `generate_stream` when incremental output is
    /// useful (chat UIs, streaming tool-call arguments) and fall
    /// back to buffered [`Self::generate`] otherwise.
    fn generate_stream(
        &self,
        _req: GenerateRequest,
    ) -> Result<Box<dyn crate::stream::Stream + Send>> {
        Err(CapabilityError::NoMatch(
            "generate_stream not implemented by this Cognition".into(),
        ))
    }

    /// Order a set of candidates by relevance to a query.
    /// Candidates are already known.
    fn rank(&self, _req: RankRequest) -> Result<RankedResults> {
        Err(CapabilityError::NoMatch(
            "rank not implemented by this Cognition".into(),
        ))
    }

    /// Find candidates from a corpus relevant to a query.
    /// Includes candidate discovery.
    fn retrieve(&self, _req: RetrieveRequest) -> Result<RetrievalResults> {
        Err(CapabilityError::NoMatch(
            "retrieve not implemented by this Cognition".into(),
        ))
    }

    /// Convert unstructured / semi-structured content into
    /// structured information against a schema (spec §11).
    fn extract(&self, _req: ExtractRequest) -> Result<Extraction> {
        Err(CapabilityError::NoMatch(
            "extract not implemented by this Cognition".into(),
        ))
    }

    /// Start a stateful tracking session (spec §14 + §25).
    /// Callers push frames into the returned session and receive
    /// per-frame updates.
    ///
    /// `model` is a caller-supplied identifier for the tracker
    /// model, matching the `model` field on other requests.
    ///
    /// Default impl returns `NoMatch` — override when the
    /// implementation supports tracking.
    fn track(&self, _model: Option<&str>) -> Result<Box<dyn TrackSession + Send>> {
        Err(CapabilityError::NoMatch(
            "track not implemented by this Cognition".into(),
        ))
    }

    /// Generic invocation escape hatch (spec §26).  Weird models
    /// that don't fit the 11-op algebra flow through this
    /// surface.  Default impl returns `NoMatch`.
    fn invoke(
        &self,
        _model: &str,
        _inputs: crate::invoke::NamedInputs,
        _options: crate::invoke::InvocationOptions,
    ) -> Result<crate::invoke::NamedOutputs> {
        Err(CapabilityError::NoMatch(
            "invoke not implemented by this Cognition".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        invoke::{InvocationOptions, NamedInputs, NamedOutputs, NamedValue},
        request::{ClassifyRequest, EmbedRequest},
        result::{ClassPrediction, Classification, Embedding, EmbeddingSpace, Normalization},
        value::{Tensor, Text, Value},
    };

    /// A trivial implementor that supports `classify` + `embed`
    /// and leaves everything else falling through to the trait's
    /// `NoMatch` default.  Verifies (a) the trait is object-safe,
    /// (b) the default methods behave, and (c) partial
    /// implementations compile.
    struct FixedResponses;

    impl Cognition for FixedResponses {
        fn classify(&self, _req: ClassifyRequest) -> Result<Classification> {
            Ok(Classification {
                predictions: vec![ClassPrediction {
                    label: "cat".into(),
                    score: 0.92,
                }],
            })
        }

        fn embed(&self, _req: EmbedRequest) -> Result<Embedding> {
            Ok(Embedding {
                vector: Tensor {
                    data: crate::value::Buffer::from_vec(vec![0u8; 4 * 3]),
                    dtype: "f32".into(),
                    shape: vec![3],
                },
                space: EmbeddingSpace {
                    model: "teg:model/fixture".into(),
                    revision: "sha256:zero".into(),
                    dimension: 3,
                    normalization: Normalization::None,
                },
            })
        }

        fn invoke(
            &self,
            _model: &str,
            _inputs: NamedInputs,
            _options: InvocationOptions,
        ) -> Result<NamedOutputs> {
            let mut out = NamedOutputs::new();
            out.push(
                "echo",
                Value::from(Text {
                    content: "ok".into(),
                    language: None,
                }),
            );
            Ok(out)
        }
    }

    fn text(s: &str) -> Value {
        Text {
            content: s.into(),
            language: None,
        }
        .into()
    }

    #[test]
    fn cognition_trait_is_object_safe() {
        let cog: Box<dyn Cognition> = Box::new(FixedResponses);
        let c = cog
            .classify(ClassifyRequest {
                input: text("hello"),
                model: None,
                options: InvocationOptions::default(),
            })
            .expect("classify");
        assert_eq!(c.predictions.len(), 1);
    }

    #[test]
    fn default_impl_reports_no_match_for_unsupported_ops() {
        let cog: Box<dyn Cognition> = Box::new(FixedResponses);
        let err = cog
            .segment(crate::request::SegmentRequest {
                input: text("nope"),
                model: None,
                options: InvocationOptions::default(),
            })
            .expect_err("expected NoMatch");
        assert!(matches!(err, CapabilityError::NoMatch(_)));
    }

    #[test]
    fn fixed_impl_supports_supported_ops() {
        let cog = FixedResponses;
        cog.classify(ClassifyRequest {
            input: text("x"),
            model: None,
            options: InvocationOptions::default(),
        })
        .unwrap();
        cog.embed(EmbedRequest {
            input: text("x"),
            model: None,
            options: InvocationOptions::default(),
            space: None,
        })
        .unwrap();
    }

    #[test]
    fn invoke_escape_hatch_round_trips_named_outputs() {
        let cog = FixedResponses;
        let inputs = NamedInputs::new().with("query", text("q"));
        let out = cog
            .invoke("teg:model/some-oddball", inputs, InvocationOptions::default())
            .unwrap();
        assert_eq!(out.len(), 1);
        let echo = out.get("echo").expect("echo slot");
        match echo {
            Value::Text(t) => assert_eq!(t.content, "ok"),
            _ => panic!("expected text"),
        }
    }
}
