//! Source + destination bridges — §9 of the design doc.
//!
//! Wraps `wasm_continuity_driver::Substrate::freeze_and_commit`
//! + `Substrate::restore` in Cognition-shaped APIs that accept
//! a live `Session` on the source and produce one on the
//! destination.

use cognition_llm::{EngineError, EngineModel, Session, SessionOptions};
use wasm_continuity::{ComponentIdentity, ContinuityEnvelope, Generation, Snapshotable};
use wasm_continuity_driver::{DriverError, FreezeRequest, Substrate};
use wasm_continuity_fencing::{FenceGuard, FenceState};

use crate::{
    error::{FreezeError, PreflightError, RestoreError},
    policy::ContinuityPolicy,
    state::{CognitionSessionSnapshot, CognitionSessionState, SemanticState},
};

// ── Source side ─────────────────────────────────────────────────

/// Freeze a live `Session` into a sealed continuity envelope.
///
/// The bridge composes:
/// 1. `session.snapshot()` → engine-scoped bytes.
/// 2. Wrap in `CognitionSessionState { engine_bytes, semantic, ... }`.
/// 3. Serialize through [`CognitionSessionSnapshot`]'s
///    `Snapshotable::snapshot_state`.
/// 4. `Substrate::freeze_and_commit` seals the envelope under
///    the caller-supplied `FenceGuard`.
pub struct SourceBridge<'a> {
    /// The wasm-continuity substrate the source is registered
    /// against. Owned by the caller — a bridge does not create
    /// substrates.
    pub substrate: &'a Substrate,
    /// Fence guard for THIS workload's current generation.
    pub fence: &'a FenceGuard,
    /// Source-side policy (whether to include prompt_text).
    pub policy: ContinuityPolicy,
}

impl<'a> SourceBridge<'a> {
    /// Freeze `session` at its current position, sealing a
    /// [`ContinuityEnvelope`] the caller can ship over any
    /// transport.
    ///
    /// The caller assembles [`SemanticState`] from the live
    /// session's outward state (prompt_ids, decoded_ids,
    /// sampler, stop-checker). Everything the bridge itself
    /// touches — `engine_bytes` from `session.snapshot()`,
    /// component identity, workload id / generation from the
    /// fence — is filled in here.
    pub fn freeze(
        &self,
        session: &dyn Session,
        model_ref: cognition_llm::ModelRef,
        tokenizer_ref: cognition_llm::TokenizerRef,
        artifact_digest: cognition_model::Digest,
        mut semantic: SemanticState,
    ) -> Result<ContinuityEnvelope, FreezeError> {
        let engine_bytes = session.snapshot().map_err(FreezeError::Snapshot)?;

        if !self.policy.include_prompt_text {
            semantic.prompt_text = None;
        }

        let state = CognitionSessionState::new(
            model_ref,
            tokenizer_ref,
            artifact_digest,
            engine_bytes,
            semantic,
        );
        let snapshot = CognitionSessionSnapshot::new(state);
        let logical_state = snapshot.snapshot_state();

        let workload_id = self.fence.workload_id();
        let source_generation = match self.fence.state() {
            FenceState::Active { generation } => generation,
            other => {
                return Err(FreezeError::Snapshot(EngineError::UnsupportedTask(
                    format!("continuity: fence not Active — state: {other:?}"),
                )));
            }
        };
        let component = CognitionSessionSnapshot::workload_identity();

        let request = FreezeRequest {
            workload_id,
            source_generation,
            component,
            logical_state,
            resource_handles: Vec::new(),
            effects: Vec::new(),
            reason: Some("cognition-continuity: session freeze".into()),
        };
        let envelope = self
            .substrate
            .freeze_and_commit(request, self.fence)
            .map_err(driver_err_to_freeze)?;
        Ok(envelope)
    }
}

// ── Destination side ───────────────────────────────────────────

/// Restored session + the semantic state the caller uses to
/// resume decode.
#[derive(Debug)]
pub struct HydratedSession {
    pub session: Box<dyn Session>,
    pub state: CognitionSessionState,
    /// Generation the destination is now authoritative at
    /// (source_generation.next()).
    pub activated_generation: Generation,
}

