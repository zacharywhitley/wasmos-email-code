//! `wasmos-chronos-continuity` — bridge from Chronos's per-execution
//! lifecycle to the [`wasm_continuity`] state-continuity substrate
//! (ADR-0015 §Rollout S7 — continuity-migration side).
//!
//! # What this crate is
//!
//! Chronos owns an `Execution` row per attempt-scoped invocation:
//! `execution_id`, `attempt_count`, retry cursor
//! ([`ExecutionState`], `next_attempt_at`), plus a live cancel flag in
//! its `ChronosCancellationRegistry`. When a worker moves — planned
//! eviction, node drain, hot-migration — Chronos must hand that state
//! to a destination worker so the destination continues the SAME
//! execution (identical `execution_id`, identical `attempt_number`)
//! rather than re-dispatching a fresh attempt. Otherwise the target
//! sees two attempts firing side-by-side, defeating Chronos's
//! at-least-once semantics.
//!
//! `~/git/wasm-continuity/` already ships the primitives: a
//! [`Snapshotable`] contract for portable workload state, a
//! [`Substrate`] driver that seals / restores envelopes with integrity
//! + generation fencing, and a [`FenceGuard`] that stops the source
//! from mutating after commit. This crate wires them together for
//! Chronos executions.
//!
//! # Migration record — [`ChronosExecutionMigration`]
//!
//! One migration = one [`ChronosExecutionMigration`] value. It carries
//! the fields the destination needs to resume without regressing state:
//!
//! * `execution_id` — Chronos's stable per-execution UUIDv7. Preserved
//!   verbatim across the boundary; the destination inserts an
//!   Execution row keyed on the SAME UUID.
//! * `attempt_number` — 1-based; must not reset on migration (a
//!   moved execution is still on attempt N, not attempt 1).
//! * `job_id` + `occurrence_id` — foreign-key context so the
//!   destination can materialise the Execution against the same
//!   parent occurrence.
//! * `state` — Chronos [`ExecutionState`] at freeze time (typically
//!   [`ExecutionState::Running`] mid-flight).
//! * `next_attempt_at` — retry backoff cursor; `None` means "ready
//!   immediately", `Some(t)` gates the resumed execution until `t`.
//! * `cancel_requested` — the live cancel flag the destination's
//!   [`ChronosCancellationRegistry`] must inherit so a cancel-in-flight
//!   is not lost across the boundary.
//! * `frozen_at` — Chronos-side wall-clock for the freeze; useful for
//!   destination-side reconciliation.
//!
//! The record encodes as JSON in the envelope's [`LogicalState`]. JSON
//! (not postcard/bincode) matches the rest of Chronos's on-wire
//! substrate — every Chronos type derives serde already and stable
//! JSON keys are easier for operators to grep out of an audit trail.
//! Bump [`ChronosExecutionMigration::CURRENT_VERSION`] when the shape
//! evolves; the crate's [`Snapshotable::hydrate`] refuses envelopes at
//! unsupported versions (per `wasm-continuity` §snapshotable docs).
//!
//! # WorkloadId / Generation mapping
//!
//! Chronos's [`ExecutionId`] is a UUID; [`wasm_continuity::WorkloadId`]
//! is a UUID newtype. The bridge maps them 1:1 via
//! [`WorkloadId::from_uuid`] — the destination's `WorkloadId` on
//! restore is the SAME UUID as the source's `ExecutionId`, which is
//! the load-bearing invariant of this landing.
//!
//! [`wasm_continuity::Generation`] is the substrate's own
//! freeze/restore counter (bumped once per successful restore); it is
//! DISTINCT from Chronos's `attempt_number` (which counts retry
//! attempts of the same execution). Both travel — Generation on the
//! envelope shell for fencing, `attempt_number` inside the
//! [`LogicalState`] blob for Chronos-side semantics. Conflating them
//! would silently reset attempt-number every time the substrate
//! re-fences, which the spec forbids.
//!
//! # Bridge — [`ChronosContinuityBridge`]
//!
//! [`ChronosContinuityBridge`] wraps a [`Substrate`] and exposes two
//! methods:
//!
//! * [`freeze_execution`](ChronosContinuityBridge::freeze_execution)
//!   — take a Chronos [`Execution`] plus its cancel flag, package into
//!   a [`ChronosExecutionMigration`], call
//!   [`Substrate::freeze_for_migration`]. The source fence commits;
//!   the source worker is no longer authoritative for that execution.
//! * [`restore_execution`](ChronosContinuityBridge::restore_execution)
//!   — take a [`ContinuityEnvelope`] arriving from a source worker,
//!   call [`Substrate::restore`] to activate a fresh generation on the
//!   destination, hydrate the [`LogicalState`] back into a
//!   [`ChronosExecutionMigration`]. The destination worker then does
//!   whatever Chronos-side plumbing it needs (insert the Execution
//!   row, seed the cancel registry, resume dispatch).
//!
//! The bridge is deliberately narrow: it does NOT reach into
//! [`ChronosStore`] to insert the row itself, and it does NOT decide
//! which destination worker to send the envelope to. Those are
//! embedder concerns — the bridge's job is the substrate-level
//! freeze/restore protocol; the placement layer above it decides
//! WHERE, and the store layer below it decides HOW to persist.
//!
//! # Escape-hatch note (as of the S7 landing)
//!
//! Chronos does NOT yet accept an out-of-band ownership transfer in
//! its dispatcher — spec §26's protocol is typed but the acceptance
//! path in `wasmos-chronos::dispatcher` is not written (see ADR-0015
//! §Consequences "Continuity migration is not wired"). This crate
//! ships the substrate bridge (freeze / restore / round-trip) so the
//! record shape and the serialisation surface are pinned; the
//! dispatcher-side "accept a migrated Execution and pick up where the
//! source left off" call is the follow-up. That follow-up will slot in
//! at Chronos's `dispatcher.rs::run_execution` boundary — the point
//! where a dispatcher would otherwise `create_execution` a fresh row.
//!
//! [`Snapshotable`]: wasm_continuity::Snapshotable
//! [`Substrate`]: wasm_continuity_driver::Substrate
//! [`FenceGuard`]: wasm_continuity_fencing::FenceGuard
//! [`LogicalState`]: wasm_continuity::LogicalState
//! [`ContinuityEnvelope`]: wasm_continuity::ContinuityEnvelope
//! [`WorkloadId::from_uuid`]: wasm_continuity::WorkloadId::from_uuid
//! [`ChronosStore`]: wasmos_chronos::store::ChronosStore
//! [`ExecutionState`]: wasmos_chronos::types::ExecutionState
//! [`ExecutionState::Running`]: wasmos_chronos::types::ExecutionState::Running
//! [`ExecutionId`]: wasmos_chronos::types::ExecutionId
//! [`ChronosCancellationRegistry`]: wasmos_chronos::cancel::ChronosCancellationRegistry

