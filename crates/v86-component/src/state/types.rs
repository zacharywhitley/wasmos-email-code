//! Core data types for the State / Snapshot / Replay Component.
//!
//! Pure data — every type in this module is serializable, cloneable,
//! and free of runtime state.  Phase 1 implements the taxonomy layer;
//! boot-ready / paused-runtime capture and restore paths land in
//! phases 2–5 (see [`super`] doc).
//!
//! ## §19 Q&A decisions locked in
//!
//! * **19.1 Snapshot granularity**: full-image only in v1.  Memory
//!   is one 64 MiB `Vec<u8>`; dirty-tracking requires v86-core hooks
//!   we don't have yet.
//! * **19.2 Device quiescence**: all devices must be at a pause
//!   boundary before capture — no in-place snapshots.  Devices
//!   that can't express a quiesced state declare
//!   [`DeviceStateParticipation::NoSnapshotSupport`].
//! * **19.3 Event ordering**: capture the dispatch router's
//!   `injected_events` queue verbatim + backend internal state.
//!   Replay eligibility stays at [`ReplayEligibility::CheckpointOnly`]
//!   until external input log capture lands (§11 / Phase 4).
//! * **19.4 Boot-ready boundary**: tight definition — after
//!   `controller.load_handoff` + `register_backend` + `apply_handoff`,
//!   **before** the first `run_slice` call.  Zero guest instructions
//!   retired.
//! * **19.5 Snapshot portability**: strictly backend-specific.
//!   `backend_id` pins the backend; restore refuses mismatches.

// ----------------------------------------------------------------
// Schema version
// ----------------------------------------------------------------

/// The canonical version of the state manifest / snapshot schema.
/// Bumped when the [`StateManifest`] / [`SnapshotDescriptor`] shape
/// changes in a backwards-incompatible way.
pub const STATE_SCHEMA_VERSION: u32 = 1;

// ----------------------------------------------------------------
// SnapshotClass
// ----------------------------------------------------------------

/// The formally defined cut through machine state at which a
/// snapshot was captured.  See §4.2.
///
/// Ordering, informally:
///
///   ManifestOnly  → smallest, most portable, purely declarative
///   BootReady     → includes handoff + initial memory
///   PausedRuntime → includes live CPU + memory at a pause
///   HaltedRuntime → live state after guest reached halt/shutdown
///   FaultedRuntime → live state captured near a fault
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash,
    serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum SnapshotClass {
    /// Declarative and resolved machine definition only — manifest,
    /// artifact hashes, policy summary.  No runtime state.
    ManifestOnly,
    /// Manifest + boot handoff + initial memory placement.
    /// Captured immediately after load_handoff but before any
    /// guest instructions have retired.
    BootReady,
    /// Live runtime state captured while the machine is paused at
    /// a safe boundary.
    PausedRuntime,
    /// Runtime state captured after the guest reached a clean
    /// halt / shutdown.
    HaltedRuntime,
    /// Runtime state captured at or near a fault boundary.
    FaultedRuntime,
}

impl SnapshotClass {
    pub const fn as_str(self) -> &'static str {
        match self {
            SnapshotClass::ManifestOnly => "manifest-only",
            SnapshotClass::BootReady => "boot-ready",
            SnapshotClass::PausedRuntime => "paused-runtime",
            SnapshotClass::HaltedRuntime => "halted-runtime",
            SnapshotClass::FaultedRuntime => "faulted-runtime",
        }
    }

    /// `true` for any class that includes live mutable runtime
    /// state (everything except `ManifestOnly` and `BootReady`).
    pub const fn is_runtime(self) -> bool {
        matches!(
            self,
            SnapshotClass::PausedRuntime
                | SnapshotClass::HaltedRuntime
                | SnapshotClass::FaultedRuntime
        )
    }

    /// `true` for classes that are pre-execution (no retired
    /// guest instructions at capture time).
    pub const fn is_pre_execution(self) -> bool {
        matches!(self, SnapshotClass::ManifestOnly | SnapshotClass::BootReady)
    }
}

