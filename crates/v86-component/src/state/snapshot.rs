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

use super::types::{
    CompatibilityDecision, DeviceParticipationEntry, SnapshotClass,
    SnapshotDescriptor, StateManifest, STATE_SCHEMA_VERSION,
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
// SnapshotManager
// ----------------------------------------------------------------

/// In-memory snapshot store.  Phase 2 only holds `BootReady`
/// snapshots; Phase 3+ will expand to runtime classes without
/// reshaping the manager's public surface.
#[derive(Default)]
pub struct SnapshotManager {
    descriptors: HashMap<String, SnapshotDescriptor>,
    payloads: HashMap<String, BootReadyPayload>,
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
    /// snapshot id, if any.  Phase 3 will add
    /// `runtime_payload` alongside this.
    pub fn boot_ready_payload(
        &self,
        snapshot_id: &str,
    ) -> Option<&BootReadyPayload> {
        self.payloads.get(snapshot_id)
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
        self.payloads.insert(snapshot_id, payload);
        Ok(descriptor)
    }

    /// Check whether a stored snapshot is compatible with the
    /// specified target machine + backend.  Returns a
    /// [`CompatibilityDecision`] describing exactly what's wrong
    /// (or nothing, if compatible).
    ///
    /// Checks performed (§9 subset relevant to boot-ready):
    ///   * snapshot exists
    ///   * schema version matches [`STATE_SCHEMA_VERSION`]
    ///   * backend id matches (§19.5 lock-in)
    ///   * snapshot class is `BootReady`
    ///   * machine id matches the target
    pub fn check_compatibility(
        &self,
        snapshot_id: &str,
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

        if descriptor.snapshot_class != SnapshotClass::BootReady {
            decision = decision.with_error(format!(
                "snapshot class {} is not restorable via boot-ready path",
                descriptor.snapshot_class,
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
        let decision = self.check_compatibility(
            snapshot_id,
            target_machine_id,
            target_backend_id,
        );
        if !decision.is_ok() {
            return Err(compatibility_decision_to_error(snapshot_id, &decision));
        }

        self.payloads
            .get(snapshot_id)
            .ok_or_else(|| SnapshotError::NotFound {
                snapshot_id: snapshot_id.into(),
            })
    }

    /// Forget a stored snapshot.  Returns `true` if the snapshot
    /// was present.
    pub fn forget(&mut self, snapshot_id: &str) -> bool {
        let had_desc = self.descriptors.remove(snapshot_id).is_some();
        let had_payload = self.payloads.remove(snapshot_id).is_some();
        had_desc || had_payload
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
}
