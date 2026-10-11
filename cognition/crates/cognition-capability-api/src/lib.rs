//! Phase 1 of the Cognition Top-Level Model API
//! ([`docs/spec/cognition-capability-api.md`](../../../docs/spec/cognition-capability-api.md)).
//!
//! Owns four small type families:
//!
//! * [`operation`] — the 11-op capability vocabulary + the
//!   10-modality media vocabulary.  Deliberately hard to expand;
//!   §32 of the spec is the design rule.
//! * [`value`] — the [`Value`] enum + per-modality semantic
//!   handles (`Text`, `Image`, `Audio`, `Video`, `Document`,
//!   `Table`, `Volume`, `Tensor`, `Structured`).  These are
//!   semantic handles, not owning buffers — see the spec §4 note
//!   on zero-copy.
//! * [`result`] — semantic result types the capability API
//!   returns: [`Classification`], [`Detection`], [`Segmentation`],
//!   [`Estimate`], [`Embedding`] + carrier types (`Region`,
//!   `Mask`, `EmbeddingSpace`).  Embedding-space identity is
//!   load-bearing per spec §9.
//! * [`descriptor`] — normalized model + capability descriptors
//!   ([`ModelDescriptor`], [`CapabilityDescriptor`],
//!   [`ModelArtifact`]).  A logical Cognition model can have many
//!   executable artifacts, one per format (spec §17 hard
//!   architectural law).
//!
//! Plus [`invoke`] — the generic escape-hatch surface (spec §26).
//! Weird research models that don't fit the 11-op algebra flow
//! through `NamedInputs -> NamedOutputs`.
//!
//! **Not in Phase 1.**  Model registry, capability resolver,
//! Hugging Face catalog, execution planner, pipelines, streaming,
//! sessions — those land in phases 2-5 (spec §31).  This crate is
//! the type-system foundation everything above builds on.
//!
//! **Not a runtime.**  This crate carries no adapters, no tensor
//! execution, and no model bytes.  It owns names, shapes, and
//! semantics.  The runtime engines below (ORT / TVM / LiteRT /
//! ExecuTorch / llama.cpp / WebGPU / CoreML / Wasm) live under
//! separate adapter crates and route through
//! `cognition-runtime::Engine` (shipped, TRI Phase 3).

#![deny(missing_docs)]
#![warn(rust_2018_idioms)]

pub mod catalog;
pub mod cognition;
pub mod descriptor;
pub mod invoke;
pub mod operation;
pub mod pipeline;
pub mod registry;
pub mod request;
pub mod resolver;
pub mod result;
pub mod session;
pub mod stream;
pub mod value;

pub use crate::cognition::{
    Cognition, Extraction, RankedItem, RankedResults, RetrievalHit, RetrievalResults, TrackResult,
    TrackSession,
};

/// Top-level error class for capability-API surfaces.  Individual
/// operations MAY wrap this in a more specific error, but every
/// public verb surface reduces to one of these variants.
///
/// Adopts `thiserror` so downstream `?`-chains report clean
/// messages without a bespoke display impl per call site.
#[derive(Debug, thiserror::Error)]
pub enum CapabilityError {
    /// Input value's runtime shape didn't match the descriptor's
    /// declared input surface — wrong modality, wrong dtype,
    /// wrong dimension, etc.  See [`Value::modality`] +
    /// [`descriptor::InputDescriptor`] for the shape used to
    /// validate.
    #[error("input shape mismatch: {0}")]
    InputMismatch(String),

    /// Output value's runtime shape didn't match the caller's
    /// declared expectations (typically a `.as_<T>()`-style
    /// downcast that finds a differently-shaped value than the
    /// runtime produced).
    #[error("output shape mismatch: {0}")]
    OutputMismatch(String),

    /// A caller-side invariant was violated — for example an
    /// [`crate::result::EmbeddingSpace`] comparison across
    /// incompatible spaces without the explicit override the spec
    /// §9 requires.
    #[error("invariant violated: {0}")]
    Invariant(String),

    /// The runtime layer refused the call.  Wraps a descriptive
    /// string rather than a runtime-specific error to keep the
    /// capability-API surface engine-agnostic.  Adapters at the
    /// runtime-boundary translate.
    #[error("runtime refused: {0}")]
    Runtime(String),

    /// The requested capability isn't provided by any resolved
    /// model or the resolver decided nothing matches.  Distinct
    /// from `Runtime` because the caller hasn't reached a runtime
    /// yet.
    #[error("no matching capability: {0}")]
    NoMatch(String),
}

/// Convenience alias — the majority of capability-API surfaces
/// return `Result<T, CapabilityError>`.
pub type Result<T> = core::result::Result<T, CapabilityError>;

/// Re-exports for the most common types callers reach for.  Kept
/// small; the full surface lives under the module tree.
pub mod prelude {
    pub use crate::catalog::{ArtifactReference, CatalogModel, ModelCatalog, ModelQuery};
    pub use crate::cognition::{
        Cognition, Extraction, RankedItem, RankedResults, RetrievalHit, RetrievalResults,
        TrackResult, TrackSession,
    };
    pub use crate::descriptor::{
        ArtifactFormat, CapabilityDescriptor, InputDescriptor, ModelArtifact,
        ModelDescriptor, OutputDescriptor, Precision, Quantization,
    };
    pub use crate::invoke::{InvocationOptions, NamedInputs, NamedOutputs, NamedValue};
    pub use crate::operation::{Modality, Operation};
    pub use crate::registry::{CapabilityMatch, CapabilityQuery, Registry, RegistryKey};
    pub use crate::resolver::{
        CapabilityResolver, ExecutionPlan, LatencyBudget, RankedCandidate, ResolutionPolicy,
    };
    pub use crate::pipeline::{
        Pipeline, PipelinePlan, PipelineQuery, PipelineStage, PipelineStagePlan, StageBinding,
        ZeroCopyBoundary,
    };
    pub use crate::session::Session;
    pub use crate::stream::{BufferedStream, OutputEvent, Stream};
    pub use crate::request::{
        ClassifyRequest, DetectRequest, EmbedRequest, EstimateRequest, ExtractRequest,
        GenerateRequest, RankRequest, RetrieveRequest, SegmentRequest, TrackRequest,
        TransformRequest,
    };
    pub use crate::result::{
        Box2D, Box3D, ClassPrediction, Classification, DetectedObject, Detection, Embedding,
        EmbeddingSpace, Estimate, EstimateValue, Keypoint, Mask, Normalization, Region, Segment,
        Segmentation, TextSpan, TimeRange,
    };
    pub use crate::value::{
        Audio, Buffer, ColorSpace, Document, Image, PixelFormat, StructuredValue, Table, Tensor,
        Text, Value, Video, Volume,
    };
    pub use crate::{CapabilityError, Result};
}