/// Restore an envelope on the destination and hand back a live
/// [`Session`] ready to resume.
pub struct DestinationBridge<'a> {
    pub substrate: &'a Substrate,
    /// Destination policy — strictness of preflight checks.
    pub policy: ContinuityPolicy,
    /// Identity the destination expects to see on the envelope.
    /// Populated from the destination's own bridge crate
    /// (matches [`crate::bridge_component_identity`] when both
    /// sides run the same continuity crate version).
    pub expected_component: ComponentIdentity,
    /// The loaded model to which the fresh restored session
    /// binds. Caller resolves this against the envelope's
    /// `model_ref` + `artifact_digest`.
    pub model: &'a dyn EngineModel,
    /// Fresh-session options the destination creates the
    /// restored session with. Usually matches the source's
    /// session_options at freeze time.
    pub session_options: SessionOptions,
}

impl<'a> DestinationBridge<'a> {
    /// Preflight + hydrate the envelope; produce a live
    /// session ready to resume decode.
    pub fn restore(
        &self,
        envelope: &ContinuityEnvelope,
        destination_generation: Generation,
    ) -> Result<HydratedSession, RestoreError> {
        envelope
            .verify_integrity()
            .map_err(RestoreError::EnvelopeIntegrity)?;

        // §7.1 component identity
        if self.policy.require_identical_package
            && envelope.body.component != self.expected_component
        {
            return Err(RestoreError::Preflight(PreflightError::ComponentMismatch {
                source_component: envelope.body.component.clone(),
                dest_component: self.expected_component.clone(),
            }));
        }

        // Preflight through the substrate — generation
        // regression, envelope version + integrity re-check,
        // profile availability.
        self.substrate
            .preflight_restore(envelope, destination_generation)
            .map_err(driver_err_to_preflight)?;

        // Hydrate the projected state.
        let snapshot = CognitionSessionSnapshot::hydrate(&envelope.body.logical_state)
            .map_err(RestoreError::Hydrate)?;
        let CognitionSessionSnapshot { state } = snapshot;

        // Fresh session on the destination's model, then feed
        // the engine-scoped snapshot bytes.
        let mut session = self
            .model
            .create_session(&self.session_options)
            .map_err(RestoreError::ModelLoad)?;
        session
            .restore(&state.engine_bytes)
            .map_err(RestoreError::Restore)?;

        let activated_generation = envelope
            .body
            .source_generation
            .next()
            .expect("source generation would have been caught by substrate preflight");

        Ok(HydratedSession {
            session,
            state,
            activated_generation,
        })
    }
}

fn driver_err_to_freeze(err: DriverError) -> FreezeError {
    match err {
        DriverError::Envelope(e) => FreezeError::Envelope(e),
        other => FreezeError::Snapshot(EngineError::UnsupportedTask(format!(
            "continuity substrate: {other}"
        ))),
    }
}

fn driver_err_to_preflight(err: DriverError) -> RestoreError {
    match err {
        DriverError::Envelope(e) => RestoreError::EnvelopeIntegrity(e),
        DriverError::GenerationRegression { envelope, destination } => {
            RestoreError::Preflight(PreflightError::GenerationReplay {
                workload: wasm_continuity::WorkloadId::from_uuid(uuid_zero()),
                generation: destination.max(envelope),
            })
        }
        other => RestoreError::Preflight(PreflightError::UnsupportedEnvelopeVersion {
            found: 0,
            supported: wasm_continuity::ENVELOPE_VERSION,
        })
        .tag(&other),
    }
}

// Kept as a private extension so future variants can carry the
// substrate reason without breaking callers. Phase 0 discards it.
impl RestoreError {
    fn tag(self, _err: &DriverError) -> Self {
        self
    }
}

/// Sentinel UUID used when the substrate reports a workload id
/// that didn't survive an error path. Deliberately zero so a
/// caller inspecting `PreflightError::GenerationReplay.workload`
/// can spot the placeholder rather than confuse it with a real
/// id. Not exported.
fn uuid_zero() -> uuid::Uuid {
    uuid::Uuid::nil()
}
