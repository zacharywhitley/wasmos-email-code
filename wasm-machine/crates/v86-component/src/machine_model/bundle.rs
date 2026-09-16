//! S4 — Machine bundle: portable packaging for machine artifacts.
//!
//! A bundle is transport packaging, not identity.
//! The MachineSpec digest remains the machine identity.
//!
//! Modes:
//!   hydrated   — MachineSpec + all reachable blobs (self-contained)
//!   dehydrated — MachineSpec + ArtifactRefs only (no blobs)
//!   partial    — MachineSpec + selected blobs (rest resolvable via S2)
//!
//! Invariants:
//!   - Bundle never changes machine identity
//!   - Blob admission requires digest verification
//!   - Tampered blobs are rejected on ingest
//!   - Tampered manifest fails verify_id
//!   - Hydrated bundles can materialize offline
//!   - Dehydrated bundles require a resolver for missing blobs
//!   - Bundle creation is deterministic

use std::collections::BTreeMap;
use super::artifact_ref::*;
use super::machine_spec::*;
use super::local_store::LocalStore;
use super::resolver;

// ================================================================
// Bundle
// ================================================================

/// A portable machine bundle.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct MachineBundle {
    /// The machine specification (root artifact).
    pub manifest: MachineSpec,
    /// Bundle index: digest → blob metadata.
    pub index: BundleIndex,
    /// Blobs stored in the bundle, keyed by digest.
    #[serde(skip)]
    pub blobs: BTreeMap<String, Vec<u8>>,
}

/// Bundle index entry.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct IndexEntry {
    pub digest: String,
    pub size: u64,
    pub media_type: String,
    pub present: bool,
}

/// Bundle index: describes what's in the bundle.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct BundleIndex {
    pub mode: BundleMode,
    pub entries: Vec<IndexEntry>,
    pub total_refs: usize,
    pub blobs_present: usize,
    pub blobs_missing: usize,
}

/// Bundle hydration mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BundleMode {
    Hydrated,
    Dehydrated,
    Partial,
}

// ================================================================
// Bundle creation
// ================================================================

/// Create a bundle from a store.
///
/// mode = Hydrated:   include all blobs (fail if any missing)
/// mode = Dehydrated: include no blobs
/// mode = Partial:    include whatever blobs are in the store
pub fn create_bundle(
    store: &LocalStore,
    spec: &MachineSpec,
    mode: BundleMode,
) -> Result<MachineBundle, BundleError> {
    let all_refs = spec.all_artifact_refs();
    let mut blobs = BTreeMap::new();
    let mut entries = Vec::new();
    let mut blobs_present = 0;
    let mut blobs_missing = 0;

    for artifact in &all_refs {
        let has_blob = store.has(&artifact.digest);

        match mode {
            BundleMode::Hydrated => {
                if !has_blob {
                    return Err(BundleError::MissingBlob {
                        digest: artifact.digest.clone(),
                    });
                }
                let data = store.get(&artifact.digest).unwrap().to_vec();
                blobs.insert(artifact.digest.clone(), data);
                blobs_present += 1;
            }
            BundleMode::Dehydrated => {
                blobs_missing += 1;
            }
            BundleMode::Partial => {
                if has_blob {
                    let data = store.get(&artifact.digest).unwrap().to_vec();
                    blobs.insert(artifact.digest.clone(), data);
                    blobs_present += 1;
                } else {
                    blobs_missing += 1;
                }
            }
        }

        entries.push(IndexEntry {
            digest: artifact.digest.clone(),
            size: artifact.size,
            media_type: artifact.media_type.clone(),
            present: blobs.contains_key(&artifact.digest),
        });
    }

    let actual_mode = if blobs_present == all_refs.len() {
        BundleMode::Hydrated
    } else if blobs_present == 0 {
        BundleMode::Dehydrated
    } else {
        BundleMode::Partial
    };

    Ok(MachineBundle {
        manifest: spec.clone(),
        index: BundleIndex {
            mode: actual_mode,
            entries,
            total_refs: all_refs.len(),
            blobs_present,
            blobs_missing,
        },
        blobs,
    })
}

/// Dehydrate a bundle: strip all blobs.
pub fn dehydrate(bundle: &MachineBundle) -> MachineBundle {
    let entries = bundle.index.entries.iter().map(|e| IndexEntry {
        digest: e.digest.clone(),
        size: e.size,
        media_type: e.media_type.clone(),
        present: false,
    }).collect();

    MachineBundle {
        manifest: bundle.manifest.clone(),
        index: BundleIndex {
            mode: BundleMode::Dehydrated,
            entries,
            total_refs: bundle.index.total_refs,
            blobs_present: 0,
            blobs_missing: bundle.index.total_refs,
        },
        blobs: BTreeMap::new(),
    }
}