impl std::fmt::Display for SnapshotClass {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

// ----------------------------------------------------------------
// ReplayEligibility
// ----------------------------------------------------------------

/// Classification of whether a machine execution can be reproduced
/// from a snapshot + input log combination.  See §4.3.
///
/// Per the §19.3 lock-in, the state component refuses to claim
/// `DeterministicReplayable` until external input log capture
/// lands (§11 / Phase 4).  Every v1 snapshot is at best
/// `CheckpointOnly`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash,
    serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum ReplayEligibility {
    /// Replay not supported.  The snapshot captures no state that
    /// would allow reproducing execution.
    NotReplayable,
    /// Snapshot can be restored for debugging / inspection but
    /// cannot drive execution forward deterministically.
    CheckpointOnly,
    /// Replay is possible when paired with a captured external
    /// input log — network frames, console input, wall-clock
    /// reads, etc.
    ReplayableWithInputLog,
    /// Strictly deterministic replay — no external input required.
    /// Reserved; not issued in v1.
    DeterministicReplayable,
}

impl ReplayEligibility {
    pub const fn as_str(self) -> &'static str {
        match self {
            ReplayEligibility::NotReplayable => "not-replayable",
            ReplayEligibility::CheckpointOnly => "checkpoint-only",
            ReplayEligibility::ReplayableWithInputLog => "replayable-with-input-log",
            ReplayEligibility::DeterministicReplayable => "deterministic-replayable",
        }
    }

    /// `true` if this eligibility class supports any form of
    /// replay (checkpoint, input-log, or deterministic).
    pub const fn is_replayable(self) -> bool {
        !matches!(self, ReplayEligibility::NotReplayable)
    }

    /// `true` if this eligibility requires an external input log
    /// to be attached for meaningful replay.
    pub const fn requires_input_log(self) -> bool {
        matches!(self, ReplayEligibility::ReplayableWithInputLog)
    }
}

impl std::fmt::Display for ReplayEligibility {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

// ----------------------------------------------------------------
// RestoreMode
// ----------------------------------------------------------------

/// How a restore operation should reconstruct the machine.
/// See §4.4 and §12.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash,
    serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum RestoreMode {
    /// Rebuild the machine assembly and re-run boot from the
    /// stored manifest.
    FromManifest,
    /// Reuse a pre-captured boot-ready snapshot.  Fastest
    /// reproducible starting point.
    FromBootReady,
    /// Restore from a captured paused / halted / faulted runtime
    /// snapshot.
    FromRuntimeSnapshot,
}

impl RestoreMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            RestoreMode::FromManifest => "from-manifest",
            RestoreMode::FromBootReady => "from-boot-ready",
            RestoreMode::FromRuntimeSnapshot => "from-runtime-snapshot",
        }
    }
}

impl std::fmt::Display for RestoreMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

// ----------------------------------------------------------------
// DeterminismClass
// ----------------------------------------------------------------

/// Honest classification of how deterministic a machine's
/// execution is.  See §14.1.
///
/// Note the difference between this and [`ReplayEligibility`]:
/// determinism is about *how the machine runs*, replay eligibility
/// is about *whether a snapshot can reproduce that run*.  A machine
/// may be `PinnedButInputDependent` yet a snapshot of it only
/// `CheckpointOnly`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash,
    serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum DeterminismClass {
    /// No additional determinism guarantees.
    BestEffort,
    /// Artifacts are pinned but wall-clock / network / random
    /// inputs are not captured.
    PinnedButInputDependent,
    /// Fully reproducible when paired with a captured input log.
    ReplayableWithCapturedInputs,
    /// Strictly deterministic end-to-end, no external input
    /// dependence.  Reserved; not issued in v1.
    StrictDeterministic,
}

impl DeterminismClass {
    pub const fn as_str(self) -> &'static str {
        match self {
            DeterminismClass::BestEffort => "best-effort",
            DeterminismClass::PinnedButInputDependent => "pinned-but-input-dependent",
            DeterminismClass::ReplayableWithCapturedInputs => {
                "replayable-with-captured-inputs"
            }
            DeterminismClass::StrictDeterministic => "strict-deterministic",
        }
    }
}

