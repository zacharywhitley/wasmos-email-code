//! R2.0 — Snapshot artifact surface.
//!
//! Turns snapshots from internal mechanisms into first-class
//! artifacts with a stable schema, inspect capability, and
//! deterministic restore decision matrix.
//!
//! ## Object model
//!
//! - **Machine**: a named execution context (e.g., `v86-machine`)
//! - **Snapshot**: an immutable, timestamped capture of machine
//!   state (CPU + memory + devices), identified by snapshot_id
//! - **Image**: a base disk image (optional, not all machines
//!   have persistent storage)
//!
//! ## Canonical metadata
//!
//! Every snapshot carries enough metadata for the restore system
//! to deterministically decide:
//! - Is it activation-safe?
//! - What trust modes are available?
//! - What hydration strategy will be used?
//! - What digest algorithm was used?
//! - Is there an activation index for fine-grained restore?

use std::path::Path;

use crate::trust::snapshot_format::{
    ActivationManifest, MemoryActivationIndex, SnapshotManifest,
};

// ----------------------------------------------------------------
// SnapshotArtifact
// ----------------------------------------------------------------

/// Complete view of a snapshot artifact — combines the manifest,
/// activation manifest, and any auxiliary indices into a single
/// inspectable object.
#[derive(Debug)]
pub struct SnapshotArtifact {
    pub manifest: SnapshotManifest,
    pub activation: Option<ActivationManifest>,
    pub memory_activation_index: Option<MemoryActivationIndex>,
    pub snapshot_dir: std::path::PathBuf,
}

impl SnapshotArtifact {
    /// Load a snapshot artifact from disk.
    pub fn load(snapshot_dir: &Path) -> Result<Self, String> {
        let manifest_path = snapshot_dir.join("manifest.json");
        let manifest_json = std::fs::read_to_string(&manifest_path)
            .map_err(|e| format!("read manifest: {}", e))?;
        let manifest: SnapshotManifest = serde_json::from_str(&manifest_json)
            .map_err(|e| format!("parse manifest: {}", e))?;

        let activation = std::fs::read_to_string(snapshot_dir.join("activation.json"))
            .ok()
            .and_then(|json| serde_json::from_str(&json).ok());

        let memory_activation_index =
            std::fs::read_to_string(snapshot_dir.join("memory-activation-index.json"))
                .ok()
                .and_then(|json| serde_json::from_str(&json).ok());

        Ok(Self {
            manifest,
            activation,
            memory_activation_index,
            snapshot_dir: snapshot_dir.to_path_buf(),
        })
    }

    /// Derive the canonical metadata summary.
    pub fn metadata(&self) -> SnapshotMetadata {
        let m = &self.manifest;

        let non_zero_chunks = m.segments.memory.iter()
            .filter(|s| !s.path.is_empty())
            .count() as u32;
        let zero_chunks = m.segments.memory.iter()
            .filter(|s| s.path.is_empty() && s.sha256.is_empty())
            .count() as u32;
        let total_memory_bytes: u64 = m.segments.memory.iter()
            .filter(|s| !s.path.is_empty())
            .map(|s| s.size)
            .sum();

        let digest_algorithm = m.segments.cpu.first()
            .and_then(|s| {
                crate::trust::types::DigestAlgorithm::from_digest_prefix(&s.sha256)
            })
            .map_or("unknown".into(), |a| a.as_str().to_string());

        let has_activation_index = self.memory_activation_index.is_some();
        let activation_extents = self.memory_activation_index
            .as_ref()
            .map_or(0, |idx| idx.extents.len() as u32);

        let paging_enabled = m.flags.capture_class == "shell-ready";

        SnapshotMetadata {
            snapshot_id: m.snapshot_id.clone(),
            machine_id: m.machine_id.clone(),
            schema_version: m.schema_version,
            capture_class: m.flags.capture_class.clone(),
            activation_safe: m.flags.activation_safe,
            paging_enabled,
            digest_algorithm,
            guest_arch: m.machine_shape.guest_arch.clone(),
            vcpu_count: m.machine_shape.vcpu_count,
            memory_bytes: m.machine_shape.memory_bytes,
            non_zero_chunks,
            zero_chunks,
            total_memory_data_bytes: total_memory_bytes,
            cpu_segments: m.segments.cpu.len() as u32,
            device_segments: m.segments.devices.len() as u32,
            storage_segments: m.segments.storage.len() as u32,
            has_activation_manifest: self.activation.is_some(),
            has_activation_index,
            activation_extents,
            parent_snapshot_id: m.parent_snapshot_id.clone(),
            integrity_root: m.integrity.root.clone(),
            engine: m.runtime.engine.clone(),
            engine_version: m.runtime.engine_version.clone(),
            serialization_abi: m.runtime.serialization_abi,
        }
    }

