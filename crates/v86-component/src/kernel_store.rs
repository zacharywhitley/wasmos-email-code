//! K3 — Kernel artifact management.
//!
//! Operationalizes the K1→K2 kernel pipeline so that realized artifacts
//! can be stored, selected, reused, audited, and admitted as part of
//! machine realization.
//!
//! Doctrine:
//!   - K3 consumes K1/K2 outputs, does not redefine them
//!   - K3 is not a second derivation engine
//!   - K3 is not a patching layer
//!   - Admissibility defers to K1's check_compatibility()
//!   - Selection is deterministic and explainable
//!   - Provenance is part of the artifact, not incidental metadata

use std::collections::BTreeMap;
use crate::attachment::ResourceClass;
use crate::kernel_gen::{
    KernelArtifact, KernelProfile, CompatibilityReport,
    BootMode, check_compatibility,
};

// ================================================================
// K3.1 — Artifact identity
// ================================================================

/// Canonical identity for a realized kernel artifact.
///
/// Two artifacts with the same ID are semantically equivalent.
/// Fragment hash identifies K1-derived intent.
/// Config hash identifies realized state.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct ArtifactId {
    pub profile_name: String,
    pub kernel_version: String,
    pub fragment_hash: String,
}

impl ArtifactId {
    pub fn from_artifact(artifact: &KernelArtifact) -> Self {
        Self {
            profile_name: artifact.profile_name.clone(),
            kernel_version: artifact.kernel_version.clone(),
            fragment_hash: artifact.config_hash.clone(),
        }
    }

    pub fn key(&self) -> String {
        format!("{}/{}/{}", self.profile_name, self.kernel_version, &self.fragment_hash[..16.min(self.fragment_hash.len())])
    }
}

/// Proof status of a kernel artifact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProofStatus {
    /// Built but not boot-tested.
    Unverified,
    /// Boot-tested and reached expected milestone.
    BootVerified,
    /// Boot-tested and observed devices match capability claims.
    FullyVerified,
}

impl ProofStatus {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Unverified => "unverified",
            Self::BootVerified => "boot-verified",
            Self::FullyVerified => "fully-verified",
        }
    }
}

/// Full managed record for a kernel artifact.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ArtifactRecord {
    /// Canonical identity.
    pub id: ArtifactId,
    /// K1 artifact metadata.
    pub metadata: KernelArtifact,
    /// Proof status.
    pub proof_status: ProofStatus,
    /// Build timestamp.
    pub build_timestamp: String,
    /// Build environment description.
    pub build_environment: String,
    /// Final config hash (distinct from fragment hash).
    pub final_config_hash: String,
    /// Boot proof notes (if verified).
    #[serde(default)]
    pub boot_notes: String,
    /// Observed devices during boot proof.
    #[serde(default)]
    pub observed_devices: Vec<String>,
}

impl ArtifactRecord {
    pub fn from_k2_artifact(
        artifact: KernelArtifact,
        final_config_hash: &str,
        build_timestamp: &str,
        build_environment: &str,
    ) -> Self {
        let id = ArtifactId::from_artifact(&artifact);
        Self {
            id,
            metadata: artifact,
            proof_status: ProofStatus::Unverified,
            build_timestamp: build_timestamp.into(),
            build_environment: build_environment.into(),
            final_config_hash: final_config_hash.into(),
            boot_notes: String::new(),
            observed_devices: Vec::new(),
        }
    }

    pub fn mark_boot_verified(&mut self, notes: &str, devices: Vec<String>) {
        self.proof_status = ProofStatus::BootVerified;
        self.boot_notes = notes.into();
        self.observed_devices = devices;
    }

    pub fn mark_fully_verified(&mut self) {
        self.proof_status = ProofStatus::FullyVerified;
    }

    pub fn capability_count(&self) -> usize {
        self.metadata.supported_resources.len()
    }

    pub fn explain(&self) -> String {
        let mut lines = Vec::new();
        lines.push(format!("artifact: {} [{}]", self.id.key(), self.proof_status.name()));
        lines.push(format!("  resources: [{}]", self.metadata.supported_resources.join(", ")));
        lines.push(format!("  size:      {} bytes", self.metadata.artifact_size));
        lines.push(format!("  built:     {} on {}", self.build_timestamp, self.build_environment));
        if !self.boot_notes.is_empty() {
            lines.push(format!("  boot:      {}", self.boot_notes));
        }
        if !self.observed_devices.is_empty() {
            lines.push(format!("  devices:   [{}]", self.observed_devices.join(", ")));
        }
        lines.join("\n")
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }
}

