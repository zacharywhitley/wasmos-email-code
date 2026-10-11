//! Error taxonomy — §9.3 of the design doc.

use cognition_llm::EngineError;
use cognition_model::Digest;
use thiserror::Error;
use wasm_continuity::{ComponentIdentity, EnvelopeError, Generation, WorkloadId};

// Manual `Debug` on ComponentIdentity is already Debug, but
// thiserror::Error's derived Display path via `{0:?}` needs
// no additional bounds.

/// Reasons freezing a source session can fail.
#[derive(Debug, Error)]
pub enum FreezeError {
    /// The engine refused to produce a snapshot blob. Ships
    /// `EngineError::UnsupportedTask` when the engine's default
    /// no-op `snapshot()` is still in place.
    #[error("engine snapshot: {0}")]
    Snapshot(#[source] EngineError),

    /// Serializing the projected state to JSON failed. Should
    /// be unreachable — every field of `CognitionSessionState`
    /// is JSON-representable.
    #[error("state serialize: {0}")]
    Serialize(#[from] serde_json::Error),

    /// The sealing step in `wasm-continuity` rejected the
    /// envelope. Currently only the canonical-JSON path can
    /// fail here.
    #[error("envelope seal: {0}")]
    Envelope(#[from] EnvelopeError),
}

/// Reasons restoring on a destination host can fail.
#[derive(Debug, Error)]
pub enum RestoreError {
    /// The envelope's integrity digest did not match its body.
    #[error("envelope integrity: {0}")]
    EnvelopeIntegrity(#[from] EnvelopeError),

    /// Preflight rejected the envelope before hydration.
    #[error("preflight: {0}")]
    Preflight(#[from] PreflightError),

    /// `Snapshotable::hydrate` refused the logical state.
    #[error("hydrate: {0}")]
    Hydrate(#[from] wasm_continuity::WorkloadDecodeError),

    /// The engine returned an error when creating the fresh
    /// session that receives the restore blob.
    #[error("model load: {0}")]
    ModelLoad(#[source] EngineError),

    /// The engine's `restore()` method refused the blob.
    #[error("engine restore: {0}")]
    Restore(#[source] EngineError),

    /// Re-tokenizing the source's prompt_text on the destination
    /// produced a different id at position N. Fires only when
    /// [`crate::ContinuityPolicy::verify_prompt_retokenize`] is
    /// on.
    #[error(
        "tokenizer retokenize mismatch at position {at_position}: source id {source_id}, dest id {dest_id}"
    )]
    TokenizerRetokenize {
        at_position: usize,
        source_id: u32,
        dest_id: u32,
    },
}

/// Reasons the destination preflight rejects an envelope
/// before hydration — §7.
#[derive(Debug, Error)]
pub enum PreflightError {
    /// The envelope's schema version is one this destination
    /// doesn't know how to interpret.
    #[error("unsupported envelope version {found}, expected {supported}")]
    UnsupportedEnvelopeVersion { found: u32, supported: u32 },

    /// The envelope's component identity doesn't match what
    /// this destination is prepared to accept.
    #[error(
        "component mismatch — source claimed {source_component:?}, destination expects {dest_component:?}"
    )]
    ComponentMismatch {
        source_component: ComponentIdentity,
        dest_component: ComponentIdentity,
    },

    /// The tokenizer identity carried in `SemanticState` doesn't
    /// resolve to a tokenizer the destination can load, or the
    /// vocabulary hash doesn't match.
    #[error(
        "tokenizer mismatch — source `{source_tri}`, destination can't provide it"
    )]
    TokenizerMismatch { source_tri: String },

    /// The artifact digest doesn't resolve on the destination —
    /// no local Xet CAS entry, no local pack, no reachable
    /// upstream. Source may fall back to inline-artifact mode.
    #[error("artifact unavailable: {digest}")]
    ArtifactUnavailable { digest: Digest },

    /// The engine identity carried by the envelope's
    /// `CapabilityRequirement::EngineIdentity` isn't provided
    /// by the destination.
    #[error("engine identity {need:?} not available (have: {have:?})")]
    EngineIdentity { need: String, have: Vec<String> },

    /// The envelope's `(WorkloadId, source_generation)` pair
    /// has already been received on this destination — replay
    /// attempt.
    #[error("generation replay for {workload:?} at {generation:?}")]
    GenerationReplay {
        workload: WorkloadId,
        generation: Generation,
    },
}
