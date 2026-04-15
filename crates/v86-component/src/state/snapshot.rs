//! Boot-ready snapshot capture and restore — Phase 2 of the
//! State / Snapshot / Replay Component.
//!
//! [`SnapshotManager`] owns an in-memory store of captured
//! snapshots keyed by snapshot id.  Phase 2 implements the
//! `BootReady` snapshot class — the cheapest high-value
//! checkpoint format per §18 — while Phase 3 will add
//! `PausedRuntime` capture on top of the same manager.
//!
//! ## Capture + restore flow
//!
//!   1. Control plane calls
//!      [`SnapshotManager::capture_boot_ready`] with the machine
//!      manifest + prepared boot handoff.  The manager produces
//!      a [`SnapshotDescriptor`] with a freshly generated
//!      snapshot id, stores the payload internally, and hands
//!      the descriptor back for indexing.
//!
//!   2. Later, control plane calls
//!      [`SnapshotManager::check_compatibility`] to verify the
//!      snapshot still lines up with the current machine.
//!      Compatibility considers schema version, backend id,
//!      snapshot class, and manifest machine id (§9).
//!
//!   3. If compatible, control plane calls
//!      [`SnapshotManager::restore_boot_ready`] to retrieve the
//!      stored [`BootReadyPayload`].  The caller is responsible
//!      for applying the payload's handoff via the
//!      backend-specific path (e.g. `unsafe boot::apply::apply_handoff`
//!      for v86-core) and resetting the substrate so the restored
//!      handoff takes effect.
//!
//! ## What Phase 2 does NOT do
//!
//!   * Serialize snapshots to disk — the store is in-memory only.
//!     Phase 5+ will add a persistent storage backend.
//!   * Capture runtime state — that's Phase 3.
//!   * Fully automate restore — the caller applies the handoff
//!     via the backend-specific path because the execution
//!     substrate's backend trait doesn't yet know how to
//!     re-apply a handoff on reset.

use std::collections::HashMap;

use crate::boot;
use crate::control;
use crate::substrate;

use super::compare::{compare_machine_manifests, ComparisonReport, DiffSeverity};
use super::types::{
    CompatibilityDecision, DeterminismClass, DeviceParticipationEntry,
    ReplayEligibility, SnapshotClass, SnapshotDescriptor, StateManifest,
    STATE_SCHEMA_VERSION,
};

// ----------------------------------------------------------------
// SnapshotError
// ----------------------------------------------------------------

/// Errors raised by the snapshot manager.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnapshotError {
    /// No snapshot with the given id is stored.
    NotFound { snapshot_id: String },
    /// Schema version drift — the stored snapshot predates the
    /// current [`STATE_SCHEMA_VERSION`].
    SchemaVersionMismatch { found: u32, expected: u32 },
    /// The snapshot was captured by a different backend than the
    /// target expects.  Per §19.5, snapshots are strictly
    /// backend-specific and cross-backend restore is refused.
    BackendMismatch { snapshot: String, target: String },
    /// The snapshot class doesn't match the operation — e.g. a
    /// runtime snapshot passed to a boot-ready restore path.
    IncompatibleClass {
        expected: SnapshotClass,
        found: SnapshotClass,
    },
    /// The snapshot is for a different machine than the target.
    MachineMismatch { snapshot: String, target: String },
    /// Attempting to store a snapshot with an id that already
    /// exists in the manager.
    AlreadyExists { snapshot_id: String },
}

impl std::fmt::Display for SnapshotError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound { snapshot_id } => {
                write!(f, "snapshot '{}' not found", snapshot_id)
            }
            Self::SchemaVersionMismatch { found, expected } => write!(
                f,
                "snapshot schema version {} does not match expected {}",
                found, expected
            ),
            Self::BackendMismatch { snapshot, target } => write!(
                f,
                "snapshot backend '{}' does not match target backend '{}'",
                snapshot, target
            ),
            Self::IncompatibleClass { expected, found } => write!(
                f,
                "snapshot class mismatch: expected {}, found {}",
                expected, found
            ),
            Self::MachineMismatch { snapshot, target } => write!(
                f,
                "snapshot machine '{}' does not match target machine '{}'",
                snapshot, target
            ),
            Self::AlreadyExists { snapshot_id } => {
                write!(f, "snapshot '{}' already exists", snapshot_id)
            }
        }
    }
}

impl std::error::Error for SnapshotError {}

// ----------------------------------------------------------------
// BootReadyPayload
// ----------------------------------------------------------------

/// The actual captured payload of a boot-ready snapshot.
///
/// Bytes live in memory inside the [`SnapshotManager`]; the
/// [`SnapshotDescriptor`] returned to callers only carries
/// metadata.  The payload is what [`SnapshotManager::restore_boot_ready`]
/// hands back when a restore is requested.
///
/// Not derived `PartialEq` because [`boot::BootHandoff`] lives in
/// a different crate module that doesn't derive it — the payload
/// is compared indirectly through its descriptor.
#[derive(Debug, Clone)]
pub struct BootReadyPayload {
    /// The boot handoff as it existed at capture time.  Cloned
    /// eagerly so subsequent mutations to the live
    /// [`control::LifecycleManager`] record don't affect the
    /// stored payload.
    pub handoff: boot::BootHandoff,
    /// A clone of the machine manifest in effect when the
    /// snapshot was captured.  Used for reproducibility and
    /// cross-checks at restore time.
    pub manifest: control::MachineManifest,
    /// Backend id at capture time (§19.5).
    pub backend_id: String,
}

// ----------------------------------------------------------------
// PausedRuntime payload + capture inputs
// ----------------------------------------------------------------