#![forbid(unsafe_code)]
#![warn(clippy::pedantic)]
#![warn(missing_docs)]
// The crate name shares a prefix with every public type
// (ChronosExecutionMigration, ChronosContinuityBridge) by design —
// mirrors wasmos-chronos naming.
#![allow(clippy::module_name_repetitions)]
// Doc prose uses ADR-0015 / Chronos / WasmOS as brand nouns rather
// than rustdoc-linkable items.
#![allow(clippy::doc_markdown)]

use serde::{Deserialize, Serialize};

use wasm_continuity::{
    ComponentDigest, ComponentIdentity, ContinuityEnvelope, Generation, LogicalEncoding,
    LogicalState, Snapshotable, WorkloadDecodeError, WorkloadId,
};
use wasm_continuity_driver::{DriverError, RestoreOutcome, Substrate};
use wasm_continuity_fencing::FenceGuard;

use wasmos_chronos::dispatcher::{Dispatcher, DispatcherReport, ExecutionResumeRequest};
use wasmos_chronos::types::{
    Datetime, Execution, ExecutionId, ExecutionState, JobId, OccurrenceId, SchedulerError,
};

// ---------------------------------------------------------------------
// Stable operator-greppable identity constants
// ---------------------------------------------------------------------

/// [`ComponentIdentity::name`] stamped on every Chronos-execution
/// migration envelope. Operator tooling that greps envelope headers
/// for `"chronos-execution"` catches every Chronos-owned continuity
/// blob.
pub const CHRONOS_EXECUTION_COMPONENT_NAME: &str = "chronos-execution";

/// [`ComponentIdentity::version`] stamped on every Chronos-execution
/// migration envelope. Bumped alongside
/// [`ChronosExecutionMigration::CURRENT_VERSION`] when the record
/// shape evolves.
pub const CHRONOS_EXECUTION_COMPONENT_VERSION: &str = "0.1.0";