    /// Derive the restore decision for this snapshot.
    pub fn restore_decision(&self) -> RestoreDecision {
        let meta = self.metadata();
        RestoreDecision::from_metadata(&meta)
    }
}

// ----------------------------------------------------------------
// SnapshotMetadata
// ----------------------------------------------------------------

/// Canonical snapshot metadata — everything a consumer needs to
/// know about a snapshot without reading the full manifest.
#[derive(Debug, Clone, serde::Serialize)]
pub struct SnapshotMetadata {
    pub snapshot_id: String,
    pub machine_id: String,
    pub schema_version: u32,
    pub capture_class: String,
    pub activation_safe: bool,
    pub paging_enabled: bool,
    pub digest_algorithm: String,
    pub guest_arch: String,
    pub vcpu_count: u32,
    pub memory_bytes: u64,
    pub non_zero_chunks: u32,
    pub zero_chunks: u32,
    pub total_memory_data_bytes: u64,
    pub cpu_segments: u32,
    pub device_segments: u32,
    pub storage_segments: u32,
    pub has_activation_manifest: bool,
    pub has_activation_index: bool,
    pub activation_extents: u32,
    pub parent_snapshot_id: Option<String>,
    pub integrity_root: String,
    pub engine: String,
    pub engine_version: String,
    pub serialization_abi: u32,
}

impl SnapshotMetadata {
    /// Machine-readable JSON.
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    /// Human-readable summary.
    pub fn summary(&self) -> String {
        let mut lines = Vec::new();
        lines.push(format!("Snapshot: {}", self.snapshot_id));
        lines.push(format!("Machine:  {}", self.machine_id));
        lines.push(format!("Class:    {} {}", self.capture_class,
            if self.activation_safe { "(activation-safe)" } else { "(NOT activation-safe)" }));
        lines.push(format!("Arch:     {} ({} vCPU, {} MiB RAM)",
            self.guest_arch, self.vcpu_count, self.memory_bytes / (1024 * 1024)));
        lines.push(format!("Paging:   {}", if self.paging_enabled { "enabled" } else { "disabled" }));
        lines.push(format!("Digest:   {}", self.digest_algorithm));
        lines.push(format!("Memory:   {} non-zero + {} zero chunks ({:.1} MiB data)",
            self.non_zero_chunks, self.zero_chunks,
            self.total_memory_data_bytes as f64 / (1024.0 * 1024.0)));
        lines.push(format!("Segments: {} cpu, {} device, {} storage",
            self.cpu_segments, self.device_segments, self.storage_segments));
        if self.has_activation_manifest {
            lines.push(format!("Activation: manifest present, {} extents",
                self.activation_extents));
        } else {
            lines.push("Activation: no manifest (legacy snapshot)".into());
        }
        if let Some(ref parent) = self.parent_snapshot_id {
            lines.push(format!("Parent:   {}", parent));
        }
        lines.push(format!("Engine:   {} {} (ABI {})",
            self.engine, self.engine_version, self.serialization_abi));
        lines.push(format!("Integrity: {}", &self.integrity_root[..40.min(self.integrity_root.len())]));
        lines.join("\n")
    }
}

// ----------------------------------------------------------------
// RestoreDecision
// ----------------------------------------------------------------

/// Hydration strategy derived from snapshot metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum HydrateStrategy {
    /// Fine-grained activation extents + lazy cold (non-paged).
    LazyActivation,
    /// Eager full hydration (paged guest).
    EagerFull,
}

/// Deterministic restore decision derived from snapshot metadata.
#[derive(Debug, Clone, serde::Serialize)]
pub struct RestoreDecision {
    pub activation_safe: bool,
    pub strict_eligible: bool,
    pub trusted_local_eligible: bool,
    pub hydrate_strategy: HydrateStrategy,
    pub has_activation_index: bool,
    pub warnings: Vec<String>,
    pub expected_timing: String,
}

impl RestoreDecision {
    pub fn from_metadata(meta: &SnapshotMetadata) -> Self {
        let mut warnings = Vec::new();

        if !meta.activation_safe {
            warnings.push("Snapshot is not activation-safe. Post-resume execution may fail.".into());
        }

        if !meta.has_activation_manifest {
            warnings.push("No activation manifest. Restore will use legacy coarse path.".into());
        }

        let hydrate_strategy = if meta.paging_enabled {
            HydrateStrategy::EagerFull
        } else {
            HydrateStrategy::LazyActivation
        };

        let expected_timing = match (meta.paging_enabled, meta.activation_safe) {
            (false, true) => format!(
                "~5-8ms (non-paged activation, {} extents)",
                meta.activation_extents,
            ),
            (true, true) => format!(
                "~80ms strict / ~19ms trusted-local ({:.0} MiB eager)",
                meta.total_memory_data_bytes as f64 / (1024.0 * 1024.0),
            ),
            (_, false) => "variable (not activation-safe, may crash)".into(),
        };

        RestoreDecision {
            activation_safe: meta.activation_safe,
            strict_eligible: true, // always available
            trusted_local_eligible: meta.activation_safe,
            hydrate_strategy,
            has_activation_index: meta.has_activation_index,
            warnings,
            expected_timing,
        }
    }