impl std::fmt::Display for DeterminismClass {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

// ----------------------------------------------------------------
// CompatibilityOutcome
// ----------------------------------------------------------------

/// The top-level result of a compatibility check.  See §9.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash,
    serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum CompatibilityOutcome {
    /// Snapshot is compatible with the target machine / backend.
    Compatible,
    /// Compatible but with non-fatal differences worth surfacing.
    CompatibleWithWarnings,
    /// Incompatible; restore would fail.
    Incompatible,
}

impl CompatibilityOutcome {
    pub const fn as_str(self) -> &'static str {
        match self {
            CompatibilityOutcome::Compatible => "compatible",
            CompatibilityOutcome::CompatibleWithWarnings => "compatible-with-warnings",
            CompatibilityOutcome::Incompatible => "incompatible",
        }
    }

    /// `true` when restore may proceed (Compatible or warnings).
    pub const fn is_ok(self) -> bool {
        matches!(
            self,
            CompatibilityOutcome::Compatible
                | CompatibilityOutcome::CompatibleWithWarnings
        )
    }
}

impl std::fmt::Display for CompatibilityOutcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

// ----------------------------------------------------------------
// DeviceStateParticipation
// ----------------------------------------------------------------

/// How a device contract participates in snapshot / replay.
/// See §10.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash,
    serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum DeviceStateParticipation {
    /// Device cannot be snapshotted.  Any snapshot covering this
    /// device's machine ends up at `NotReplayable`.
    NoSnapshotSupport,
    /// Device can capture its structural configuration but not
    /// its runtime mutable state (e.g. PCI config space only, not
    /// per-instance counters).
    StructuralSnapshotOnly,
    /// Device supports a full runtime snapshot + restore.
    RuntimeSnapshotSupported,
    /// Device produces output deterministically from captured
    /// external input — replay requires the input log for this
    /// device to be attached.
    ReplayRequiresInputCapture,
    /// Device state lives entirely in persistent storage (disk
    /// image, NVRAM blob) — snapshot is a reference to that
    /// storage rather than an in-memory capture.
    PersistenceBackedOnly,
}

impl DeviceStateParticipation {
    pub const fn as_str(self) -> &'static str {
        match self {
            DeviceStateParticipation::NoSnapshotSupport => "no-snapshot-support",
            DeviceStateParticipation::StructuralSnapshotOnly => "structural-snapshot-only",
            DeviceStateParticipation::RuntimeSnapshotSupported => {
                "runtime-snapshot-supported"
            }
            DeviceStateParticipation::ReplayRequiresInputCapture => {
                "replay-requires-input-capture"
            }
            DeviceStateParticipation::PersistenceBackedOnly => "persistence-backed-only",
        }
    }

    /// `true` if this device class supports any form of snapshot.
    pub const fn supports_snapshot(self) -> bool {
        !matches!(self, DeviceStateParticipation::NoSnapshotSupport)
    }
}

impl std::fmt::Display for DeviceStateParticipation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One device's snapshot participation declaration, as recorded on
/// a state manifest.
#[derive(
    Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize,
)]
pub struct DeviceParticipationEntry {
    pub device_id: String,
    pub participation: DeviceStateParticipation,
}

impl DeviceParticipationEntry {
    pub fn new(
        device_id: impl Into<String>,
        participation: DeviceStateParticipation,
    ) -> Self {
        Self {
            device_id: device_id.into(),
            participation,
        }
    }
}

// ----------------------------------------------------------------
// StateManifest
// ----------------------------------------------------------------