/// Fixed "component digest" fed to the substrate. Chronos executions
/// aren't code — they're state — but `wasm-continuity` requires SOME
/// [`ComponentDigest`], so we hash a stable ASCII sentinel. Do NOT
/// change without updating the on-disk envelope compatibility story.
const CHRONOS_EXECUTION_DIGEST_SEED: &[u8] = b"wasmos-chronos-execution-migration:v0.1.0";

// ---------------------------------------------------------------------
// The migration record
// ---------------------------------------------------------------------

/// Portable Chronos-execution state, moved from a source worker to a
/// destination worker by [`ChronosContinuityBridge`].
///
/// Every field of this struct MUST survive the round-trip; the smoke
/// test [`tests/migration_roundtrip.rs`] asserts that fact and would
/// fail loudly if a future edit added a field the serialiser dropped.
///
/// Serialised as JSON (via serde). The [`LogicalState::version`]
/// stamped alongside is [`Self::CURRENT_VERSION`]; a mismatched version
/// yields [`WorkloadDecodeError::UnsupportedVersion`] on the
/// destination — the destination will refuse the envelope rather than
/// silently decode a shape it does not understand.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChronosExecutionMigration {
    /// Chronos-side execution identifier. Preserved verbatim across
    /// the migration — the destination worker inserts an Execution
    /// row keyed on the SAME UUID.
    pub execution_id: ExecutionId,

    /// 1-based Chronos attempt count. Preserved verbatim; a moved
    /// execution is still on attempt N, not attempt 1.
    pub attempt_number: u32,

    /// Parent occurrence — foreign-key context the destination uses
    /// when materialising the Execution row.
    pub occurrence_id: OccurrenceId,

    /// Parent job — denormalised the same way `Execution::job_id` is
    /// denormalised in the store.
    pub job_id: JobId,

    /// Chronos execution state at freeze time. Typically
    /// [`ExecutionState::Running`] (mid-flight migration) but
    /// [`ExecutionState::Pending`] is also legitimate (planned move
    /// of a retry-waiting execution).
    pub state: ExecutionState,

    /// Retry-backoff cursor. `None` = ready immediately; `Some(t)` =
    /// destination must wait until `t` before dispatching. Carried so
    /// a retry-waiting execution does not fire early after a move.
    pub next_attempt_at: Option<Datetime>,

    /// Whether a cancel was in flight at freeze time. The destination
    /// worker seeds its [`ChronosCancellationRegistry`] with this bit
    /// before resuming so the cancel is not lost across the boundary.
    ///
    /// [`ChronosCancellationRegistry`]: wasmos_chronos::cancel::ChronosCancellationRegistry
    pub cancel_requested: bool,

    /// Chronos-side wall-clock at freeze time. Advisory — the
    /// destination compares against its own clock for skew audit.
    pub frozen_at: Datetime,
}

impl ChronosExecutionMigration {
    /// On-wire schema version stamped onto every [`LogicalState`] this
    /// crate seals. Bump when the struct's serialised shape evolves in
    /// a way an older destination cannot understand.
    pub const CURRENT_VERSION: u32 = 1;

    /// Construct a migration record from a Chronos [`Execution`] plus
    /// its live cancel flag and a freeze-time clock reading.
    ///
    /// `execution.attempt_count` maps to
    /// [`Self::attempt_number`] verbatim — Chronos uses 1-based
    /// counting and so does the migration record.
    #[must_use]
    pub fn from_execution(
        execution: &Execution,
        cancel_requested: bool,
        frozen_at: Datetime,
    ) -> Self {
        Self {
            execution_id: execution.id,
            attempt_number: execution.attempt_count,
            occurrence_id: execution.occurrence_id,
            job_id: execution.job_id,
            state: execution.state,
            next_attempt_at: execution.next_attempt_at,
            cancel_requested,
            frozen_at,
        }
    }

    /// The [`WorkloadId`] a substrate uses to key the envelope,
    /// mapped from [`Self::execution_id`]. The mapping is
    /// [`WorkloadId::from_uuid`] — identical UUID on both sides of
    /// the boundary.
    #[must_use]
    pub fn workload_id(&self) -> WorkloadId {
        WorkloadId::from_uuid(self.execution_id)
    }