/// Hydrate a bundle: resolve missing blobs via fetcher.
pub fn hydrate<F>(
    bundle: &MachineBundle,
    fetcher: F,
) -> Result<MachineBundle, BundleError>
where
    F: Fn(&ArtifactRef) -> Result<Vec<u8>, String>,
{
    let mut blobs = bundle.blobs.clone();
    let mut entries = Vec::new();

    for artifact in bundle.manifest.all_artifact_refs() {
        if blobs.contains_key(&artifact.digest) {
            entries.push(IndexEntry {
                digest: artifact.digest.clone(),
                size: artifact.size,
                media_type: artifact.media_type.clone(),
                present: true,
            });
            continue;
        }

        let data = fetcher(artifact).map_err(|reason| BundleError::ResolveFailed {
            digest: artifact.digest.clone(),
            reason,
        })?;

        // Verify before admission
        if data.len() as u64 != artifact.size {
            return Err(BundleError::SizeMismatch {
                digest: artifact.digest.clone(),
                expected: artifact.size,
                actual: data.len() as u64,
            });
        }
        let computed = resolver::blake3_digest(&data);
        if computed != artifact.digest {
            // Try sha256
            let computed_sha = resolver::sha256_digest(&data);
            if computed_sha != artifact.digest {
                return Err(BundleError::DigestMismatch {
                    expected: artifact.digest.clone(),
                    computed,
                });
            }
        }

        blobs.insert(artifact.digest.clone(), data);
        entries.push(IndexEntry {
            digest: artifact.digest.clone(),
            size: artifact.size,
            media_type: artifact.media_type.clone(),
            present: true,
        });
    }

    Ok(MachineBundle {
        manifest: bundle.manifest.clone(),
        index: BundleIndex {
            mode: BundleMode::Hydrated,
            entries,
            total_refs: bundle.index.total_refs,
            blobs_present: blobs.len(),
            blobs_missing: 0,
        },
        blobs,
    })
}

// ================================================================
// Bundle ingestion (into local store)
// ================================================================

/// Ingest result.
#[derive(Debug, Clone)]
pub struct IngestResult {
    pub machine_id: String,
    pub blobs_admitted: usize,
    pub blobs_skipped: usize,
    pub blobs_rejected: usize,
    pub rejections: Vec<IngestRejection>,
}

#[derive(Debug, Clone)]
pub struct IngestRejection {
    pub digest: String,
    pub reason: String,
}

/// Ingest a bundle into the local store.
///
/// Verifies every blob before admission. Tampered blobs are rejected.
/// The manifest is stored as a machine spec.
pub fn ingest(
    store: &mut LocalStore,
    bundle: &MachineBundle,
) -> Result<IngestResult, BundleError> {
    // Verify manifest integrity
    if !bundle.manifest.machine_id.is_empty() && !bundle.manifest.verify_id() {
        return Err(BundleError::ManifestTampered);
    }

    let mut admitted = 0;
    let mut skipped = 0;
    let mut rejected = 0;
    let mut rejections = Vec::new();

    // Build a lookup from digest → artifact ref for size/media_type
    let ref_map: BTreeMap<&str, &ArtifactRef> = bundle.manifest.all_artifact_refs()
        .into_iter()
        .map(|r| (r.digest.as_str(), r))
        .collect();

    for (digest, data) in &bundle.blobs {
        if store.has(digest) {
            skipped += 1;
            continue;
        }

        // Get the artifact ref for this blob
        let artifact = match ref_map.get(digest.as_str()) {
            Some(r) => *r,
            None => {
                rejections.push(IngestRejection {
                    digest: digest.clone(),
                    reason: "blob not referenced in manifest".into(),
                });
                rejected += 1;
                continue;
            }
        };

        match store.admit(artifact, data) {
            Ok(()) => admitted += 1,
            Err(e) => {
                rejections.push(IngestRejection {
                    digest: digest.clone(),
                    reason: format!("{:?}", e),
                });
                rejected += 1;
            }
        }
    }

    // Store the machine spec
    store.put_machine(&bundle.manifest);

    let machine_id = if bundle.manifest.machine_id.is_empty() {
        bundle.manifest.compute_id()
    } else {
        bundle.manifest.machine_id.clone()
    };

    Ok(IngestResult {
        machine_id,
        blobs_admitted: admitted,
        blobs_skipped: skipped,
        blobs_rejected: rejected,
        rejections,
    })
}