/// The state-level manifest that accompanies a snapshot.  See §13
/// and §21.3.1.
///
/// Distinct from [`crate::control::MachineManifest`] because this
/// captures a specific *state* of the machine — a snapshot class,
/// a replay classification, and the device participation at the
/// moment of capture — whereas the machine manifest describes
/// what was assembled.
#[derive(
    Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize,
)]
pub struct StateManifest {
    pub machine_id: String,
    /// Opaque reference back to the [`crate::control::MachineManifest`]
    /// this state was captured from.  Usually `logical_version=N`.
    pub machine_manifest_ref: String,
    pub snapshot_class: SnapshotClass,
    pub schema_version: u32,
    pub replay_eligibility: ReplayEligibility,
    pub determinism_class: DeterminismClass,
    pub device_participation: Vec<DeviceParticipationEntry>,
    /// References to any external input logs attached to this
    /// snapshot.  Empty when `replay_eligibility != ReplayableWithInputLog`.
    pub input_log_refs: Vec<String>,
    /// Free-form notes about compatibility / drift / nondeterminism.
    pub compatibility_notes: Vec<String>,
}

impl StateManifest {
    /// Build a minimal manifest with the required fields.  Fills
    /// `schema_version` with [`STATE_SCHEMA_VERSION`] and leaves
    /// device participation, input logs, and notes empty.
    pub fn new(
        machine_id: impl Into<String>,
        machine_manifest_ref: impl Into<String>,
        snapshot_class: SnapshotClass,
    ) -> Self {
        Self {
            machine_id: machine_id.into(),
            machine_manifest_ref: machine_manifest_ref.into(),
            snapshot_class,
            schema_version: STATE_SCHEMA_VERSION,
            replay_eligibility: default_eligibility_for(snapshot_class),
            determinism_class: DeterminismClass::BestEffort,
            device_participation: Vec::new(),
            input_log_refs: Vec::new(),
            compatibility_notes: Vec::new(),
        }
    }

    pub fn with_replay_eligibility(mut self, e: ReplayEligibility) -> Self {
        self.replay_eligibility = e;
        self
    }

    pub fn with_determinism_class(mut self, d: DeterminismClass) -> Self {
        self.determinism_class = d;
        self
    }

    pub fn with_device_participation(
        mut self,
        entry: DeviceParticipationEntry,
    ) -> Self {
        self.device_participation.push(entry);
        self
    }

    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        self.compatibility_notes.push(note.into());
        self
    }

    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    pub fn from_json(s: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(s)
    }
}

/// Default replay eligibility for a freshly-minted manifest of
/// the given snapshot class, per the §19.3 lock-in.
///
/// No snapshot class may claim `DeterministicReplayable` in v1;
/// callers must explicitly upgrade via [`StateManifest::with_replay_eligibility`]
/// if and only if they've also attached a valid input log.
const fn default_eligibility_for(class: SnapshotClass) -> ReplayEligibility {
    match class {
        SnapshotClass::ManifestOnly => ReplayEligibility::NotReplayable,
        SnapshotClass::BootReady => ReplayEligibility::CheckpointOnly,
        SnapshotClass::PausedRuntime => ReplayEligibility::CheckpointOnly,
        SnapshotClass::HaltedRuntime => ReplayEligibility::CheckpointOnly,
        SnapshotClass::FaultedRuntime => ReplayEligibility::CheckpointOnly,
    }
}

// ----------------------------------------------------------------
// SnapshotDescriptor
// ----------------------------------------------------------------

/// Metadata + storage reference for a captured snapshot.  See §21.3.2.
///
/// Does not inline the snapshot bytes — those live behind
/// `storage_ref`.  Phase 2+ will define a concrete storage backend;
/// for Phase 1 `storage_ref` is an opaque string.
#[derive(
    Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize,
)]
pub struct SnapshotDescriptor {
    pub snapshot_id: String,
    pub machine_id: String,
    pub snapshot_class: SnapshotClass,
    /// Free-form creation timestamp.  v1 stores a logical
    /// `"logical_version=N"` string; a later phase may switch to
    /// RFC 3339 wall-clock where deterministic capture isn't
    /// required.
    pub created_at: String,
    pub state_manifest: StateManifest,
    /// Opaque pointer to the snapshot payload — defined by the
    /// storage backend chosen in Phase 2+.
    pub storage_ref: String,
    /// Backend id the snapshot was captured from (§19.5 lock-in).
    /// Restore refuses mismatches.
    pub backend_id: String,
}