// ================================================================
// K3.2 — Artifact store
// ================================================================

/// In-memory artifact store with JSON persistence.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ArtifactStore {
    pub artifacts: BTreeMap<String, ArtifactRecord>,
}

impl ArtifactStore {
    pub fn new() -> Self {
        Self { artifacts: BTreeMap::new() }
    }

    /// Register a new artifact. Returns false if duplicate.
    pub fn register(&mut self, record: ArtifactRecord) -> bool {
        let key = record.id.key();
        if self.artifacts.contains_key(&key) {
            return false;
        }
        self.artifacts.insert(key, record);
        true
    }

    /// Get artifact by key.
    pub fn get(&self, key: &str) -> Option<&ArtifactRecord> {
        self.artifacts.get(key)
    }

    /// Get mutable artifact by key.
    pub fn get_mut(&mut self, key: &str) -> Option<&mut ArtifactRecord> {
        self.artifacts.get_mut(key)
    }

    /// Enumerate all artifacts.
    pub fn list(&self) -> Vec<&ArtifactRecord> {
        self.artifacts.values().collect()
    }

    /// Count of stored artifacts.
    pub fn count(&self) -> usize {
        self.artifacts.len()
    }

    /// Find artifacts by profile name.
    pub fn find_by_profile(&self, profile: &str) -> Vec<&ArtifactRecord> {
        self.artifacts.values()
            .filter(|r| r.id.profile_name == profile)
            .collect()
    }

    /// Save store to JSON.
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    /// Load store from JSON.
    pub fn from_json(json: &str) -> Result<Self, String> {
        serde_json::from_str(json).map_err(|e| format!("parse store: {}", e))
    }

    /// Save to file.
    pub fn save_to_file(&self, path: &std::path::Path) -> Result<(), String> {
        let json = self.to_json();
        std::fs::write(path, json).map_err(|e| format!("write store: {}", e))
    }

    /// Load from file.
    pub fn load_from_file(path: &std::path::Path) -> Result<Self, String> {
        let json = std::fs::read_to_string(path)
            .map_err(|e| format!("read store: {}", e))?;
        Self::from_json(&json)
    }
}

// ================================================================
// K3.3 — Selection engine
// ================================================================

/// What a machine realization requests from the kernel store.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct KernelRequest {
    /// Required resource classes.
    pub required_resources: Vec<ResourceClass>,
    /// Preferred profile name (optional).
    #[serde(default)]
    pub preferred_profile: Option<String>,
    /// Required kernel version (optional).
    #[serde(default)]
    pub required_version: Option<String>,
    /// Selection policy.
    pub selection_policy: SelectionPolicy,
}

/// How to choose among admissible candidates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SelectionPolicy {
    /// Must match exactly (same profile, same capabilities).
    ExactOnly,
    /// May select a superset artifact.
    AllowSuperset,
    /// Among admissible, prefer smallest capability footprint.
    PreferSmallestAdmissible,
}

impl SelectionPolicy {
    pub fn name(&self) -> &'static str {
        match self {
            Self::ExactOnly => "exact-only",
            Self::AllowSuperset => "allow-superset",
            Self::PreferSmallestAdmissible => "prefer-smallest",
        }
    }
}

/// Why an artifact was admitted or rejected.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AdmissionDecision {
    /// Exact match on profile and capabilities.
    AdmitExact,
    /// Superset: has all required plus extra.
    AdmitSuperset { extra: Vec<String> },
    /// Missing required support.
    RejectMissing { missing: Vec<String> },
    /// Version mismatch.
    RejectVersion { required: String, actual: String },
    /// Superset not allowed by policy.
    RejectSupersetForbidden,
}

impl AdmissionDecision {
    pub fn is_admitted(&self) -> bool {
        matches!(self, Self::AdmitExact | Self::AdmitSuperset { .. })
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::AdmitExact => "admit-exact",
            Self::AdmitSuperset { .. } => "admit-superset",
            Self::RejectMissing { .. } => "reject-missing",
            Self::RejectVersion { .. } => "reject-version",
            Self::RejectSupersetForbidden => "reject-superset-forbidden",
        }
    }
}