// ================================================================
// Bundle inspection
// ================================================================

/// Human-readable bundle summary.
pub fn inspect(bundle: &MachineBundle) -> String {
    let mut lines = Vec::new();
    lines.push(format!("machine: {}", bundle.manifest.name));
    lines.push(format!("machine_id: {}", bundle.manifest.machine_id));
    lines.push(format!("mode: {:?}", bundle.index.mode));
    lines.push(format!("refs: {} total, {} present, {} missing",
        bundle.index.total_refs, bundle.index.blobs_present, bundle.index.blobs_missing));

    let total_size: u64 = bundle.index.entries.iter()
        .filter(|e| e.present)
        .map(|e| e.size)
        .sum();
    lines.push(format!("bundle_size: {} bytes", total_size));

    for entry in &bundle.index.entries {
        let status = if entry.present { "present" } else { "missing" };
        lines.push(format!("  {} [{}] {} bytes {}",
            &entry.digest[..20.min(entry.digest.len())],
            status, entry.size, entry.media_type));
    }

    lines.join("\n")
}

/// Missing refs in a bundle.
pub fn missing_refs(bundle: &MachineBundle) -> Vec<&IndexEntry> {
    bundle.index.entries.iter().filter(|e| !e.present).collect()
}

// ================================================================
// Errors
// ================================================================

#[derive(Debug, Clone)]
pub enum BundleError {
    MissingBlob { digest: String },
    DigestMismatch { expected: String, computed: String },
    SizeMismatch { digest: String, expected: u64, actual: u64 },
    ManifestTampered,
    ResolveFailed { digest: String, reason: String },
}