    /// Human-readable summary.
    pub fn summary(&self) -> String {
        let mut lines = Vec::new();
        lines.push(format!("Activation-safe:  {}", self.activation_safe));
        lines.push(format!("Strict eligible:  {}", self.strict_eligible));
        lines.push(format!("Trusted-local:    {}", self.trusted_local_eligible));
        lines.push(format!("Hydrate strategy: {:?}", self.hydrate_strategy));
        lines.push(format!("Activation index: {}", self.has_activation_index));
        lines.push(format!("Expected timing:  {}", self.expected_timing));
        for w in &self.warnings {
            lines.push(format!("WARNING: {}", w));
        }
        lines.join("\n")
    }

    /// Machine-readable JSON.
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }
}

// ----------------------------------------------------------------
// Inspect output
// ----------------------------------------------------------------

/// Print a full snapshot inspection to stderr.
pub fn inspect_snapshot(snapshot_dir: &Path) -> Result<(), String> {
    let artifact = SnapshotArtifact::load(snapshot_dir)?;
    let meta = artifact.metadata();
    let decision = artifact.restore_decision();
    let provenance = crate::snapshot_provenance::SnapshotProvenance::load(snapshot_dir);

    eprintln!("=== Snapshot Inspection ===");
    eprintln!();
    eprintln!("{}", meta.summary());
    eprintln!();
    eprintln!("--- Provenance ---");
    eprintln!("{}", provenance.summary());
    eprintln!();
    eprintln!("--- Restore Decision ---");
    eprintln!("{}", decision.summary());
    eprintln!();

    // Machine-readable JSON to stdout.
    let output = serde_json::json!({
        "metadata": meta,
        "provenance": provenance,
        "restore_decision": decision,
    });
    println!("{}", serde_json::to_string_pretty(&output).unwrap_or_default());

    Ok(())
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trust::snapshot_format::*;
    use crate::trust::types::*;

    fn sample_manifest(paged: bool, activation_safe: bool) -> SnapshotManifest {
        SnapshotManifest {
            schema_version: TRUST_SCHEMA_VERSION,
            snapshot_id: "snap-001".into(),
            machine_id: "m0".into(),
            parent_snapshot_id: None,
            created_at: "2026-04-18T00:00:00Z".into(),
            snapshot_kind: SnapshotKind::Quiesced,
            runtime: RuntimeInfo::default(),
            machine_shape: MachineShapeDescriptor {
                guest_arch: "x86_32".into(),
                cpu_model: "v86-compatible-v1".into(),
                vcpu_count: 1,
                memory_bytes: 64 * 1024 * 1024,
                firmware: FirmwareRef {
                    kind: "seabios".into(),
                    sha256: "blake3:fw-hash".into(),
                },
                devices: vec![],
            },
            segments: SegmentIndex {
                cpu: vec![CpuSegmentRef {
                    vcpu_id: 0,
                    path: "cpu/vcpu0.bin".into(),
                    size: 544,
                    sha256: "blake3:abc123".into(),
                }],
                memory: vec![
                    MemorySegmentRef {
                        index: 0, guest_phys_start: 0, size: 1048576,
                        path: "memory/chunk-000000.bin".into(),
                        sha256: "blake3:mem0".into(),
                    },
                    MemorySegmentRef {
                        index: 1, guest_phys_start: 1048576, size: 1048576,
                        path: String::new(), sha256: String::new(),
                    },
                ],
                devices: vec![],
                storage: vec![],
            },
            integrity: IntegrityRecord {
                hash_algorithm: DigestAlgorithm::Blake3,
                root_algorithm: "blake3-linear-v1".into(),
                root: "blake3:root".into(),
            },
            measurement: MeasurementRefs::default(),
            flags: SnapshotFlags {
                capture_class: if paged { "shell-ready" } else { "boot-ready" }.into(),
                activation_safe,
                ..SnapshotFlags::default()
            },
            disk_attachments: None,
        }
    }

    #[test]
    fn metadata_from_manifest() {
        let manifest = sample_manifest(true, true);
        let artifact = SnapshotArtifact {
            manifest,
            activation: None,
            memory_activation_index: None,
            snapshot_dir: "/tmp/test".into(),
        };
        let meta = artifact.metadata();
        assert_eq!(meta.snapshot_id, "snap-001");
        assert_eq!(meta.machine_id, "m0");
        assert!(meta.activation_safe);
        assert!(meta.paging_enabled);
        assert_eq!(meta.digest_algorithm, "blake3");
        assert_eq!(meta.non_zero_chunks, 1);
        assert_eq!(meta.zero_chunks, 1);
    }

    #[test]
    fn metadata_summary_readable() {
        let manifest = sample_manifest(true, true);
        let artifact = SnapshotArtifact {
            manifest,
            activation: None,
            memory_activation_index: None,
            snapshot_dir: "/tmp/test".into(),
        };
        let summary = artifact.metadata().summary();
        assert!(summary.contains("snap-001"));
        assert!(summary.contains("activation-safe"));
        assert!(summary.contains("blake3"));
    }

    #[test]
    fn metadata_to_json() {
        let manifest = sample_manifest(false, false);
        let artifact = SnapshotArtifact {
            manifest,
            activation: None,
            memory_activation_index: None,
            snapshot_dir: "/tmp/test".into(),
        };
        let json = artifact.metadata().to_json();
        assert!(json.contains("\"snapshot_id\": \"snap-001\""));
        assert!(json.contains("\"activation_safe\": false"));
    }

    fn sample_activation() -> ActivationManifest {
        ActivationManifest {
            format_version: ACTIVATION_FORMAT_VERSION,
            snapshot_ref: "snap-001".into(),
            machine_id: "m0".into(),
            parent_ref: None,
            machine_config_hash: "blake3:config".into(),
            cpu_state: ActivationStateRef {
                segment_count: 1, total_bytes: 544, digest: "blake3:cpu".into(),
            },
            memory_state: ActivationStateRef {
                segment_count: 2, total_bytes: 1048576, digest: "blake3:mem".into(),
            },
            storage_state: ActivationStateRef {
                segment_count: 0, total_bytes: 0, digest: "blake3:stor".into(),
            },
            device_state: ActivationStateRef {
                segment_count: 0, total_bytes: 0, digest: "blake3:dev".into(),
            },
            block_restore_index_ref: None,
            memory_restore_index_ref: None,
            hotset_profile_ref: None,
            integrity_root: "blake3:root".into(),
            created_at: "2026-04-18".into(),
        }
    }

    #[test]
    fn restore_decision_paged_safe() {
        let manifest = sample_manifest(true, true);
        let artifact = SnapshotArtifact {
            manifest,
            activation: Some(sample_activation()),
            memory_activation_index: None,
            snapshot_dir: "/tmp/test".into(),
        };
        let decision = artifact.restore_decision();
        assert!(decision.activation_safe);
        assert!(decision.strict_eligible);
        assert!(decision.trusted_local_eligible);
        assert_eq!(decision.hydrate_strategy, HydrateStrategy::EagerFull);
        assert!(decision.warnings.is_empty());
    }

    #[test]
    fn restore_decision_non_paged_safe() {
        let manifest = sample_manifest(false, true);
        let mut artifact = SnapshotArtifact {
            manifest,
            activation: None,
            memory_activation_index: None,
            snapshot_dir: "/tmp/test".into(),
        };
        // Mark as boot-ready but activation-safe (non-paged).
        artifact.manifest.flags.capture_class = "boot-ready".into();
        artifact.manifest.flags.activation_safe = true;
        let decision = artifact.restore_decision();
        assert_eq!(decision.hydrate_strategy, HydrateStrategy::LazyActivation);
    }

    #[test]
    fn restore_decision_not_safe() {
        let manifest = sample_manifest(false, false);
        let artifact = SnapshotArtifact {
            manifest,
            activation: None,
            memory_activation_index: None,
            snapshot_dir: "/tmp/test".into(),
        };
        let decision = artifact.restore_decision();
        assert!(!decision.activation_safe);
        assert!(!decision.trusted_local_eligible);
        assert!(!decision.warnings.is_empty());
        assert!(decision.warnings[0].contains("not activation-safe"));
    }

    #[test]
    fn restore_decision_json() {
        let manifest = sample_manifest(true, true);
        let artifact = SnapshotArtifact {
            manifest,
            activation: None,
            memory_activation_index: None,
            snapshot_dir: "/tmp/test".into(),
        };
        let json = artifact.restore_decision().to_json();
        assert!(json.contains("\"activation_safe\": true"));
        assert!(json.contains("eager-full"));
    }

    #[test]
    fn restore_decision_summary_readable() {
        let manifest = sample_manifest(true, true);
        let artifact = SnapshotArtifact {
            manifest,
            activation: None,
            memory_activation_index: None,
            snapshot_dir: "/tmp/test".into(),
        };
        let summary = artifact.restore_decision().summary();
        assert!(summary.contains("Activation-safe:  true"));
        assert!(summary.contains("EagerFull"));
    }
}