impl SnapshotDescriptor {
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    pub fn from_json(s: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(s)
    }
}

// ----------------------------------------------------------------
// SnapshotRequest / SnapshotResult
// ----------------------------------------------------------------

/// Caller input for a snapshot capture operation.  See §21.4 WIT
/// sketch.
#[derive(
    Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize,
)]
pub struct SnapshotRequest {
    pub machine_id: String,
    pub snapshot_class: SnapshotClass,
    /// When `true`, the snapshot manager should attach any
    /// currently-captured external input log to the snapshot so
    /// replay becomes possible.  Phase 1 types only — the actual
    /// log capture lands in Phase 4.
    pub include_input_log: bool,
}

impl SnapshotRequest {
    pub fn manifest_only(machine_id: impl Into<String>) -> Self {
        Self {
            machine_id: machine_id.into(),
            snapshot_class: SnapshotClass::ManifestOnly,
            include_input_log: false,
        }
    }

    pub fn boot_ready(machine_id: impl Into<String>) -> Self {
        Self {
            machine_id: machine_id.into(),
            snapshot_class: SnapshotClass::BootReady,
            include_input_log: false,
        }
    }
}

/// Structured return value of a snapshot capture.
#[derive(
    Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize,
)]
pub struct SnapshotResult {
    pub ok: bool,
    pub snapshot_id: Option<String>,
    pub state_manifest: Option<StateManifest>,
    pub diagnostics: Vec<String>,
}

impl SnapshotResult {
    pub fn success(snapshot_id: impl Into<String>, manifest: StateManifest) -> Self {
        Self {
            ok: true,
            snapshot_id: Some(snapshot_id.into()),
            state_manifest: Some(manifest),
            diagnostics: Vec::new(),
        }
    }

    pub fn failure(reason: impl Into<String>) -> Self {
        Self {
            ok: false,
            snapshot_id: None,
            state_manifest: None,
            diagnostics: vec![reason.into()],
        }
    }
}

// ----------------------------------------------------------------
// RestoreRequest
// ----------------------------------------------------------------

/// Caller input for a restore operation.  See §21.3.3.
#[derive(
    Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize,
)]
pub struct RestoreRequest {
    pub machine_id: String,
    pub restore_mode: RestoreMode,
    /// Identifier of the snapshot to restore from.  Required for
    /// `FromBootReady` / `FromRuntimeSnapshot`; `None` is legal
    /// for `FromManifest` when the control plane already has the
    /// manifest on hand.
    pub snapshot_ref: Option<String>,
    /// Free-form policy overrides — currently unused; reserved
    /// for Phase 2+ policy plumbing.
    pub policy_overrides: Vec<String>,
}

impl RestoreRequest {
    pub fn from_manifest(machine_id: impl Into<String>) -> Self {
        Self {
            machine_id: machine_id.into(),
            restore_mode: RestoreMode::FromManifest,
            snapshot_ref: None,
            policy_overrides: Vec::new(),
        }
    }

    pub fn from_boot_ready(
        machine_id: impl Into<String>,
        snapshot_id: impl Into<String>,
    ) -> Self {
        Self {
            machine_id: machine_id.into(),
            restore_mode: RestoreMode::FromBootReady,
            snapshot_ref: Some(snapshot_id.into()),
            policy_overrides: Vec::new(),
        }
    }

    pub fn from_runtime_snapshot(
        machine_id: impl Into<String>,
        snapshot_id: impl Into<String>,
    ) -> Self {
        Self {
            machine_id: machine_id.into(),
            restore_mode: RestoreMode::FromRuntimeSnapshot,
            snapshot_ref: Some(snapshot_id.into()),
            policy_overrides: Vec::new(),
        }
    }
}

// ----------------------------------------------------------------
// CompatibilityDecision
// ----------------------------------------------------------------