impl BundleError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::MissingBlob { .. } => "missing_blob",
            Self::DigestMismatch { .. } => "digest_mismatch",
            Self::SizeMismatch { .. } => "size_mismatch",
            Self::ManifestTampered => "manifest_tampered",
            Self::ResolveFailed { .. } => "resolve_failed",
        }
    }
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// Helper: create a store with real blobs matching a spec.
    fn store_with_spec() -> (LocalStore, MachineSpec) {
        let mut store = LocalStore::new();

        let kernel_data = b"linux kernel image".to_vec();
        let rootfs_data = b"initrd contents".to_vec();

        let kernel_ref = store.put(&kernel_data, MEDIA_BZIMAGE).unwrap();
        let rootfs_ref = store.put(&rootfs_data, MEDIA_INITRD).unwrap();

        let mut spec = MachineSpec {
            schema_version: SPEC_SCHEMA_VERSION.into(),
            name: "bundle-test".into(),
            machine_id: String::new(),
            capability_profile: CapabilityProfile {
                trust_mode: "strict".into(),
                filesystem: true,
                network: false,
                compute: false,
                repository: false,
                memory_bytes: 64 * 1024 * 1024,
                cpus: 1,
            },
            kernel_profile: None,
            kernel_ref,
            rootfs_ref: Some(rootfs_ref),
            disk_refs: Vec::new(),
            snapshot_refs: Vec::new(),
            tool_refs: Vec::new(),
            restore_policy: None,
            network_attachments: Vec::new(),
            network_policy: None,
            policy_ref: None,
            deployment_hints: Vec::new(),
        };
        spec.seal();
        store.put_machine(&spec);

        (store, spec)
    }

    // ---- S4.1: hydrated bundle contains every reachable ArtifactRef ----

    #[test]
    fn s4_1_hydrated_has_all_blobs() {
        let (store, spec) = store_with_spec();
        let bundle = create_bundle(&store, &spec, BundleMode::Hydrated).unwrap();

        assert_eq!(bundle.index.mode, BundleMode::Hydrated);
        assert_eq!(bundle.index.blobs_present, 2); // kernel + rootfs
        assert_eq!(bundle.index.blobs_missing, 0);
        assert_eq!(bundle.blobs.len(), 2);

        for entry in &bundle.index.entries {
            assert!(entry.present);
            assert!(bundle.blobs.contains_key(&entry.digest));
        }
    }

    #[test]
    fn hydrated_fails_if_blob_missing() {
        let (mut store, mut spec) = store_with_spec();
        // Add a tool ref with no blob in store
        let tool_digest = "blake3:aaaa000011112222333344445555666677778888999900001111222233334444";
        spec.tool_refs.push(ToolRef {
            name: "jq".into(),
            version: "1.7.1".into(),
            artifact: artifact_ref(tool_digest, 100, MEDIA_TOOL_PACKAGE),
        });

        let err = create_bundle(&store, &spec, BundleMode::Hydrated).unwrap_err();
        assert_eq!(err.code(), "missing_blob");
    }

    // ---- S4.2: dehydrated bundle contains no required blobs ----

    #[test]
    fn s4_2_dehydrated_has_no_blobs() {
        let (store, spec) = store_with_spec();
        let bundle = create_bundle(&store, &spec, BundleMode::Dehydrated).unwrap();

        assert_eq!(bundle.index.mode, BundleMode::Dehydrated);
        assert_eq!(bundle.index.blobs_present, 0);
        assert_eq!(bundle.index.blobs_missing, 2);
        assert!(bundle.blobs.is_empty());

        for entry in &bundle.index.entries {
            assert!(!entry.present);
        }
    }

    // ---- S4.3: ingest verifies every blob ----

    #[test]
    fn s4_3_ingest_admits_verified_blobs() {
        let (store, spec) = store_with_spec();
        let bundle = create_bundle(&store, &spec, BundleMode::Hydrated).unwrap();

        // Ingest into a fresh store
        let mut target = LocalStore::new();
        let result = ingest(&mut target, &bundle).unwrap();

        assert_eq!(result.blobs_admitted, 2);
        assert_eq!(result.blobs_rejected, 0);
        assert!(target.has(&spec.kernel_ref.digest));
    }

    // ---- S4.4: tampered bundle blob rejected ----

    #[test]
    fn s4_4_tampered_blob_rejected() {
        let (store, spec) = store_with_spec();
        let mut bundle = create_bundle(&store, &spec, BundleMode::Hydrated).unwrap();

        // Tamper with a blob
        let first_digest = bundle.index.entries[0].digest.clone();
        if let Some(data) = bundle.blobs.get_mut(&first_digest) {
            data[0] ^= 0xFF; // flip a byte
        }

        let mut target = LocalStore::new();
        let result = ingest(&mut target, &bundle).unwrap();

        assert!(result.blobs_rejected > 0);
        assert!(!result.rejections.is_empty());
    }

    // ---- S4.5: tampered manifest fails verify_id ----

    #[test]
    fn s4_5_tampered_manifest_rejected() {
        let (store, spec) = store_with_spec();
        let mut bundle = create_bundle(&store, &spec, BundleMode::Hydrated).unwrap();

        // Tamper with manifest
        bundle.manifest.name = "evil-machine".into();

        let mut target = LocalStore::new();
        let err = ingest(&mut target, &bundle).unwrap_err();
        assert_eq!(err.code(), "manifest_tampered");
    }

    // ---- S4.6: hydrated bundle can materialize offline ----

    #[test]
    fn s4_6_hydrated_materializes_offline() {
        let (store, spec) = store_with_spec();
        let bundle = create_bundle(&store, &spec, BundleMode::Hydrated).unwrap();

        // Ingest into fresh store
        let mut target = LocalStore::new();
        ingest(&mut target, &bundle).unwrap();

        // Materialize with no network (panics if called)
        let result = target.materialize(&spec, |_| {
            panic!("hydrated bundle should not need resolver");
        });

        assert!(result.complete);
        assert_eq!(result.cached.len(), 2);
        assert_eq!(result.resolved.len(), 0);
    }

    // ---- S4.7: dehydrated bundle requires resolver ----

    #[test]
    fn s4_7_dehydrated_requires_resolver() {
        let (store, spec) = store_with_spec();
        let bundle = create_bundle(&store, &spec, BundleMode::Dehydrated).unwrap();

        // Ingest dehydrated bundle (no blobs)
        let mut target = LocalStore::new();
        ingest(&mut target, &bundle).unwrap();

        // Missing artifacts
        let missing = target.missing_artifacts(&spec);
        assert_eq!(missing.len(), 2);
    }

    // ---- S4.8: bundle create is deterministic ----

    #[test]
    fn s4_8_deterministic_creation() {
        let (store, spec) = store_with_spec();

        let b1 = create_bundle(&store, &spec, BundleMode::Hydrated).unwrap();
        let b2 = create_bundle(&store, &spec, BundleMode::Hydrated).unwrap();

        // Index is identical
        let j1 = serde_json::to_string(&b1.index).unwrap();
        let j2 = serde_json::to_string(&b2.index).unwrap();
        assert_eq!(j1, j2);

        // Manifest is identical
        assert_eq!(b1.manifest.to_json(), b2.manifest.to_json());

        // Blobs are identical
        assert_eq!(b1.blobs.len(), b2.blobs.len());
        for (digest, data) in &b1.blobs {
            assert_eq!(data, b2.blobs.get(digest).unwrap());
        }
    }

    // ---- S4.9: partial bundle reports missing refs ----

    #[test]
    fn s4_9_partial_reports_missing() {
        let (mut store, mut spec) = store_with_spec();

        // Add a tool ref with no blob
        let tool_digest = "blake3:aaaa000011112222333344445555666677778888999900001111222233334444";
        spec.tool_refs.push(ToolRef {
            name: "jq".into(),
            version: "1.7.1".into(),
            artifact: artifact_ref(tool_digest, 100, MEDIA_TOOL_PACKAGE),
        });

        let bundle = create_bundle(&store, &spec, BundleMode::Partial).unwrap();

        assert_eq!(bundle.index.mode, BundleMode::Partial);
        assert_eq!(bundle.index.blobs_present, 2);  // kernel + rootfs
        assert_eq!(bundle.index.blobs_missing, 1);   // jq

        let missing = missing_refs(&bundle);
        assert_eq!(missing.len(), 1);
        assert_eq!(missing[0].digest, tool_digest);
    }

    // ---- Dehydrate / hydrate cycle ----

    #[test]
    fn dehydrate_strips_blobs() {
        let (store, spec) = store_with_spec();
        let full = create_bundle(&store, &spec, BundleMode::Hydrated).unwrap();
        assert_eq!(full.blobs.len(), 2);

        let thin = dehydrate(&full);
        assert!(thin.blobs.is_empty());
        assert_eq!(thin.index.mode, BundleMode::Dehydrated);
        assert_eq!(thin.manifest.machine_id, full.manifest.machine_id);
    }

    #[test]
    fn hydrate_resolves_missing() {
        let (store, spec) = store_with_spec();
        let full = create_bundle(&store, &spec, BundleMode::Hydrated).unwrap();
        let thin = dehydrate(&full);

        // Hydrate using blobs from original store
        let rehydrated = hydrate(&thin, |artifact| {
            store.get(&artifact.digest)
                .map(|d| d.to_vec())
                .ok_or_else(|| "not found".into())
        }).unwrap();

        assert_eq!(rehydrated.index.mode, BundleMode::Hydrated);
        assert_eq!(rehydrated.blobs.len(), 2);
        assert_eq!(rehydrated.manifest.machine_id, full.manifest.machine_id);
    }

    #[test]
    fn hydrate_rejects_bad_data() {
        let (store, spec) = store_with_spec();
        let thin = create_bundle(&store, &spec, BundleMode::Dehydrated).unwrap();

        let err = hydrate(&thin, |artifact| {
            // Return wrong-sized data
            Ok(vec![0u8; 1])
        }).unwrap_err();

        assert_eq!(err.code(), "size_mismatch");
    }

    // ---- Inspect ----

    #[test]
    fn inspect_readable() {
        let (store, spec) = store_with_spec();
        let bundle = create_bundle(&store, &spec, BundleMode::Hydrated).unwrap();
        let output = inspect(&bundle);

        assert!(output.contains("bundle-test"));
        assert!(output.contains("Hydrated"));
        assert!(output.contains("2 total"));
        assert!(output.contains("2 present"));
        assert!(output.contains("0 missing"));
    }

    // ---- Identity preserved ----

    #[test]
    fn bundle_preserves_machine_id() {
        let (store, spec) = store_with_spec();
        let bundle = create_bundle(&store, &spec, BundleMode::Hydrated).unwrap();

        assert_eq!(bundle.manifest.machine_id, spec.machine_id);
        assert!(bundle.manifest.verify_id());

        let thin = dehydrate(&bundle);
        assert_eq!(thin.manifest.machine_id, spec.machine_id);
    }

    // ---- Ingest dedup ----

    #[test]
    fn ingest_skips_existing_blobs() {
        let (store, spec) = store_with_spec();
        let bundle = create_bundle(&store, &spec, BundleMode::Hydrated).unwrap();

        // First ingest
        let mut target = LocalStore::new();
        let r1 = ingest(&mut target, &bundle).unwrap();
        assert_eq!(r1.blobs_admitted, 2);

        // Second ingest — same blobs already exist
        let r2 = ingest(&mut target, &bundle).unwrap();
        assert_eq!(r2.blobs_admitted, 0);
        assert_eq!(r2.blobs_skipped, 2);
    }
}