/// Caller-supplied runtime state for a paused-runtime capture.
///
/// Structured as a plain struct so the caller can collect the
/// pieces from multiple layers (substrate accounting, dispatch
/// router pending events, backend-serialized state) and hand
/// them to the snapshot manager in one call.
///
/// ## Per §19.2 (device quiescence)
///
/// The caller must ensure the machine is at a pause boundary
/// before collecting these values.  The snapshot manager trusts
/// the caller to have called `pause` on the lifecycle manager
/// first — attempting to capture a Running machine's state will
/// produce a torn snapshot with no safety net at this layer.
#[derive(Debug, Clone)]
pub struct PausedRuntimeInputs {
    /// Machine manifest in effect at capture time.
    pub manifest: control::MachineManifest,
    /// Cumulative substrate-level accounting (steps executed,
    /// events processed, faults raised, ...) at capture time.
    pub accounting: substrate::AccountingState,
    /// Snapshot of the dispatch router's pending event queue —
    /// interrupts and custom callbacks that haven't been
    /// delivered yet.  Cloned so the live router's queue stays
    /// intact for the running machine.
    pub pending_events: Vec<substrate::PendingEvent>,
    /// Opaque backend-serialized bytes produced by
    /// [`substrate::ExecutionBackend::snapshot`].  The state
    /// layer treats these as a black box; only the same backend
    /// at restore time can interpret them.  Empty for mock /
    /// test backends.
    pub backend_state: Vec<u8>,
    /// Per-device snapshot participation categories.  Callers
    /// read these from each device's contract at capture time
    /// and pass them through so the state manifest records an
    /// honest picture of what the snapshot actually covers.
    pub device_participation: Vec<DeviceParticipationEntry>,
    /// Optional id of a finalized [`super::input_log::InputLog`]
    /// that covers the inputs consumed up to the capture point.
    /// When `Some`, the resulting state manifest records the
    /// reference and upgrades its replay eligibility from
    /// `CheckpointOnly` to `ReplayableWithInputLog` and its
    /// determinism class from `BestEffort` to
    /// `ReplayableWithCapturedInputs`.
    pub input_log_ref: Option<String>,
}

/// The stored payload of a paused-runtime snapshot.
#[derive(Debug, Clone)]
pub struct PausedRuntimePayload {
    pub manifest: control::MachineManifest,
    pub backend_id: String,
    pub accounting: substrate::AccountingState,
    pub pending_events: Vec<substrate::PendingEvent>,
    pub backend_state: Vec<u8>,
}

// ----------------------------------------------------------------
// RestoreDiagnostics
// ----------------------------------------------------------------

/// Rich restore diagnostic report — Phase 5 addition.
///
/// Produced by [`SnapshotManager::restore_diagnostics`].  Where
/// [`CompatibilityDecision`] gives the pass/fail gate for the
/// restore path, `RestoreDiagnostics` is the explain-why wrapper
/// that carries the full picture of what's stored, what's
/// expected, and how the two differ.  Consumed by control plane
/// dumps, CLI diagnostics, and replay tooling.
#[derive(Debug, Clone)]
pub struct RestoreDiagnostics {
    pub snapshot_id: String,
    pub target_machine_id: String,
    pub target_backend_id: String,
    pub expected_class: SnapshotClass,
    /// `true` when the snapshot exists in the manager.  `false`
    /// means `decision` will also carry a "not found" error.
    pub present: bool,
    pub decision: CompatibilityDecision,
    /// Observed snapshot class — `None` when the snapshot is
    /// missing.
    pub class_observed: Option<SnapshotClass>,
    pub replay_eligibility: Option<ReplayEligibility>,
    pub determinism_class: Option<DeterminismClass>,
    pub input_log_refs: Vec<String>,
    /// Optional manifest-level comparison between the captured
    /// manifest and the caller-supplied target manifest.  `None`
    /// when the caller didn't pass a target manifest, or when
    /// the snapshot is missing.
    pub manifest_comparison: Option<ComparisonReport>,
}

impl RestoreDiagnostics {
    /// `true` when the snapshot is both present and the
    /// compatibility decision is clean — restore is safe to
    /// proceed.
    pub fn is_ready(&self) -> bool {
        self.present && self.decision.is_ok()
    }

    /// Flat list of blocking errors from the compatibility
    /// decision.  Empty when `is_ready()` is `true`.
    pub fn blocking_errors(&self) -> &[String] {
        &self.decision.errors
    }

    /// `true` when the manifest comparison, if present, has any
    /// error-severity diffs.  These are drifts that by themselves
    /// don't fail compatibility (machine id is already checked by
    /// the decision) but flag that the captured manifest no
    /// longer matches the live machine manifest closely enough
    /// for faithful restore.
    pub fn has_manifest_errors(&self) -> bool {
        self.manifest_comparison
            .as_ref()
            .map(|c| c.highest_severity() == Some(DiffSeverity::Error))
            .unwrap_or(false)
    }

    /// Human-readable one-line summary for diagnostics dumps.
    pub fn summary(&self) -> String {
        if !self.present {
            return format!(
                "snapshot '{}' not found (target machine '{}', backend '{}')",
                self.snapshot_id, self.target_machine_id, self.target_backend_id,
            );
        }
        if self.is_ready() {
            return format!(
                "snapshot '{}' ready to restore as {} on backend '{}'",
                self.snapshot_id, self.expected_class, self.target_backend_id,
            );
        }
        format!(
            "snapshot '{}' not ready: {} errors, {} warnings",
            self.snapshot_id,
            self.decision.errors.len(),
            self.decision.warnings.len(),
        )
    }
}

// ----------------------------------------------------------------
// SnapshotManager
// ----------------------------------------------------------------

/// In-memory snapshot store.  Phase 2 only holds `BootReady`
/// snapshots; Phase 3+ will expand to runtime classes without
/// reshaping the manager's public surface.
#[derive(Default)]
pub struct SnapshotManager {
    descriptors: HashMap<String, SnapshotDescriptor>,
    boot_ready_payloads: HashMap<String, BootReadyPayload>,
    paused_runtime_payloads: HashMap<String, PausedRuntimePayload>,
    /// Monotonic id counter used to synthesize unique snapshot
    /// ids when the caller doesn't supply one.
    next_id: u64,
}