    /// Translate this migration record into the dispatcher-facing
    /// [`ExecutionResumeRequest`] shape Chronos's accept path
    /// ([`Dispatcher::resume_from_migration`]) expects.
    ///
    /// The mapping is verbatim on every field — the two types cover
    /// the same on-wire payload; the split exists only so
    /// `wasmos-chronos` need not pull the `wasm-continuity` dep tree.
    /// The Chronos-owned `frozen_at` field drops here (advisory
    /// destination-clock skew audit — Chronos records its own resume
    /// wall-clock via the audit event).
    #[must_use]
    pub fn to_resume_request(&self) -> ExecutionResumeRequest {
        ExecutionResumeRequest {
            execution_id: self.execution_id,
            occurrence_id: self.occurrence_id,
            job_id: self.job_id,
            attempt_number: self.attempt_number,
            state: self.state,
            next_attempt_at: self.next_attempt_at,
            cancel_requested: self.cancel_requested,
        }
    }
}

impl Snapshotable for ChronosExecutionMigration {
    fn workload_identity() -> ComponentIdentity {
        ComponentIdentity {
            name: CHRONOS_EXECUTION_COMPONENT_NAME.into(),
            version: CHRONOS_EXECUTION_COMPONENT_VERSION.into(),
            digest: ComponentDigest::blake3_of(CHRONOS_EXECUTION_DIGEST_SEED),
        }
    }

    fn encoding() -> LogicalEncoding {
        LogicalEncoding::Json
    }

    fn current_version() -> u32 {
        Self::CURRENT_VERSION
    }

    fn snapshot_state(&self) -> LogicalState {
        // JSON errors here mean a struct field cannot be serialised —
        // impossible for the Chronos types this record composes (all
        // pure serde-derived data types). If a future edit adds a
        // field that CAN fail serialisation, the panic surfaces the
        // bug loudly at freeze time rather than silently emitting an
        // empty envelope.
        let bytes = serde_json::to_vec(self).expect(
            "wasmos-chronos-continuity: ChronosExecutionMigration must be JSON-serialisable \
             (bug — check for a non-serialisable field in a nested Chronos type)",
        );
        LogicalState::with_version(Self::encoding(), Self::current_version(), bytes)
    }

    fn hydrate(state: &LogicalState) -> Result<Self, WorkloadDecodeError> {
        // Encoding check up front — a stranger scheme is a first-class
        // rejection rather than a nonsense error from serde.
        if state.encoding != Self::encoding() {
            return Err(WorkloadDecodeError::EncodingMismatch {
                expected: Self::encoding(),
                actual: state.encoding.clone(),
            });
        }
        // Version check — the crate hydrates only its current on-wire
        // shape. A destination running an older build encountering a
        // newer version is refused explicitly (per `wasm-continuity`
        // Snapshotable docs).
        if state.version != Self::current_version() {
            return Err(WorkloadDecodeError::UnsupportedVersion(state.version));
        }
        serde_json::from_slice(&state.bytes)
            .map_err(|e| WorkloadDecodeError::Decode(format!("{e}")))
    }
}

// ---------------------------------------------------------------------
// The bridge
// ---------------------------------------------------------------------

/// Wall-clock reader the bridge consults for the freeze-time stamp
/// carried inside [`ChronosExecutionMigration::frozen_at`].
///
/// A trait rather than a raw `fn() -> Datetime` so tests can inject a
/// deterministic clock without spinning up a real wall-clock —
/// mirrors the [`wasmos_chronos::driver::ChronosClock`] convention.
pub trait FreezeClock: Send + Sync {
    /// Returns the current wall-clock as a Chronos [`Datetime`].
    fn now(&self) -> Datetime;
}

/// System-clock [`FreezeClock`] — the production default.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemFreezeClock;

impl FreezeClock for SystemFreezeClock {
    fn now(&self) -> Datetime {
        Datetime::from_system_time(std::time::SystemTime::now())
    }
}