/// A candidate evaluation during selection.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CandidateEvaluation {
    pub artifact_key: String,
    pub profile_name: String,
    pub decision: AdmissionDecision,
    pub capability_count: usize,
}

/// Full explanation of a selection outcome.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SelectionResult {
    pub request_summary: String,
    pub policy: SelectionPolicy,
    pub candidates_evaluated: usize,
    pub admitted_count: usize,
    pub evaluations: Vec<CandidateEvaluation>,
    pub selected: Option<String>,
    pub selection_reason: String,
    pub rebuild_required: bool,
}

impl SelectionResult {
    pub fn explain(&self) -> String {
        let mut lines = Vec::new();
        lines.push(format!("selection: {} (policy={})", self.request_summary, self.policy.name()));
        lines.push(format!("  candidates: {}, admitted: {}", self.candidates_evaluated, self.admitted_count));

        for eval in &self.evaluations {
            lines.push(format!(
                "  {} [{}] — {} (caps={})",
                eval.artifact_key, eval.profile_name,
                eval.decision.name(), eval.capability_count,
            ));
        }

        if let Some(ref sel) = self.selected {
            lines.push(format!("  → selected: {} — {}", sel, self.selection_reason));
        } else {
            lines.push(format!("  → none selected — {}", self.selection_reason));
        }
        if self.rebuild_required {
            lines.push("  → rebuild required".into());
        }
        lines.join("\n")
    }
}

/// Evaluate a single artifact against a request.
pub fn evaluate_candidate(
    record: &ArtifactRecord,
    request: &KernelRequest,
) -> AdmissionDecision {
    // Version check
    if let Some(ref required_version) = request.required_version {
        if record.metadata.kernel_version != *required_version {
            return AdmissionDecision::RejectVersion {
                required: required_version.clone(),
                actual: record.metadata.kernel_version.clone(),
            };
        }
    }

    // Capability check using K1's check_compatibility
    let compat = check_compatibility(&record.metadata, &request.required_resources);

    if !compat.compatible {
        return AdmissionDecision::RejectMissing {
            missing: compat.missing,
        };
    }

    // Check if exact or superset
    if compat.extra.is_empty() {
        AdmissionDecision::AdmitExact
    } else {
        match request.selection_policy {
            SelectionPolicy::ExactOnly => AdmissionDecision::RejectSupersetForbidden,
            _ => AdmissionDecision::AdmitSuperset { extra: compat.extra },
        }
    }
}