/// Structured result of a snapshot / restore compatibility check.
/// See §21.3.4.
#[derive(
    Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize,
)]
pub struct CompatibilityDecision {
    pub outcome: CompatibilityOutcome,
    pub warnings: Vec<String>,
    pub errors: Vec<String>,
    /// Names of required input logs for replay, if any.
    pub required_inputs: Vec<String>,
    /// Device-level constraints the caller must satisfy.
    pub device_constraints: Vec<String>,
}

impl CompatibilityDecision {
    pub fn compatible() -> Self {
        Self {
            outcome: CompatibilityOutcome::Compatible,
            warnings: Vec::new(),
            errors: Vec::new(),
            required_inputs: Vec::new(),
            device_constraints: Vec::new(),
        }
    }

    pub fn with_warning(mut self, w: impl Into<String>) -> Self {
        self.warnings.push(w.into());
        if self.outcome == CompatibilityOutcome::Compatible {
            self.outcome = CompatibilityOutcome::CompatibleWithWarnings;
        }
        self
    }

    pub fn with_error(mut self, e: impl Into<String>) -> Self {
        self.errors.push(e.into());
        self.outcome = CompatibilityOutcome::Incompatible;
        self
    }

    pub fn with_required_input(mut self, input: impl Into<String>) -> Self {
        self.required_inputs.push(input.into());
        self
    }