/// Everything that can go wrong inside the bridge.
#[derive(Debug, thiserror::Error)]
pub enum BridgeError {
    /// Underlying [`Substrate`] refused a freeze or restore call. The
    /// wrapped [`DriverError`] names the concrete failure (envelope
    /// integrity, fence rejection, unknown profile, generation
    /// regression, …).
    #[error("continuity driver: {0}")]
    Driver(#[from] DriverError),

    /// The envelope was structurally valid but its [`LogicalState`]
    /// did not decode into a [`ChronosExecutionMigration`] — encoding
    /// tag or schema version mismatch.
    #[error("envelope logical-state decode: {0}")]
    Decode(#[from] WorkloadDecodeError),

    /// The envelope's [`ComponentIdentity`] is not a Chronos-execution
    /// migration — the destination was handed an envelope from a
    /// stranger workload class. Non-fatal; the destination should
    /// route the envelope to whichever handler DOES understand it.
    #[error(
        "envelope is not a Chronos execution migration: got component `{name}` version `{version}`"
    )]
    UnexpectedComponent {
        /// Component name the envelope carries.
        name: String,
        /// Component version the envelope carries.
        version: String,
    },
}

/// Bridges a [`Substrate`] into Chronos's execution-migration protocol.
///
/// The struct itself is stateless (`Copy`-able through its `Arc`
/// handle) — every method takes `&self` and reads from the wrapped
/// substrate + clock. Concurrent freeze / restore calls are safe; the
/// substrate itself owns whatever synchronisation the profile registry
/// needs.
///
/// Construct with [`ChronosContinuityBridge::new`] (system clock) or
/// [`ChronosContinuityBridge::with_clock`] (test clock).
pub struct ChronosContinuityBridge<C: FreezeClock = SystemFreezeClock> {
    substrate: Substrate,
    clock: C,
}

impl ChronosContinuityBridge<SystemFreezeClock> {
    /// Construct a bridge wrapping `substrate` with the system clock.
    #[must_use]
    pub fn new(substrate: Substrate) -> Self {
        Self {
            substrate,
            clock: SystemFreezeClock,
        }
    }
}

impl<C: FreezeClock> ChronosContinuityBridge<C> {
    /// Construct a bridge with an explicit [`FreezeClock`] — usually
    /// only tests need this.
    pub fn with_clock(substrate: Substrate, clock: C) -> Self {
        Self { substrate, clock }
    }

    /// Borrow the wrapped substrate. Higher-level code that also owns
    /// non-Chronos workload classes (e.g. the calendar reminder demo)
    /// composes them against the same substrate through this
    /// accessor.
    #[must_use]
    pub fn substrate(&self) -> &Substrate {
        &self.substrate
    }

    /// Freeze a Chronos execution for migration.
    ///
    /// Consumes the source-side [`FenceGuard`] (verifies it and
    /// commits it), packages the execution + cancel flag + freeze
    /// clock into a [`ChronosExecutionMigration`], and hands the
    /// sealed envelope back. The source fence is left in
    /// [`wasm_continuity_fencing::FenceState::Fenced`] — the source
    /// worker MUST NOT continue dispatching the execution after this
    /// call returns.
    ///
    /// The `fence`'s [`WorkloadId`] must equal
    /// `WorkloadId::from_uuid(execution.id)`; a mismatch surfaces as
    /// [`DriverError::FenceRejected`] wrapped in [`BridgeError`].
    ///
    /// # Errors
    ///
    /// Any [`DriverError`] the underlying
    /// [`Substrate::freeze_for_migration`] can return — envelope seal
    /// failure, unknown profile, fence rejection.
    pub fn freeze_execution(
        &self,
        execution: &Execution,
        cancel_requested: bool,
        fence: &FenceGuard,
    ) -> Result<ContinuityEnvelope, BridgeError> {
        let migration = ChronosExecutionMigration::from_execution(
            execution,
            cancel_requested,
            self.clock.now(),
        );
        let envelope = self.substrate.freeze_for_migration(fence, &migration)?;
        Ok(envelope)
    }