impl SnapshotManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of snapshots currently stored.
    pub fn len(&self) -> usize {
        self.descriptors.len()
    }

    pub fn is_empty(&self) -> bool {
        self.descriptors.is_empty()
    }

    /// Return the descriptor for a stored snapshot, if any.
    pub fn descriptor(&self, snapshot_id: &str) -> Option<&SnapshotDescriptor> {
        self.descriptors.get(snapshot_id)
    }

    /// Return the stored payload (boot-ready variant) for a
    /// snapshot id, if any.
    pub fn boot_ready_payload(
        &self,
        snapshot_id: &str,
    ) -> Option<&BootReadyPayload> {
        self.boot_ready_payloads.get(snapshot_id)
    }

    /// Return the stored paused-runtime payload for a snapshot
    /// id, if any.
    pub fn paused_runtime_payload(
        &self,
        snapshot_id: &str,
    ) -> Option<&PausedRuntimePayload> {
        self.paused_runtime_payloads.get(snapshot_id)
    }

    /// Iterate over stored snapshot ids in insertion-agnostic
    /// order.  Useful for diagnostics dumps; callers that need
    /// a stable order should sort the output.
    pub fn snapshot_ids(&self) -> impl Iterator<Item = &String> {
        self.descriptors.keys()
    }

    /// Capture a boot-ready snapshot from a prepared
    /// [`boot::BootHandoff`] + [`control::MachineManifest`] pair.
    ///
    /// The caller passes the data explicitly so the snapshot
    /// manager stays independent of the control plane's
    /// internal record shape.  main.rs owns the live lifecycle
    /// manager and picks off the handoff + manifest before
    /// calling through.
    ///
    /// Returns the freshly built descriptor with a manager-
    /// generated snapshot id.  The payload is stored internally
    /// and retrievable via [`SnapshotManager::boot_ready_payload`].
    pub fn capture_boot_ready(
        &mut self,
        machine_id: &str,
        backend_id: &str,
        manifest: control::MachineManifest,
        handoff: boot::BootHandoff,
        device_participation: Vec<DeviceParticipationEntry>,
    ) -> Result<SnapshotDescriptor, SnapshotError> {
        let snapshot_id = self.next_snapshot_id(machine_id);
        if self.descriptors.contains_key(&snapshot_id) {
            return Err(SnapshotError::AlreadyExists { snapshot_id });
        }

        // Build the state manifest — default eligibility for
        // BootReady is CheckpointOnly per §19.3.
        let mut state_manifest = StateManifest::new(
            machine_id,
            format!("logical_version={}", manifest.logical_version),
            SnapshotClass::BootReady,
        );
        for entry in device_participation {
            state_manifest = state_manifest.with_device_participation(entry);
        }

        let descriptor = SnapshotDescriptor {
            snapshot_id: snapshot_id.clone(),
            machine_id: machine_id.into(),
            snapshot_class: SnapshotClass::BootReady,
            created_at: format!("logical_version={}", manifest.logical_version),
            state_manifest,
            storage_ref: format!("mem://{}", snapshot_id),
            backend_id: backend_id.into(),
        };

        let payload = BootReadyPayload {
            handoff,
            manifest,
            backend_id: backend_id.into(),
        };

        self.descriptors
            .insert(snapshot_id.clone(), descriptor.clone());
        self.boot_ready_payloads.insert(snapshot_id, payload);
        Ok(descriptor)
    }

    /// Capture a paused-runtime snapshot from caller-supplied
    /// runtime state.  Per §19.2 the caller is responsible for
    /// putting the machine at a pause boundary first; this method
    /// doesn't guard against torn captures.
    ///
    /// `inputs` carries everything that's layer-visible: the
    /// substrate's accounting state, the dispatch router's
    /// pending event queue, the backend's opaque serialized
    /// state, and the device participation declarations.
    /// Returns the freshly built descriptor with a manager-
    /// generated snapshot id.  The payload is stored internally
    /// and retrievable via
    /// [`SnapshotManager::paused_runtime_payload`].
    pub fn capture_paused_runtime(
        &mut self,
        machine_id: &str,
        backend_id: &str,
        inputs: PausedRuntimeInputs,
    ) -> Result<SnapshotDescriptor, SnapshotError> {
        let snapshot_id = self.next_snapshot_id(machine_id);
        if self.descriptors.contains_key(&snapshot_id) {
            return Err(SnapshotError::AlreadyExists { snapshot_id });
        }

        let PausedRuntimeInputs {
            manifest,
            accounting,
            pending_events,
            backend_state,
            device_participation,
            input_log_ref,
        } = inputs;

        let mut state_manifest = StateManifest::new(
            machine_id,
            format!("logical_version={}", manifest.logical_version),
            SnapshotClass::PausedRuntime,
        );
        for entry in device_participation {
            state_manifest = state_manifest.with_device_participation(entry);
        }

        // If an input log is attached at capture time, record it
        // on the manifest and upgrade eligibility + determinism
        // class per the §19.3 Phase 4 lock-in.
        if let Some(log_id) = input_log_ref {
            state_manifest.input_log_refs.push(log_id);
            state_manifest.replay_eligibility =
                ReplayEligibility::ReplayableWithInputLog;
            state_manifest.determinism_class =
                DeterminismClass::ReplayableWithCapturedInputs;
        }

        let descriptor = SnapshotDescriptor {
            snapshot_id: snapshot_id.clone(),
            machine_id: machine_id.into(),
            snapshot_class: SnapshotClass::PausedRuntime,
            created_at: format!("logical_version={}", manifest.logical_version),
            state_manifest,
            storage_ref: format!("mem://{}", snapshot_id),
            backend_id: backend_id.into(),
        };

        let payload = PausedRuntimePayload {
            manifest,
            backend_id: backend_id.into(),
            accounting,
            pending_events,
            backend_state,
        };

        self.descriptors
            .insert(snapshot_id.clone(), descriptor.clone());
        self.paused_runtime_payloads.insert(snapshot_id, payload);
        Ok(descriptor)
    }

    /// Check whether a stored snapshot is compatible with the
    /// specified target machine + backend via the **boot-ready**
    /// restore path.  Thin wrapper over
    /// [`SnapshotManager::check_compatibility_for_class`] that
    /// hard-codes `SnapshotClass::BootReady` — kept as a named
    /// entry point for callers migrated from Phase 2.
    pub fn check_compatibility(
        &self,
        snapshot_id: &str,
        target_machine_id: &str,
        target_backend_id: &str,
    ) -> CompatibilityDecision {
        self.check_compatibility_for_class(
            snapshot_id,
            SnapshotClass::BootReady,
            target_machine_id,
            target_backend_id,
        )
    }

    /// Generic compatibility check.  Verifies that a stored
    /// snapshot matches the given class, matches the target
    /// machine + backend, and uses the current
    /// [`STATE_SCHEMA_VERSION`].
    ///
    /// Checks performed (§9 subset relevant to Phase 2 + 3):
    ///   * snapshot exists
    ///   * schema version matches [`STATE_SCHEMA_VERSION`]
    ///   * backend id matches (§19.5 lock-in)
    ///   * snapshot class matches `expected_class`
    ///   * machine id matches the target
    pub fn check_compatibility_for_class(
        &self,
        snapshot_id: &str,
        expected_class: SnapshotClass,
        target_machine_id: &str,
        target_backend_id: &str,
    ) -> CompatibilityDecision {
        let Some(descriptor) = self.descriptors.get(snapshot_id) else {
            return CompatibilityDecision::compatible()
                .with_error(format!("snapshot '{}' not found", snapshot_id));
        };

        let mut decision = CompatibilityDecision::compatible();

        if descriptor.state_manifest.schema_version != STATE_SCHEMA_VERSION {
            decision = decision.with_error(format!(
                "schema version mismatch: snapshot {}, expected {}",
                descriptor.state_manifest.schema_version, STATE_SCHEMA_VERSION,
            ));
        }

        if descriptor.backend_id != target_backend_id {
            decision = decision.with_error(format!(
                "backend mismatch: snapshot '{}', target '{}'",
                descriptor.backend_id, target_backend_id,
            ));
        }

        if descriptor.snapshot_class != expected_class {
            decision = decision.with_error(format!(
                "snapshot class {} does not match expected {}",
                descriptor.snapshot_class, expected_class,
            ));
        }

        if descriptor.machine_id != target_machine_id {
            decision = decision.with_error(format!(
                "machine id mismatch: snapshot '{}', target '{}'",
                descriptor.machine_id, target_machine_id,
            ));
        }

        decision
    }

    /// Retrieve the boot-ready payload for restoration.
    ///
    /// Performs a compatibility check as a hard gate — any
    /// incompatibility returns [`SnapshotError`].  The caller
    /// then applies the returned [`BootReadyPayload::handoff`]
    /// to the backend (e.g. v86-core's globals via
    /// `unsafe boot::apply::apply_handoff`) and resets the
    /// substrate so the restored bytes take effect.
    ///
    /// Because the Phase 2 store is in-memory, the returned
    /// payload is a reference — callers that need an owned
    /// copy should clone it.
    pub fn restore_boot_ready(
        &self,
        snapshot_id: &str,
        target_machine_id: &str,
        target_backend_id: &str,
    ) -> Result<&BootReadyPayload, SnapshotError> {
        let decision = self.check_compatibility_for_class(
            snapshot_id,
            SnapshotClass::BootReady,
            target_machine_id,
            target_backend_id,
        );
        if !decision.is_ok() {
            return Err(compatibility_decision_to_error(snapshot_id, &decision));
        }

        self.boot_ready_payloads
            .get(snapshot_id)
            .ok_or_else(|| SnapshotError::NotFound {
                snapshot_id: snapshot_id.into(),
            })
    }

    /// Retrieve the paused-runtime payload for restoration.
    ///
    /// Same gating shape as [`SnapshotManager::restore_boot_ready`]
    /// — compatibility check on the way in, stored payload
    /// reference on the way out.  The caller applies the
    /// payload's `backend_state` via the backend-specific
    /// [`substrate::ExecutionBackend::restore`] path and replays
    /// the `pending_events` queue and accounting on top.
    pub fn restore_paused_runtime(
        &self,
        snapshot_id: &str,
        target_machine_id: &str,
        target_backend_id: &str,
    ) -> Result<&PausedRuntimePayload, SnapshotError> {
        let decision = self.check_compatibility_for_class(
            snapshot_id,
            SnapshotClass::PausedRuntime,
            target_machine_id,
            target_backend_id,
        );
        if !decision.is_ok() {
            return Err(compatibility_decision_to_error(snapshot_id, &decision));
        }

        self.paused_runtime_payloads
            .get(snapshot_id)
            .ok_or_else(|| SnapshotError::NotFound {
                snapshot_id: snapshot_id.into(),
            })
    }

    /// Attach an input log to an already-captured snapshot.
    /// Idempotent — attaching the same log id twice is a no-op.
    ///
    /// For runtime snapshot classes this upgrades both the
    /// replay eligibility (to `ReplayableWithInputLog`) and the
    /// determinism class (to `ReplayableWithCapturedInputs`).
    /// For pre-execution classes (`ManifestOnly` / `BootReady`)
    /// the log reference is recorded but eligibility stays
    /// unchanged — there's no runtime interval for the log to
    /// cover.  Callers that need the runtime-level upgrade
    /// should capture against a runtime class instead.
    pub fn attach_input_log(
        &mut self,
        snapshot_id: &str,
        log_id: impl Into<String>,
    ) -> Result<(), SnapshotError> {
        let descriptor = self.descriptors.get_mut(snapshot_id).ok_or_else(|| {
            SnapshotError::NotFound {
                snapshot_id: snapshot_id.into(),
            }
        })?;
        let log_id = log_id.into();
        if !descriptor.state_manifest.input_log_refs.contains(&log_id) {
            descriptor.state_manifest.input_log_refs.push(log_id);
        }
        if descriptor.snapshot_class.is_runtime() {
            descriptor.state_manifest.replay_eligibility =
                ReplayEligibility::ReplayableWithInputLog;
            descriptor.state_manifest.determinism_class =
                DeterminismClass::ReplayableWithCapturedInputs;
        }
        Ok(())
    }

    /// Produce a rich, structured restore diagnostic report for a
    /// stored snapshot.  Phase 5 addition — the plain
    /// [`SnapshotManager::check_compatibility_for_class`] check
    /// gives a pass/fail with a flat error list, but diagnostics
    /// surfaces everything downstream tooling needs to explain a
    /// restore refusal:
    ///
    ///   * whether the snapshot exists at all,
    ///   * the compatibility decision (errors + warnings),
    ///   * the observed snapshot class, replay eligibility, and
    ///     determinism class,
    ///   * the input-log refs attached to the snapshot,
    ///   * an optional manifest-level comparison between the
    ///     snapshot's captured manifest and a caller-supplied
    ///     current machine manifest (populated when
    ///     `target_manifest` is `Some`).
    ///
    /// Never errors — a missing snapshot just populates a
    /// `present: false` report with a "not found" compat error so
    /// callers that want to dump diagnostics for any id (including
    /// already-forgotten snapshots) can do so without branching.
    pub fn restore_diagnostics(
        &self,
        snapshot_id: &str,
        expected_class: SnapshotClass,
        target_machine_id: &str,
        target_backend_id: &str,
        target_manifest: Option<&control::MachineManifest>,
    ) -> RestoreDiagnostics {
        let decision = self.check_compatibility_for_class(
            snapshot_id,
            expected_class,
            target_machine_id,
            target_backend_id,
        );
        let descriptor = self.descriptors.get(snapshot_id);
        let present = descriptor.is_some();

        let (class_observed, replay_eligibility, determinism_class, input_log_refs) =
            if let Some(d) = descriptor {
                (
                    Some(d.snapshot_class),
                    Some(d.state_manifest.replay_eligibility),
                    Some(d.state_manifest.determinism_class),
                    d.state_manifest.input_log_refs.clone(),
                )
            } else {
                (None, None, None, Vec::new())
            };

        // If the caller provided a current target manifest and we
        // have a stored payload with a manifest, emit a manifest
        // comparison so diagnostics show exactly which machine
        // fields drifted since capture.
        let manifest_comparison = target_manifest.and_then(|target| {
            let captured = self
                .boot_ready_payloads
                .get(snapshot_id)
                .map(|p| &p.manifest)
                .or_else(|| {
                    self.paused_runtime_payloads
                        .get(snapshot_id)
                        .map(|p| &p.manifest)
                })?;
            Some(compare_machine_manifests(captured, target))
        });

        RestoreDiagnostics {
            snapshot_id: snapshot_id.into(),
            target_machine_id: target_machine_id.into(),
            target_backend_id: target_backend_id.into(),
            expected_class,
            present,
            decision,
            class_observed,
            replay_eligibility,
            determinism_class,
            input_log_refs,
            manifest_comparison,
        }
    }

    /// Forget a stored snapshot.  Returns `true` if the snapshot
    /// was present in any payload store.
    pub fn forget(&mut self, snapshot_id: &str) -> bool {
        let had_desc = self.descriptors.remove(snapshot_id).is_some();
        let had_boot = self.boot_ready_payloads.remove(snapshot_id).is_some();
        let had_paused = self
            .paused_runtime_payloads
            .remove(snapshot_id)
            .is_some();
        had_desc || had_boot || had_paused
    }

    // ---- internals ----

    fn next_snapshot_id(&mut self, machine_id: &str) -> String {
        self.next_id = self.next_id.saturating_add(1);
        format!("boot-ready-{}-{:04}", machine_id, self.next_id)
    }
}