/// Select the best artifact from the store for a request.
pub fn select_artifact(
    store: &ArtifactStore,
    request: &KernelRequest,
) -> SelectionResult {
    let request_summary = format!(
        "resources=[{}]{}{}",
        request.required_resources.iter().map(|r| r.name()).collect::<Vec<_>>().join(", "),
        request.preferred_profile.as_ref().map(|p| format!(", prefer={}", p)).unwrap_or_default(),
        request.required_version.as_ref().map(|v| format!(", version={}", v)).unwrap_or_default(),
    );

    let mut evaluations = Vec::new();
    let mut admitted: Vec<(String, usize)> = Vec::new(); // (key, capability_count)

    for record in store.list() {
        let decision = evaluate_candidate(record, request);
        let key = record.id.key();
        let admitted_flag = decision.is_admitted();
        let cap_count = record.capability_count();

        evaluations.push(CandidateEvaluation {
            artifact_key: key.clone(),
            profile_name: record.id.profile_name.clone(),
            decision,
            capability_count: cap_count,
        });

        if admitted_flag {
            admitted.push((key, cap_count));
        }
    }

    let candidates_evaluated = evaluations.len();
    let admitted_count = admitted.len();

    if admitted.is_empty() {
        return SelectionResult {
            request_summary,
            policy: request.selection_policy,
            candidates_evaluated,
            admitted_count: 0,
            evaluations,
            selected: None,
            selection_reason: "no admissible artifact found".into(),
            rebuild_required: true,
        };
    }

    // Rank admitted candidates
    let selected = match request.selection_policy {
        SelectionPolicy::ExactOnly => {
            // Prefer profile match, then smallest
            let preferred = request.preferred_profile.as_deref();
            admitted.iter()
                .filter(|(k, _)| preferred.map_or(true, |p| k.starts_with(p)))
                .min_by_key(|(_, caps)| *caps)
                .or(admitted.first())
                .map(|(k, _)| k.clone())
        }
        SelectionPolicy::AllowSuperset | SelectionPolicy::PreferSmallestAdmissible => {
            // Prefer profile match first, then smallest capability set
            let preferred = request.preferred_profile.as_deref();
            let mut ranked = admitted.clone();
            ranked.sort_by(|(ka, ca), (kb, cb)| {
                let pa = preferred.map_or(false, |p| ka.starts_with(p));
                let pb = preferred.map_or(false, |p| kb.starts_with(p));
                pb.cmp(&pa).then(ca.cmp(cb)).then(ka.cmp(kb))
            });
            ranked.first().map(|(k, _)| k.clone())
        }
    };

    let selection_reason = if let Some(ref sel) = selected {
        let eval = evaluations.iter().find(|e| e.artifact_key == *sel);
        match eval.map(|e| &e.decision) {
            Some(AdmissionDecision::AdmitExact) => "exact match".into(),
            Some(AdmissionDecision::AdmitSuperset { extra }) =>
                format!("superset (extra: [{}])", extra.join(", ")),
            _ => "best available".into(),
        }
    } else {
        "no selection".into()
    };

    SelectionResult {
        request_summary,
        policy: request.selection_policy,
        candidates_evaluated,
        admitted_count,
        evaluations,
        selected,
        selection_reason,
        rebuild_required: false,
    }
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel_gen::*;

    fn make_record(profile: &KernelProfile) -> ArtifactRecord {
        let requirements = resolve_config_requirements(profile);
        let fragment = synthesize_fragment(profile, &requirements);
        let artifact = build_artifact_metadata(profile, "6.8.12", "test", &fragment);
        ArtifactRecord::from_k2_artifact(artifact, "final-hash", "2026-04-23", "test-env")
    }

    fn populated_store() -> ArtifactStore {
        let mut store = ArtifactStore::new();
        store.register(make_record(&minimal_direct_root()));
        store.register(make_record(&storage_profile()));
        store.register(make_record(&network_profile()));
        store
    }

    // -- K3.1: Identity --

    #[test]
    fn artifact_id_is_deterministic() {
        let p = storage_profile();
        let r1 = make_record(&p);
        let r2 = make_record(&p);
        assert_eq!(r1.id, r2.id);
        assert_eq!(r1.id.key(), r2.id.key());
    }

    #[test]
    fn different_profiles_different_ids() {
        let r1 = make_record(&minimal_direct_root());
        let r2 = make_record(&storage_profile());
        assert_ne!(r1.id, r2.id);
    }

    #[test]
    fn manifest_json_roundtrip() {
        let r = make_record(&storage_profile());
        let json = r.to_json();
        let parsed: ArtifactRecord = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.id, r.id);
        assert_eq!(parsed.proof_status, ProofStatus::Unverified);
    }

    #[test]
    fn proof_status_transitions() {
        let mut r = make_record(&storage_profile());
        assert_eq!(r.proof_status, ProofStatus::Unverified);

        r.mark_boot_verified("reaches SNAPSHOT_READY", vec!["pata".into(), "scsi".into()]);
        assert_eq!(r.proof_status, ProofStatus::BootVerified);

        r.mark_fully_verified();
        assert_eq!(r.proof_status, ProofStatus::FullyVerified);
    }

    // -- K3.2: Store --

    #[test]
    fn store_register_and_retrieve() {
        let mut store = ArtifactStore::new();
        let r = make_record(&storage_profile());
        let key = r.id.key();
        assert!(store.register(r));
        assert_eq!(store.count(), 1);
        assert!(store.get(&key).is_some());
    }

    #[test]
    fn store_rejects_duplicate() {
        let mut store = ArtifactStore::new();
        let r1 = make_record(&storage_profile());
        let r2 = make_record(&storage_profile());
        assert!(store.register(r1));
        assert!(!store.register(r2)); // duplicate
        assert_eq!(store.count(), 1);
    }

    #[test]
    fn store_find_by_profile() {
        let store = populated_store();
        let storage = store.find_by_profile("storage");
        assert_eq!(storage.len(), 1);
        assert_eq!(storage[0].id.profile_name, "storage");
    }

    #[test]
    fn store_json_roundtrip() {
        let store = populated_store();
        let json = store.to_json();
        let loaded = ArtifactStore::from_json(&json).unwrap();
        assert_eq!(loaded.count(), store.count());
    }

    #[test]
    fn store_save_and_load_file() {
        let store = populated_store();
        let path = std::env::temp_dir().join("v86-k3-store-test.json");
        store.save_to_file(&path).unwrap();

        let loaded = ArtifactStore::load_from_file(&path).unwrap();
        assert_eq!(loaded.count(), 3);

        let _ = std::fs::remove_file(&path);
    }

    // -- K3.3: Selection --

    #[test]
    fn exact_match_selects_storage() {
        let store = populated_store();
        let request = KernelRequest {
            required_resources: vec![ResourceClass::BlockStorage],
            preferred_profile: None,
            required_version: None,
            selection_policy: SelectionPolicy::PreferSmallestAdmissible,
        };
        let result = select_artifact(&store, &request);
        assert!(result.selected.is_some());
        let selected = result.selected.unwrap();
        assert!(selected.starts_with("storage"));
        assert!(!result.rebuild_required);
    }

    #[test]
    fn exact_match_selects_network() {
        let store = populated_store();
        let request = KernelRequest {
            required_resources: vec![ResourceClass::Network],
            preferred_profile: None,
            required_version: None,
            selection_policy: SelectionPolicy::PreferSmallestAdmissible,
        };
        let result = select_artifact(&store, &request);
        assert!(result.selected.is_some());
        let selected = result.selected.unwrap();
        assert!(selected.starts_with("network"));
    }

    #[test]
    fn prefer_smallest_selects_minimal_for_empty_request() {
        let store = populated_store();
        let request = KernelRequest {
            required_resources: vec![],
            preferred_profile: None,
            required_version: None,
            selection_policy: SelectionPolicy::PreferSmallestAdmissible,
        };
        let result = select_artifact(&store, &request);
        assert!(result.selected.is_some());
        // Minimal has fewest capabilities
        let selected = result.selected.unwrap();
        assert!(selected.starts_with("minimal"));
    }

    #[test]
    fn superset_admitted_when_policy_allows() {
        let store = populated_store();
        // Request only BlockStorage — network profile has it plus more
        let request = KernelRequest {
            required_resources: vec![ResourceClass::BlockStorage],
            preferred_profile: None,
            required_version: None,
            selection_policy: SelectionPolicy::AllowSuperset,
        };
        let result = select_artifact(&store, &request);
        assert!(result.admitted_count >= 2); // storage + network both have block
    }

    #[test]
    fn superset_rejected_when_exact_only() {
        let store = populated_store();
        // Request BlockStorage with ExactOnly — network has extra, should be rejected as superset
        let request = KernelRequest {
            required_resources: vec![ResourceClass::BlockStorage],
            preferred_profile: None,
            required_version: None,
            selection_policy: SelectionPolicy::ExactOnly,
        };
        let result = select_artifact(&store, &request);
        // Network has networking extra — rejected as superset under ExactOnly
        let network_eval = result.evaluations.iter()
            .find(|e| e.profile_name == "network");
        if let Some(eval) = network_eval {
            assert!(!eval.decision.is_admitted() || matches!(eval.decision, AdmissionDecision::AdmitExact));
        }
    }

    // -- K3.4: Admission proofs --

    #[test]
    fn reject_missing_storage() {
        let store = populated_store();
        let request = KernelRequest {
            required_resources: vec![ResourceClass::BlockStorage],
            preferred_profile: None,
            required_version: None,
            selection_policy: SelectionPolicy::ExactOnly,
        };
        let result = select_artifact(&store, &request);
        // Minimal should be rejected for missing block
        let minimal_eval = result.evaluations.iter()
            .find(|e| e.profile_name == "minimal-direct-root").unwrap();
        assert!(matches!(minimal_eval.decision, AdmissionDecision::RejectMissing { .. }));
    }

    #[test]
    fn reject_missing_network() {
        let store = populated_store();
        let request = KernelRequest {
            required_resources: vec![ResourceClass::Network],
            preferred_profile: None,
            required_version: None,
            selection_policy: SelectionPolicy::ExactOnly,
        };
        let result = select_artifact(&store, &request);
        // Storage and minimal both lack networking
        let storage_eval = result.evaluations.iter()
            .find(|e| e.profile_name == "storage").unwrap();
        assert!(matches!(storage_eval.decision, AdmissionDecision::RejectMissing { .. }));
    }

    #[test]
    fn reject_version_mismatch() {
        let store = populated_store();
        let request = KernelRequest {
            required_resources: vec![],
            preferred_profile: None,
            required_version: Some("5.15.0".into()),
            selection_policy: SelectionPolicy::PreferSmallestAdmissible,
        };
        let result = select_artifact(&store, &request);
        assert!(result.selected.is_none());
        assert!(result.rebuild_required);
        // All should be rejected for version mismatch
        for eval in &result.evaluations {
            assert!(matches!(eval.decision, AdmissionDecision::RejectVersion { .. }));
        }
    }

    #[test]
    fn no_candidates_triggers_rebuild() {
        let store = ArtifactStore::new(); // empty
        let request = KernelRequest {
            required_resources: vec![ResourceClass::BlockStorage],
            preferred_profile: None,
            required_version: None,
            selection_policy: SelectionPolicy::PreferSmallestAdmissible,
        };
        let result = select_artifact(&store, &request);
        assert!(result.selected.is_none());
        assert!(result.rebuild_required);
        assert_eq!(result.candidates_evaluated, 0);
    }

    // -- K3.5: Rebuild fallback --

    #[test]
    fn rebuild_then_register_succeeds() {
        let mut store = ArtifactStore::new();

        // Simulate: no artifact for storage → rebuild
        let request = KernelRequest {
            required_resources: vec![ResourceClass::BlockStorage],
            preferred_profile: None,
            required_version: None,
            selection_policy: SelectionPolicy::PreferSmallestAdmissible,
        };
        let result = select_artifact(&store, &request);
        assert!(result.rebuild_required);

        // K1→K2 rebuild produces new artifact
        let profile = storage_profile();
        let record = make_record(&profile);
        store.register(record);

        // Re-select: now found
        let result2 = select_artifact(&store, &request);
        assert!(result2.selected.is_some());
        assert!(!result2.rebuild_required);
    }

    // -- K3.6: Explain --

    #[test]
    fn selection_explain_readable() {
        let store = populated_store();
        let request = KernelRequest {
            required_resources: vec![ResourceClass::BlockStorage],
            preferred_profile: Some("storage".into()),
            required_version: None,
            selection_policy: SelectionPolicy::PreferSmallestAdmissible,
        };
        let result = select_artifact(&store, &request);
        let explain = result.explain();
        assert!(explain.contains("block-storage"));
        assert!(explain.contains("prefer=storage"));
        assert!(explain.contains("prefer-smallest"));
        assert!(explain.contains("selected:"));
    }

    #[test]
    fn artifact_explain_readable() {
        let mut r = make_record(&network_profile());
        r.mark_boot_verified("SNAPSHOT_READY", vec!["ne2k-pci".into(), "pata".into()]);
        let explain = r.explain();
        assert!(explain.contains("network"));
        assert!(explain.contains("boot-verified"));
        assert!(explain.contains("ne2k-pci"));
    }

    // -- Determinism --

    #[test]
    fn selection_is_deterministic() {
        let store = populated_store();
        let request = KernelRequest {
            required_resources: vec![ResourceClass::BlockStorage],
            preferred_profile: None,
            required_version: None,
            selection_policy: SelectionPolicy::PreferSmallestAdmissible,
        };
        let r1 = select_artifact(&store, &request);
        let r2 = select_artifact(&store, &request);
        assert_eq!(r1.selected, r2.selected);
    }

    // -- Preferred profile --

    #[test]
    fn preferred_profile_influences_selection() {
        let store = populated_store();
        // Both storage and network have block — prefer network
        let request = KernelRequest {
            required_resources: vec![ResourceClass::BlockStorage],
            preferred_profile: Some("network".into()),
            required_version: None,
            selection_policy: SelectionPolicy::AllowSuperset,
        };
        let result = select_artifact(&store, &request);
        assert!(result.selected.as_ref().unwrap().starts_with("network"));
    }
}