    /// Restore a Chronos execution migration on the destination.
    ///
    /// Runs the envelope through
    /// [`Substrate::restore`] (integrity, generation, compatibility,
    /// profile lookup — none of which Chronos-execution envelopes
    /// declare, so restore-side is fast), then decodes the
    /// [`LogicalState`] back into a [`ChronosExecutionMigration`] and
    /// hands both to the caller.
    ///
    /// `destination_generation` is the destination-side generation
    /// counter for this execution; the substrate rejects any restore
    /// that would move the destination backwards (see
    /// [`DriverError::GenerationRegression`]).
    ///
    /// `destination_fence` is optional and mirrors
    /// [`Substrate::restore`]'s optional destination guard. Pass
    /// `None` for the simple case (no pre-existing destination fence
    /// to reconcile against).
    ///
    /// # Errors
    ///
    /// * [`BridgeError::Driver`] on integrity / generation / fence
    ///   rejection from the substrate.
    /// * [`BridgeError::Decode`] on envelope-encoding or schema-version
    ///   mismatch.
    /// * [`BridgeError::UnexpectedComponent`] if the envelope carries a
    ///   component identity that is not a Chronos-execution migration
    ///   (routing bug on the source side).
    pub fn restore_execution(
        &self,
        envelope: &ContinuityEnvelope,
        destination_generation: Generation,
        destination_fence: Option<&FenceGuard>,
    ) -> Result<RestoredMigration, BridgeError> {
        // Component-identity gate — cheap up-front check that surfaces
        // a routing bug before the substrate does any real work.
        let component = &envelope.body.component;
        if component.name != CHRONOS_EXECUTION_COMPONENT_NAME {
            return Err(BridgeError::UnexpectedComponent {
                name: component.name.clone(),
                version: component.version.clone(),
            });
        }

        let outcome = self
            .substrate
            .restore(envelope, destination_generation, destination_fence)?;
        let migration = ChronosExecutionMigration::hydrate(&envelope.body.logical_state)?;
        Ok(RestoredMigration { outcome, migration })
    }

    /// End-to-end destination-side accept: restore the envelope via
    /// [`Self::restore_execution`] and hand the resulting migration to
    /// `dispatcher.resume_from_migration` — the ADR-0015 §Rollout S7
    /// follow-up (b) landing.
    ///
    /// Returns the substrate-side [`RestoreOutcome`] alongside the
    /// dispatcher's [`DispatcherReport`] so callers can log both the
    /// generation activation and the dispatch outcome from a single
    /// call site. The dispatcher's own audit sink emits the
    /// `wasmos.chronos.execution.resumed` event; this bridge does not
    /// double-audit.
    ///
    /// # Errors
    ///
    /// - [`ResumeError::Bridge`] on any envelope integrity / decode /
    ///   routing failure (same conditions as
    ///   [`Self::restore_execution`]).
    /// - [`ResumeError::Scheduler`] on any dispatcher-side failure
    ///   (missing parent job/occurrence, store error, terminal-state
    ///   migration, attempt-number conflict).
    pub fn restore_and_resume(
        &self,
        envelope: &ContinuityEnvelope,
        destination_generation: Generation,
        destination_fence: Option<&FenceGuard>,
        dispatcher: &Dispatcher,
    ) -> Result<(RestoreOutcome, DispatcherReport), ResumeError> {
        let restored =
            self.restore_execution(envelope, destination_generation, destination_fence)?;
        let request = restored.migration.to_resume_request();
        let report = dispatcher
            .resume_from_migration(request)
            .map_err(ResumeError::Scheduler)?;
        Ok((restored.outcome, report))
    }
}

/// Error returned by
/// [`ChronosContinuityBridge::restore_and_resume`] — the composed
/// substrate-restore + dispatcher-accept call.
///
/// Distinguishes envelope-level failures ([`BridgeError`], covering
/// integrity / generation / routing) from dispatcher-level failures
/// ([`SchedulerError`], covering missing parent rows on the
/// destination, attempt-number conflicts, store errors). Splitting
/// them at the type level keeps the caller's audit / retry decision
/// local to the failure class.
#[derive(Debug, thiserror::Error)]
pub enum ResumeError {
    /// The substrate rejected the envelope, or the envelope did not
    /// decode into a [`ChronosExecutionMigration`]. Wraps every
    /// [`BridgeError`] variant verbatim.
    #[error("continuity bridge: {0}")]
    Bridge(#[from] BridgeError),

    /// The destination dispatcher refused the migration payload —
    /// typically a missing parent job/occurrence, an attempt-number
    /// conflict against an existing row, a terminal-state migration,
    /// or a store-level failure.
    #[error("chronos dispatcher: {0}")]
    Scheduler(SchedulerError),
}

/// Successful destination-side outcome from
/// [`ChronosContinuityBridge::restore_execution`].
#[derive(Debug, Clone)]
pub struct RestoredMigration {
    /// The substrate-level outcome — new activated generation +
    /// per-effect reconciliations. Chronos-execution envelopes today
    /// declare no effects, so [`RestoreOutcome::reconciliations`] is
    /// empty; the field is preserved verbatim for a future revision
    /// that declares in-flight side effects.
    pub outcome: RestoreOutcome,