/// Translate a failing compatibility decision into the most
/// specific [`SnapshotError`] we can.  Used on the restore hot
/// path so callers get typed errors instead of opaque strings.
fn compatibility_decision_to_error(
    snapshot_id: &str,
    decision: &CompatibilityDecision,
) -> SnapshotError {
    // Prefer the first error message so tests can pattern-match.
    if let Some(first) = decision.errors.first() {
        if first.contains("schema version mismatch") {
            return SnapshotError::SchemaVersionMismatch {
                found: 0,
                expected: STATE_SCHEMA_VERSION,
            };
        }
        if first.contains("backend mismatch") {
            return SnapshotError::BackendMismatch {
                snapshot: first.clone(),
                target: first.clone(),
            };
        }
        if first.contains("snapshot class") {
            // We don't retain the expected/found class here —
            // callers that need that detail should read
            // `decision.errors` directly instead of the
            // destructured SnapshotError.  Phase 3 keeps the
            // fields populated as best-effort so callers can
            // still pattern-match on the variant.
            return SnapshotError::IncompatibleClass {
                expected: SnapshotClass::BootReady,
                found: SnapshotClass::ManifestOnly,
            };
        }
        if first.contains("machine id mismatch") {
            return SnapshotError::MachineMismatch {
                snapshot: first.clone(),
                target: first.clone(),
            };
        }
        if first.contains("not found") {
            return SnapshotError::NotFound {
                snapshot_id: snapshot_id.into(),
            };
        }
    }
    SnapshotError::NotFound {
        snapshot_id: snapshot_id.into(),
    }
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::boot::{
        ArtifactType, BootHandoff, BootMetadata, CapabilitySet, CpuStartState,
        DeterminismMode, MemorySegment, TrustState,
    };
    use crate::control::{
        ArtifactHashEntry, MachineManifest, PersistencePolicy, SPEC_VERSION,
    };

    fn sample_handoff() -> BootHandoff {
        BootHandoff {
            cpu: CpuStartState::Reset,
            memory: vec![MemorySegment {
                guest_pa: 0x1_0000,
                data: vec![0x90u8; 16],
                artifact_id: Some("kernel".into()),
                writable: true,
                executable: true,
                tag: Some("kernel".into()),
            }],
            metadata: BootMetadata::default(),
            next_stage: None,
        }
    }

    fn sample_manifest(machine_id: &str, logical_version: u64) -> MachineManifest {
        MachineManifest {
            machine_id: machine_id.into(),
            spec_version: SPEC_VERSION,
            resolved_profile_id: "linux-direct-v1".into(),
            resolved_profile_version: 1,
            resolved_provider_id: "linux-direct-v1".into(),
            artifact_hashes: vec![ArtifactHashEntry {
                artifact_id: "kernel".into(),
                artifact_type: ArtifactType::LinuxKernel,
                size_bytes: 16,
                content_hash: Some("sha256:abc".into()),
                trust_state: TrustState::Verified,
            }],
            attached_devices: vec![],
            effective_capabilities: CapabilitySet::default(),
            persistence_summary: PersistencePolicy::default(),
            determinism_summary: DeterminismMode::BestEffort,
            warnings: vec![],
            logical_version,
        }
    }

    fn captured_snapshot(
        mgr: &mut SnapshotManager,
        machine_id: &str,
        backend_id: &str,
    ) -> SnapshotDescriptor {
        mgr.capture_boot_ready(
            machine_id,
            backend_id,
            sample_manifest(machine_id, 1),
            sample_handoff(),
            vec![],
        )
        .expect("capture should succeed")
    }

    // ---- capture ----

    #[test]
    fn capture_populates_descriptor_and_payload() {
        let mut mgr = SnapshotManager::new();
        let desc = captured_snapshot(&mut mgr, "m0", "v86-core");
        assert_eq!(desc.machine_id, "m0");
        assert_eq!(desc.backend_id, "v86-core");
        assert_eq!(desc.snapshot_class, SnapshotClass::BootReady);
        assert!(desc.snapshot_id.starts_with("boot-ready-m0-"));
        assert_eq!(mgr.len(), 1);
        assert!(mgr.boot_ready_payload(&desc.snapshot_id).is_some());
    }

    #[test]
    fn capture_uses_boot_ready_class_default_eligibility() {
        use super::super::types::ReplayEligibility;
        let mut mgr = SnapshotManager::new();
        let desc = captured_snapshot(&mut mgr, "m0", "v86-core");
        assert_eq!(
            desc.state_manifest.replay_eligibility,
            ReplayEligibility::CheckpointOnly
        );
    }

    #[test]
    fn capture_generates_unique_ids() {
        let mut mgr = SnapshotManager::new();
        let d1 = captured_snapshot(&mut mgr, "m0", "v86-core");
        let d2 = captured_snapshot(&mut mgr, "m0", "v86-core");
        assert_ne!(d1.snapshot_id, d2.snapshot_id);
        assert_eq!(mgr.len(), 2);
    }

    #[test]
    fn capture_stores_manifest_and_handoff_snapshot() {
        let mut mgr = SnapshotManager::new();
        let desc = captured_snapshot(&mut mgr, "m0", "v86-core");
        let payload = mgr.boot_ready_payload(&desc.snapshot_id).unwrap();
        assert_eq!(payload.manifest.logical_version, 1);
        assert_eq!(payload.handoff.memory.len(), 1);
        assert_eq!(payload.handoff.memory[0].data.len(), 16);
        assert_eq!(payload.backend_id, "v86-core");
    }

    // ---- compatibility ----

    #[test]
    fn compatibility_ok_on_matching_target() {
        let mut mgr = SnapshotManager::new();
        let desc = captured_snapshot(&mut mgr, "m0", "v86-core");
        let decision = mgr.check_compatibility(&desc.snapshot_id, "m0", "v86-core");
        assert!(decision.is_ok());
        assert_eq!(decision.errors.len(), 0);
    }

    #[test]
    fn compatibility_fails_on_unknown_snapshot() {
        let mgr = SnapshotManager::new();
        let decision = mgr.check_compatibility("ghost", "m0", "v86-core");
        assert!(!decision.is_ok());
        assert!(decision.errors[0].contains("not found"));
    }

    #[test]
    fn compatibility_fails_on_backend_mismatch() {
        let mut mgr = SnapshotManager::new();
        let desc = captured_snapshot(&mut mgr, "m0", "v86-core");
        let decision =
            mgr.check_compatibility(&desc.snapshot_id, "m0", "different-backend");
        assert!(!decision.is_ok());
        assert!(decision.errors[0].contains("backend mismatch"));
    }

    #[test]
    fn compatibility_fails_on_machine_mismatch() {
        let mut mgr = SnapshotManager::new();
        let desc = captured_snapshot(&mut mgr, "m0", "v86-core");
        let decision =
            mgr.check_compatibility(&desc.snapshot_id, "m1", "v86-core");
        assert!(!decision.is_ok());
        assert!(decision.errors[0].contains("machine id mismatch"));
    }

    // ---- restore ----

    #[test]
    fn restore_returns_payload_on_happy_path() {
        let mut mgr = SnapshotManager::new();
        let desc = captured_snapshot(&mut mgr, "m0", "v86-core");
        let payload = mgr
            .restore_boot_ready(&desc.snapshot_id, "m0", "v86-core")
            .unwrap();
        assert_eq!(payload.manifest.machine_id, "m0");
        assert_eq!(payload.handoff.memory.len(), 1);
    }

    #[test]
    fn restore_refuses_backend_mismatch() {
        let mut mgr = SnapshotManager::new();
        let desc = captured_snapshot(&mut mgr, "m0", "v86-core");
        let err = mgr
            .restore_boot_ready(&desc.snapshot_id, "m0", "other")
            .unwrap_err();
        assert!(matches!(err, SnapshotError::BackendMismatch { .. }));
    }

    #[test]
    fn restore_refuses_machine_mismatch() {
        let mut mgr = SnapshotManager::new();
        let desc = captured_snapshot(&mut mgr, "m0", "v86-core");
        let err = mgr
            .restore_boot_ready(&desc.snapshot_id, "m1", "v86-core")
            .unwrap_err();
        assert!(matches!(err, SnapshotError::MachineMismatch { .. }));
    }

    #[test]
    fn restore_refuses_unknown_snapshot_id() {
        let mgr = SnapshotManager::new();
        let err = mgr
            .restore_boot_ready("ghost", "m0", "v86-core")
            .unwrap_err();
        assert!(matches!(err, SnapshotError::NotFound { .. }));
    }

    // ---- forget ----

    #[test]
    fn forget_removes_snapshot() {
        let mut mgr = SnapshotManager::new();
        let desc = captured_snapshot(&mut mgr, "m0", "v86-core");
        assert!(mgr.forget(&desc.snapshot_id));
        assert_eq!(mgr.len(), 0);
        assert!(mgr.descriptor(&desc.snapshot_id).is_none());
        // Second forget is a no-op returning false.
        assert!(!mgr.forget(&desc.snapshot_id));
    }

    // ---- descriptor / payload accessors ----

    #[test]
    fn descriptor_returns_none_for_unknown() {
        let mgr = SnapshotManager::new();
        assert!(mgr.descriptor("ghost").is_none());
    }

    #[test]
    fn snapshot_ids_iterates_all() {
        let mut mgr = SnapshotManager::new();
        captured_snapshot(&mut mgr, "m0", "v86-core");
        captured_snapshot(&mut mgr, "m0", "v86-core");
        captured_snapshot(&mut mgr, "m1", "v86-core");
        let mut ids: Vec<_> = mgr.snapshot_ids().cloned().collect();
        ids.sort();
        assert_eq!(ids.len(), 3);
    }

    // ---- Phase 3: paused-runtime capture + restore ----

    fn sample_paused_inputs(machine_id: &str) -> PausedRuntimeInputs {
        use super::super::types::DeviceStateParticipation;
        PausedRuntimeInputs {
            manifest: sample_manifest(machine_id, 2),
            accounting: substrate::AccountingState {
                steps_executed: 100_000,
                interrupts_delivered: 42,
                faults_raised: 0,
                elapsed_virtual_ticks: 1000,
                last_stop_reason: Some(substrate::StopReason::Paused),
            },
            pending_events: vec![
                substrate::PendingEvent::interrupt(11),
                substrate::PendingEvent::custom("ide0", "media-changed"),
            ],
            backend_state: vec![0xDE, 0xAD, 0xBE, 0xEF],
            device_participation: vec![
                DeviceParticipationEntry::new(
                    "pit",
                    DeviceStateParticipation::RuntimeSnapshotSupported,
                ),
            ],
            input_log_ref: None,
        }
    }

    #[test]
    fn paused_runtime_capture_populates_descriptor_and_payload() {
        use super::super::types::ReplayEligibility;
        let mut mgr = SnapshotManager::new();
        let desc = mgr
            .capture_paused_runtime(
                "m0",
                "v86-core",
                sample_paused_inputs("m0"),
            )
            .unwrap();
        assert_eq!(desc.snapshot_class, SnapshotClass::PausedRuntime);
        assert_eq!(desc.machine_id, "m0");
        assert_eq!(desc.backend_id, "v86-core");
        // Default eligibility for runtime snapshots is CheckpointOnly
        // (§19.3 — no v1 snapshot claims DeterministicReplayable).
        assert_eq!(
            desc.state_manifest.replay_eligibility,
            ReplayEligibility::CheckpointOnly
        );
        assert_eq!(desc.state_manifest.device_participation.len(), 1);

        let payload = mgr.paused_runtime_payload(&desc.snapshot_id).unwrap();
        assert_eq!(payload.backend_id, "v86-core");
        assert_eq!(payload.accounting.steps_executed, 100_000);
        assert_eq!(payload.pending_events.len(), 2);
        assert_eq!(payload.backend_state, vec![0xDE, 0xAD, 0xBE, 0xEF]);
    }

    #[test]
    fn paused_runtime_restore_happy_path() {
        let mut mgr = SnapshotManager::new();
        let desc = mgr
            .capture_paused_runtime(
                "m0",
                "v86-core",
                sample_paused_inputs("m0"),
            )
            .unwrap();
        let payload = mgr
            .restore_paused_runtime(&desc.snapshot_id, "m0", "v86-core")
            .unwrap();
        assert_eq!(payload.accounting.interrupts_delivered, 42);
    }

    #[test]
    fn paused_runtime_restore_refuses_backend_mismatch() {
        let mut mgr = SnapshotManager::new();
        let desc = mgr
            .capture_paused_runtime(
                "m0",
                "v86-core",
                sample_paused_inputs("m0"),
            )
            .unwrap();
        let err = mgr
            .restore_paused_runtime(&desc.snapshot_id, "m0", "other-core")
            .unwrap_err();
        assert!(matches!(err, SnapshotError::BackendMismatch { .. }));
    }

    #[test]
    fn restore_boot_ready_refuses_paused_runtime_snapshot() {
        // Cross-class restore must fail: a paused-runtime
        // snapshot can't be restored via the boot-ready path.
        let mut mgr = SnapshotManager::new();
        let desc = mgr
            .capture_paused_runtime(
                "m0",
                "v86-core",
                sample_paused_inputs("m0"),
            )
            .unwrap();
        let err = mgr
            .restore_boot_ready(&desc.snapshot_id, "m0", "v86-core")
            .unwrap_err();
        assert!(matches!(err, SnapshotError::IncompatibleClass { .. }));
    }

    #[test]
    fn restore_paused_runtime_refuses_boot_ready_snapshot() {
        let mut mgr = SnapshotManager::new();
        let desc = captured_snapshot(&mut mgr, "m0", "v86-core");
        let err = mgr
            .restore_paused_runtime(&desc.snapshot_id, "m0", "v86-core")
            .unwrap_err();
        assert!(matches!(err, SnapshotError::IncompatibleClass { .. }));
    }

    #[test]
    fn forget_removes_paused_runtime_snapshot() {
        let mut mgr = SnapshotManager::new();
        let desc = mgr
            .capture_paused_runtime(
                "m0",
                "v86-core",
                sample_paused_inputs("m0"),
            )
            .unwrap();
        assert!(mgr.forget(&desc.snapshot_id));
        assert!(mgr.paused_runtime_payload(&desc.snapshot_id).is_none());
        assert!(mgr.descriptor(&desc.snapshot_id).is_none());
    }

    #[test]
    fn check_compatibility_for_class_rejects_class_mismatch() {
        let mut mgr = SnapshotManager::new();
        let desc = captured_snapshot(&mut mgr, "m0", "v86-core");
        let decision = mgr.check_compatibility_for_class(
            &desc.snapshot_id,
            SnapshotClass::PausedRuntime,
            "m0",
            "v86-core",
        );
        assert!(!decision.is_ok());
        assert!(decision.errors[0].contains("snapshot class"));
    }

    #[test]
    fn paused_runtime_payload_preserves_pending_events_order() {
        let mut mgr = SnapshotManager::new();
        let desc = mgr
            .capture_paused_runtime(
                "m0",
                "v86-core",
                sample_paused_inputs("m0"),
            )
            .unwrap();
        let payload = mgr.paused_runtime_payload(&desc.snapshot_id).unwrap();
        // First event should be the interrupt; second should be the custom.
        match &payload.pending_events[0] {
            substrate::PendingEvent::Interrupt(pi) => assert_eq!(pi.irq, 11),
            _ => panic!("expected Interrupt first"),
        }
        match &payload.pending_events[1] {
            substrate::PendingEvent::Custom { source, kind } => {
                assert_eq!(source, "ide0");
                assert_eq!(kind, "media-changed");
            }
            _ => panic!("expected Custom second"),
        }
    }

    // ---- Phase 4: input log integration ----

    use super::super::types::ReplayEligibility;

    #[test]
    fn paused_runtime_capture_without_log_stays_checkpoint_only() {
        let mut mgr = SnapshotManager::new();
        let desc = mgr
            .capture_paused_runtime(
                "m0",
                "v86-core",
                sample_paused_inputs("m0"),
            )
            .unwrap();
        assert_eq!(
            desc.state_manifest.replay_eligibility,
            ReplayEligibility::CheckpointOnly
        );
        assert!(desc.state_manifest.input_log_refs.is_empty());
    }

    #[test]
    fn paused_runtime_capture_with_log_upgrades_eligibility() {
        let mut mgr = SnapshotManager::new();
        let mut inputs = sample_paused_inputs("m0");
        inputs.input_log_ref = Some("input-log-m0-0001".into());
        let desc = mgr
            .capture_paused_runtime("m0", "v86-core", inputs)
            .unwrap();
        assert_eq!(
            desc.state_manifest.replay_eligibility,
            ReplayEligibility::ReplayableWithInputLog
        );
        assert_eq!(
            desc.state_manifest.determinism_class,
            super::super::types::DeterminismClass::ReplayableWithCapturedInputs
        );
        assert_eq!(desc.state_manifest.input_log_refs.len(), 1);
        assert_eq!(
            desc.state_manifest.input_log_refs[0],
            "input-log-m0-0001"
        );
    }

    #[test]
    fn attach_input_log_upgrades_runtime_snapshot() {
        let mut mgr = SnapshotManager::new();
        let desc = mgr
            .capture_paused_runtime(
                "m0",
                "v86-core",
                sample_paused_inputs("m0"),
            )
            .unwrap();
        assert_eq!(
            desc.state_manifest.replay_eligibility,
            ReplayEligibility::CheckpointOnly
        );
        mgr.attach_input_log(&desc.snapshot_id, "input-log-m0-0001")
            .unwrap();
        let upgraded = mgr.descriptor(&desc.snapshot_id).unwrap();
        assert_eq!(
            upgraded.state_manifest.replay_eligibility,
            ReplayEligibility::ReplayableWithInputLog
        );
        assert_eq!(upgraded.state_manifest.input_log_refs.len(), 1);
    }

    #[test]
    fn attach_input_log_on_boot_ready_records_ref_without_upgrading() {
        let mut mgr = SnapshotManager::new();
        let desc = captured_snapshot(&mut mgr, "m0", "v86-core");
        mgr.attach_input_log(&desc.snapshot_id, "input-log-m0-0001")
            .unwrap();
        let updated = mgr.descriptor(&desc.snapshot_id).unwrap();
        assert_eq!(updated.state_manifest.input_log_refs.len(), 1);
        // Boot-ready eligibility stays CheckpointOnly — no
        // runtime interval for the log to cover.
        assert_eq!(
            updated.state_manifest.replay_eligibility,
            ReplayEligibility::CheckpointOnly
        );
    }

    #[test]
    fn attach_input_log_unknown_snapshot_fails() {
        let mut mgr = SnapshotManager::new();
        let err = mgr.attach_input_log("ghost", "log-1").unwrap_err();
        assert!(matches!(err, SnapshotError::NotFound { .. }));
    }

    #[test]
    fn attach_input_log_idempotent() {
        let mut mgr = SnapshotManager::new();
        let desc = mgr
            .capture_paused_runtime(
                "m0",
                "v86-core",
                sample_paused_inputs("m0"),
            )
            .unwrap();
        mgr.attach_input_log(&desc.snapshot_id, "log-1").unwrap();
        mgr.attach_input_log(&desc.snapshot_id, "log-1").unwrap();
        let updated = mgr.descriptor(&desc.snapshot_id).unwrap();
        assert_eq!(updated.state_manifest.input_log_refs.len(), 1);
    }

    // ---- device participation propagates into state manifest ----

    #[test]
    fn capture_records_device_participation() {
        use super::super::types::DeviceStateParticipation;
        let mut mgr = SnapshotManager::new();
        let desc = mgr
            .capture_boot_ready(
                "m0",
                "v86-core",
                sample_manifest("m0", 1),
                sample_handoff(),
                vec![
                    DeviceParticipationEntry::new(
                        "pit",
                        DeviceStateParticipation::RuntimeSnapshotSupported,
                    ),
                    DeviceParticipationEntry::new(
                        "rtc",
                        DeviceStateParticipation::PersistenceBackedOnly,
                    ),
                ],
            )
            .unwrap();
        assert_eq!(desc.state_manifest.device_participation.len(), 2);
        assert_eq!(
            desc.state_manifest.device_participation[0].device_id,
            "pit"
        );
    }

    // ---- Phase 4: captured snapshot with input log round-trips ----

    // ---- Phase 5: RestoreDiagnostics ----

    #[test]
    fn restore_diagnostics_missing_snapshot_is_not_present() {
        let mgr = SnapshotManager::new();
        let diag = mgr.restore_diagnostics(
            "ghost",
            SnapshotClass::BootReady,
            "m0",
            "v86-core",
            None,
        );
        assert!(!diag.present);
        assert!(!diag.is_ready());
        assert!(diag.summary().contains("not found"));
        assert!(diag.class_observed.is_none());
        assert!(diag.manifest_comparison.is_none());
    }

    #[test]
    fn restore_diagnostics_happy_path_is_ready() {
        let mut mgr = SnapshotManager::new();
        let desc = captured_snapshot(&mut mgr, "m0", "v86-core");
        let diag = mgr.restore_diagnostics(
            &desc.snapshot_id,
            SnapshotClass::BootReady,
            "m0",
            "v86-core",
            None,
        );
        assert!(diag.present);
        assert!(diag.is_ready());
        assert_eq!(diag.class_observed, Some(SnapshotClass::BootReady));
        assert!(diag.blocking_errors().is_empty());
        assert!(diag.summary().contains("ready"));
    }

    #[test]
    fn restore_diagnostics_backend_mismatch_records_errors() {
        let mut mgr = SnapshotManager::new();
        let desc = captured_snapshot(&mut mgr, "m0", "v86-core");
        let diag = mgr.restore_diagnostics(
            &desc.snapshot_id,
            SnapshotClass::BootReady,
            "m0",
            "other-core",
            None,
        );
        assert!(diag.present);
        assert!(!diag.is_ready());
        assert!(diag
            .blocking_errors()
            .iter()
            .any(|e| e.contains("backend mismatch")));
    }

    #[test]
    fn restore_diagnostics_with_target_manifest_emits_comparison() {
        let mut mgr = SnapshotManager::new();
        let desc = captured_snapshot(&mut mgr, "m0", "v86-core");
        // Drift the target manifest: bump logical version + change
        // profile version.  Profile version is an Error diff;
        // logical version is Info.
        let mut target = sample_manifest("m0", 2);
        target.resolved_profile_version = 7;
        let diag = mgr.restore_diagnostics(
            &desc.snapshot_id,
            SnapshotClass::BootReady,
            "m0",
            "v86-core",
            Some(&target),
        );
        let cmp = diag.manifest_comparison.as_ref().unwrap();
        assert!(!cmp.is_identical());
        assert!(cmp.diffs.iter().any(|d| d.kind == "profile-version"));
        assert!(cmp.diffs.iter().any(|d| d.kind == "logical-version"));
        assert!(diag.has_manifest_errors());
    }

    #[test]
    fn restore_diagnostics_records_input_log_refs() {
        let mut mgr = SnapshotManager::new();
        let mut inputs = sample_paused_inputs("m0");
        inputs.input_log_ref = Some("input-log-m0-0042".into());
        let desc = mgr
            .capture_paused_runtime("m0", "v86-core", inputs)
            .unwrap();
        let diag = mgr.restore_diagnostics(
            &desc.snapshot_id,
            SnapshotClass::PausedRuntime,
            "m0",
            "v86-core",
            None,
        );
        assert!(diag.is_ready());
        assert_eq!(diag.input_log_refs, vec!["input-log-m0-0042".to_string()]);
        assert_eq!(
            diag.replay_eligibility,
            Some(ReplayEligibility::ReplayableWithInputLog),
        );
    }

    #[test]
    fn state_manifest_with_input_log_roundtrips_json() {
        let mut mgr = SnapshotManager::new();
        let mut inputs = sample_paused_inputs("m0");
        inputs.input_log_ref = Some("input-log-m0-0042".into());
        let desc = mgr
            .capture_paused_runtime("m0", "v86-core", inputs)
            .unwrap();
        let json = desc.state_manifest.to_json().unwrap();
        assert!(json.contains("replayable-with-input-log"));
        assert!(json.contains("input-log-m0-0042"));
        let parsed = super::super::StateManifest::from_json(&json).unwrap();
        assert_eq!(parsed, desc.state_manifest);
    }
}