    pub fn is_ok(&self) -> bool {
        self.outcome.is_ok()
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // ---- SnapshotClass ----

    #[test]
    fn snapshot_class_labels() {
        assert_eq!(SnapshotClass::ManifestOnly.as_str(), "manifest-only");
        assert_eq!(SnapshotClass::BootReady.as_str(), "boot-ready");
        assert_eq!(SnapshotClass::PausedRuntime.to_string(), "paused-runtime");
    }

    #[test]
    fn snapshot_class_runtime_predicate() {
        assert!(!SnapshotClass::ManifestOnly.is_runtime());
        assert!(!SnapshotClass::BootReady.is_runtime());
        assert!(SnapshotClass::PausedRuntime.is_runtime());
        assert!(SnapshotClass::HaltedRuntime.is_runtime());
        assert!(SnapshotClass::FaultedRuntime.is_runtime());
    }

    #[test]
    fn snapshot_class_pre_execution_predicate() {
        assert!(SnapshotClass::ManifestOnly.is_pre_execution());
        assert!(SnapshotClass::BootReady.is_pre_execution());
        assert!(!SnapshotClass::PausedRuntime.is_pre_execution());
    }

    // ---- ReplayEligibility ----

    #[test]
    fn replay_eligibility_is_replayable() {
        assert!(!ReplayEligibility::NotReplayable.is_replayable());
        assert!(ReplayEligibility::CheckpointOnly.is_replayable());
        assert!(ReplayEligibility::ReplayableWithInputLog.is_replayable());
        assert!(ReplayEligibility::DeterministicReplayable.is_replayable());
    }

    #[test]
    fn replay_eligibility_requires_input_log() {
        assert!(!ReplayEligibility::CheckpointOnly.requires_input_log());
        assert!(ReplayEligibility::ReplayableWithInputLog.requires_input_log());
        assert!(!ReplayEligibility::DeterministicReplayable.requires_input_log());
    }

    // ---- RestoreMode ----

    #[test]
    fn restore_mode_labels() {
        assert_eq!(RestoreMode::FromManifest.as_str(), "from-manifest");
        assert_eq!(RestoreMode::FromBootReady.as_str(), "from-boot-ready");
        assert_eq!(
            RestoreMode::FromRuntimeSnapshot.as_str(),
            "from-runtime-snapshot"
        );
    }

    // ---- CompatibilityOutcome ----

    #[test]
    fn compatibility_outcome_is_ok() {
        assert!(CompatibilityOutcome::Compatible.is_ok());
        assert!(CompatibilityOutcome::CompatibleWithWarnings.is_ok());
        assert!(!CompatibilityOutcome::Incompatible.is_ok());
    }

    // ---- DeviceStateParticipation ----

    #[test]
    fn device_participation_supports_snapshot() {
        assert!(!DeviceStateParticipation::NoSnapshotSupport.supports_snapshot());
        assert!(DeviceStateParticipation::StructuralSnapshotOnly.supports_snapshot());
        assert!(DeviceStateParticipation::RuntimeSnapshotSupported.supports_snapshot());
        assert!(
            DeviceStateParticipation::ReplayRequiresInputCapture.supports_snapshot()
        );
        assert!(DeviceStateParticipation::PersistenceBackedOnly.supports_snapshot());
    }

    #[test]
    fn device_participation_entry_builder() {
        let e = DeviceParticipationEntry::new(
            "pit",
            DeviceStateParticipation::RuntimeSnapshotSupported,
        );
        assert_eq!(e.device_id, "pit");
        assert_eq!(
            e.participation,
            DeviceStateParticipation::RuntimeSnapshotSupported
        );
    }

    // ---- StateManifest ----

    #[test]
    fn state_manifest_defaults_to_locked_in_eligibility() {
        // Per §19.3 no v1 snapshot class gets DeterministicReplayable;
        // ManifestOnly is NotReplayable; everything else is
        // CheckpointOnly until an input log is attached.
        let m = StateManifest::new("m0", "logical_version=1", SnapshotClass::ManifestOnly);
        assert_eq!(m.replay_eligibility, ReplayEligibility::NotReplayable);

        let m =
            StateManifest::new("m0", "logical_version=1", SnapshotClass::BootReady);
        assert_eq!(m.replay_eligibility, ReplayEligibility::CheckpointOnly);

        let m = StateManifest::new(
            "m0",
            "logical_version=1",
            SnapshotClass::PausedRuntime,
        );
        assert_eq!(m.replay_eligibility, ReplayEligibility::CheckpointOnly);
    }

    #[test]
    fn state_manifest_schema_version_is_one() {
        let m = StateManifest::new("m0", "", SnapshotClass::ManifestOnly);
        assert_eq!(m.schema_version, STATE_SCHEMA_VERSION);
        assert_eq!(STATE_SCHEMA_VERSION, 1);
    }

    #[test]
    fn state_manifest_builder_methods() {
        let m = StateManifest::new("m0", "logical_version=1", SnapshotClass::BootReady)
            .with_replay_eligibility(ReplayEligibility::ReplayableWithInputLog)
            .with_determinism_class(DeterminismClass::ReplayableWithCapturedInputs)
            .with_device_participation(DeviceParticipationEntry::new(
                "pit",
                DeviceStateParticipation::RuntimeSnapshotSupported,
            ))
            .with_note("test note");
        assert_eq!(
            m.replay_eligibility,
            ReplayEligibility::ReplayableWithInputLog
        );
        assert_eq!(m.device_participation.len(), 1);
        assert_eq!(m.compatibility_notes, vec!["test note".to_string()]);
    }

    #[test]
    fn state_manifest_json_roundtrip() {
        let m = StateManifest::new(
            "m0",
            "logical_version=1",
            SnapshotClass::PausedRuntime,
        )
        .with_device_participation(DeviceParticipationEntry::new(
            "pit",
            DeviceStateParticipation::RuntimeSnapshotSupported,
        ))
        .with_note("captured at pause");
        let json = m.to_json().unwrap();
        assert!(json.contains("paused-runtime"));
        assert!(json.contains("\"schema_version\": 1"));
        let parsed = StateManifest::from_json(&json).unwrap();
        assert_eq!(parsed, m);
    }

    // ---- SnapshotDescriptor ----

    #[test]
    fn snapshot_descriptor_json_roundtrip() {
        let manifest =
            StateManifest::new("m0", "logical_version=1", SnapshotClass::BootReady);
        let desc = SnapshotDescriptor {
            snapshot_id: "snap-1".into(),
            machine_id: "m0".into(),
            snapshot_class: SnapshotClass::BootReady,
            created_at: "logical_version=1".into(),
            state_manifest: manifest,
            storage_ref: "mem://snap-1".into(),
            backend_id: "v86-core".into(),
        };
        let json = desc.to_json().unwrap();
        let parsed = SnapshotDescriptor::from_json(&json).unwrap();
        assert_eq!(parsed, desc);
    }

    // ---- SnapshotRequest ----

    #[test]
    fn snapshot_request_builders_set_class() {
        let r = SnapshotRequest::manifest_only("m0");
        assert_eq!(r.snapshot_class, SnapshotClass::ManifestOnly);
        assert!(!r.include_input_log);

        let r = SnapshotRequest::boot_ready("m0");
        assert_eq!(r.snapshot_class, SnapshotClass::BootReady);
    }

    // ---- SnapshotResult ----

    #[test]
    fn snapshot_result_success_and_failure() {
        let m =
            StateManifest::new("m0", "logical_version=1", SnapshotClass::BootReady);
        let s = SnapshotResult::success("snap-1", m.clone());
        assert!(s.ok);
        assert_eq!(s.snapshot_id.as_deref(), Some("snap-1"));
        assert_eq!(s.state_manifest.as_ref(), Some(&m));

        let f = SnapshotResult::failure("device not quiesced");
        assert!(!f.ok);
        assert!(f.snapshot_id.is_none());
        assert_eq!(f.diagnostics.len(), 1);
    }

    // ---- RestoreRequest ----

    #[test]
    fn restore_request_from_manifest_has_no_snapshot_ref() {
        let r = RestoreRequest::from_manifest("m0");
        assert_eq!(r.restore_mode, RestoreMode::FromManifest);
        assert!(r.snapshot_ref.is_none());
    }

    #[test]
    fn restore_request_from_snapshot_variants_carry_id() {
        let r = RestoreRequest::from_boot_ready("m0", "snap-1");
        assert_eq!(r.restore_mode, RestoreMode::FromBootReady);
        assert_eq!(r.snapshot_ref.as_deref(), Some("snap-1"));

        let r = RestoreRequest::from_runtime_snapshot("m0", "snap-2");
        assert_eq!(r.restore_mode, RestoreMode::FromRuntimeSnapshot);
        assert_eq!(r.snapshot_ref.as_deref(), Some("snap-2"));
    }

    // ---- CompatibilityDecision ----

    #[test]
    fn compatibility_decision_starts_compatible() {
        let d = CompatibilityDecision::compatible();
        assert_eq!(d.outcome, CompatibilityOutcome::Compatible);
        assert!(d.is_ok());
    }

    #[test]
    fn compatibility_decision_warning_upgrades_outcome() {
        let d = CompatibilityDecision::compatible().with_warning("minor drift");
        assert_eq!(d.outcome, CompatibilityOutcome::CompatibleWithWarnings);
        assert!(d.is_ok());
    }

    #[test]
    fn compatibility_decision_error_forces_incompatible() {
        let d = CompatibilityDecision::compatible()
            .with_warning("minor drift")
            .with_error("backend mismatch");
        assert_eq!(d.outcome, CompatibilityOutcome::Incompatible);
        assert!(!d.is_ok());
    }

    #[test]
    fn compatibility_decision_required_inputs_collect() {
        let d = CompatibilityDecision::compatible()
            .with_required_input("net-log-0")
            .with_required_input("console-log-0");
        assert_eq!(d.required_inputs.len(), 2);
    }

    // ---- DeterminismClass ----

    #[test]
    fn determinism_class_labels() {
        assert_eq!(DeterminismClass::BestEffort.as_str(), "best-effort");
        assert_eq!(
            DeterminismClass::PinnedButInputDependent.as_str(),
            "pinned-but-input-dependent"
        );
        assert_eq!(
            DeterminismClass::ReplayableWithCapturedInputs.as_str(),
            "replayable-with-captured-inputs"
        );
        assert_eq!(
            DeterminismClass::StrictDeterministic.as_str(),
            "strict-deterministic"
        );
    }
}