    /// The Chronos-side migration record — hand it to Chronos's
    /// destination-side wire-up (dispatcher accept path) to insert
    /// the Execution row and seed the cancel registry.
    pub migration: ChronosExecutionMigration,
}

// ---------------------------------------------------------------------
// Unit tests — record shape + Snapshotable round-trip in isolation.
// The full freeze / restore smoke lives in tests/migration_roundtrip.rs
// so it can exercise the bridge with realistic setup.
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;
    use wasmos_chronos::types::ExecutionState;

    fn sample_execution() -> Execution {
        Execution {
            id: Uuid::now_v7(),
            occurrence_id: Uuid::now_v7(),
            job_id: Uuid::now_v7(),
            state: ExecutionState::Running,
            attempt_count: 3,
            assigned_worker: None,
            claim_id: None,
            started_at: Some(Datetime::from_unix_secs(100)),
            completed_at: None,
            next_attempt_at: Some(Datetime::from_unix_secs(200)),
            result: None,
        }
    }

    #[test]
    fn from_execution_preserves_execution_id_and_attempt_number() {
        let exec = sample_execution();
        let migration =
            ChronosExecutionMigration::from_execution(&exec, false, Datetime::from_unix_secs(150));

        assert_eq!(migration.execution_id, exec.id);
        assert_eq!(migration.attempt_number, exec.attempt_count);
        assert_eq!(migration.occurrence_id, exec.occurrence_id);
        assert_eq!(migration.job_id, exec.job_id);
        assert_eq!(migration.state, exec.state);
        assert_eq!(migration.next_attempt_at, exec.next_attempt_at);
        assert!(!migration.cancel_requested);
        assert_eq!(migration.frozen_at, Datetime::from_unix_secs(150));
    }

    #[test]
    fn workload_id_maps_from_execution_id_verbatim() {
        let exec = sample_execution();
        let migration =
            ChronosExecutionMigration::from_execution(&exec, false, Datetime::from_unix_secs(0));
        assert_eq!(migration.workload_id().as_uuid(), &exec.id);
    }

    #[test]
    fn snapshotable_roundtrip_preserves_every_field() {
        let exec = sample_execution();
        let migration =
            ChronosExecutionMigration::from_execution(&exec, true, Datetime::from_unix_secs(999));

        let state = migration.snapshot_state();
        assert_eq!(state.version, ChronosExecutionMigration::CURRENT_VERSION);
        assert_eq!(state.encoding, LogicalEncoding::Json);

        let back = ChronosExecutionMigration::hydrate(&state).expect("hydrate should succeed");
        assert_eq!(back, migration);
    }

    #[test]
    fn hydrate_rejects_wrong_encoding() {
        let state = LogicalState::with_version(
            LogicalEncoding::Postcard,
            ChronosExecutionMigration::CURRENT_VERSION,
            vec![],
        );
        let err = ChronosExecutionMigration::hydrate(&state).unwrap_err();
        assert!(matches!(
            err,
            WorkloadDecodeError::EncodingMismatch { .. }
        ));
    }

    #[test]
    fn hydrate_rejects_wrong_version() {
        let state = LogicalState::with_version(LogicalEncoding::Json, 999, b"{}".to_vec());
        let err = ChronosExecutionMigration::hydrate(&state).unwrap_err();
        assert!(matches!(err, WorkloadDecodeError::UnsupportedVersion(999)));
    }

    #[test]
    fn hydrate_rejects_garbage_json() {
        let state = LogicalState::with_version(
            LogicalEncoding::Json,
            ChronosExecutionMigration::CURRENT_VERSION,
            b"not-a-json-object".to_vec(),
        );
        let err = ChronosExecutionMigration::hydrate(&state).unwrap_err();
        assert!(matches!(err, WorkloadDecodeError::Decode(_)));
    }

    #[test]
    fn workload_identity_is_stable() {
        // Regression pin: the component name / version are load-bearing
        // for the destination's routing gate in restore_execution.
        let id = ChronosExecutionMigration::workload_identity();
        assert_eq!(id.name, CHRONOS_EXECUTION_COMPONENT_NAME);
        assert_eq!(id.version, CHRONOS_EXECUTION_COMPONENT_VERSION);
    }
}
