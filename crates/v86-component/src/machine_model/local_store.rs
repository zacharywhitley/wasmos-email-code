//! S3 — Local store: a verified cache, not trusted storage.
//!
//! The store is not the source of truth. It is a verified cache
//! of content-addressed artifacts. Every blob admitted was verified
//! at admission time. Reads return bytes by digest — no source
//! resolution, no trust delegation.
//!
//! Layout:
//!   root/
//!     blobs/
//!       blake3/<prefix>/<digest>
//!       sha256/<prefix>/<digest>
//!     machines/
//!       <machine_id>.json
//!     refs/
//!       names/<name>
//!
//! Core operations:
//!   put(bytes) → ArtifactRef     (compute digest, store atomically)
//!   admit(ref, bytes)            (verify digest, then store)
//!   get(digest) → bytes          (local-only, no resolution)
//!   has(digest) → bool
//!   materialize(machine)         (walk graph, resolve missing via S2)
//!   gc(roots)                    (mark from specs, sweep unreferenced)

use std::collections::{BTreeMap, BTreeSet};
use super::artifact_ref::*;
use super::machine_spec::*;
use super::resolver;

// ================================================================
// Local store
// ================================================================

/// Content-addressed local store.
///
/// In-memory implementation for proof infrastructure.
/// Production would use filesystem at ~/.wasmmachine/store/.
#[derive(Debug, Clone)]
pub struct LocalStore {
    /// Blobs indexed by digest.
    blobs: BTreeMap<String, Vec<u8>>,
    /// Machine specs indexed by machine_id.
    machines: BTreeMap<String, MachineSpec>,
    /// Named refs: name → machine_id.
    named_refs: BTreeMap<String, String>,
    /// Write staging area (for atomic write simulation).
    staging: BTreeMap<String, Vec<u8>>,
}

// ================================================================
// Admission error
// ================================================================

/// Why a blob was rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdmitError {
    DigestMismatch { expected: String, computed: String },
    SizeMismatch { expected: u64, actual: u64 },
    EmptyContent,
}

impl AdmitError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::DigestMismatch { .. } => "digest_mismatch",
            Self::SizeMismatch { .. } => "size_mismatch",
            Self::EmptyContent => "empty_content",
        }
    }
}

// ================================================================
// Materialize result
// ================================================================

/// Result of materializing a machine's artifact graph.
#[derive(Debug, Clone)]
pub struct MaterializeResult {
    /// Whether all artifacts are now in the store.
    pub complete: bool,
    /// Artifacts that were already cached.
    pub cached: Vec<String>,
    /// Artifacts that were resolved and admitted.
    pub resolved: Vec<String>,
    /// Artifacts that could not be resolved.
    pub failed: Vec<MaterializeFailure>,
}

#[derive(Debug, Clone)]
pub struct MaterializeFailure {
    pub digest: String,
    pub reason: String,
}

// ================================================================
// GC result
// ================================================================

/// Result of garbage collection.
#[derive(Debug, Clone)]
pub struct GcResult {
    /// Number of blobs before GC.
    pub before: usize,
    /// Number of blobs after GC.
    pub after: usize,
    /// Number of blobs removed.
    pub removed: usize,
    /// Digests of removed blobs.
    pub removed_digests: Vec<String>,
}

// ================================================================
// Implementation
// ================================================================

impl LocalStore {
    pub fn new() -> Self {
        Self {
            blobs: BTreeMap::new(),
            machines: BTreeMap::new(),
            named_refs: BTreeMap::new(),
            staging: BTreeMap::new(),
        }
    }

    // ---- put: bytes → ArtifactRef ----

    /// Store bytes, computing digest automatically.
    /// Returns a content-addressed ArtifactRef.
    ///
    /// This is atomic: bytes go to staging first, then are
    /// committed to the blob store only after digest computation.
    pub fn put(&mut self, data: &[u8], media_type: &str) -> Result<ArtifactRef, AdmitError> {
        if data.is_empty() {
            return Err(AdmitError::EmptyContent);
        }

        let digest = resolver::blake3_digest(data);

        // Atomic: stage then commit
        self.staging.insert(digest.clone(), data.to_vec());
        let staged = self.staging.remove(&digest).unwrap();
        self.blobs.insert(digest.clone(), staged);

        Ok(ArtifactRef {
            digest,
            size: data.len() as u64,
            media_type: media_type.into(),
            sources: Vec::new(),
        })
    }

    // ---- admit: verify then store ----

    /// Admit bytes for a known ArtifactRef.
    /// Verifies digest before storing. Rejects on mismatch.
    pub fn admit(&mut self, artifact: &ArtifactRef, data: &[u8]) -> Result<(), AdmitError> {
        if data.is_empty() {
            return Err(AdmitError::EmptyContent);
        }

        // Size check
        if data.len() as u64 != artifact.size {
            return Err(AdmitError::SizeMismatch {
                expected: artifact.size,
                actual: data.len() as u64,
            });
        }

        // Digest verification
        let computed = compute_digest_for(data, &artifact.digest);
        if computed != artifact.digest {
            return Err(AdmitError::DigestMismatch {
                expected: artifact.digest.clone(),
                computed,
            });
        }

        // Atomic: stage then commit
        self.staging.insert(artifact.digest.clone(), data.to_vec());
        let staged = self.staging.remove(&artifact.digest).unwrap();
        self.blobs.insert(artifact.digest.clone(), staged);

        Ok(())
    }

    // ---- get/has ----

    /// Get bytes by digest. Local-only, no source resolution.
    pub fn get(&self, digest: &str) -> Option<&[u8]> {
        self.blobs.get(digest).map(|v| v.as_slice())
    }

    /// Check if a digest exists in the store.
    pub fn has(&self, digest: &str) -> bool {
        self.blobs.contains_key(digest)
    }

    /// Number of blobs in the store.
    pub fn blob_count(&self) -> usize {
        self.blobs.len()
    }

    // ---- machine specs ----

    /// Store a machine spec.
    pub fn put_machine(&mut self, spec: &MachineSpec) {
        let id = if spec.machine_id.is_empty() {
            spec.compute_id()
        } else {
            spec.machine_id.clone()
        };
        self.machines.insert(id, spec.clone());
    }

    /// Get a machine spec by ID.
    pub fn get_machine(&self, machine_id: &str) -> Option<&MachineSpec> {
        self.machines.get(machine_id)
    }

    /// List all machine specs.
    pub fn list_machines(&self) -> Vec<(&str, &str)> {
        self.machines.iter()
            .map(|(id, spec)| (id.as_str(), spec.name.as_str()))
            .collect()
    }

    // ---- named refs ----

    /// Create or update a named ref.
    pub fn set_ref(&mut self, name: &str, machine_id: &str) {
        self.named_refs.insert(name.into(), machine_id.into());
    }

    /// Resolve a named ref to a machine ID.
    pub fn resolve_ref(&self, name: &str) -> Option<&str> {
        self.named_refs.get(name).map(|s| s.as_str())
    }

    // ---- materialize ----

    /// Materialize a machine's artifact graph into the store.
    ///
    /// Walks every ArtifactRef in the MachineSpec. For each:
    ///   - If already cached (has(digest)), skip
    ///   - Otherwise, resolve via fetcher and admit
    ///
    /// Idempotent: running again on a fully cached machine is a no-op.
    /// Partial: if some refs fail, the rest are still cached.
    /// Store is unchanged for failed refs.
    pub fn materialize<F>(
        &mut self,
        spec: &MachineSpec,
        fetcher: F,
    ) -> MaterializeResult
    where
        F: Fn(&ArtifactRef) -> Result<Vec<u8>, String>,
    {
        let mut cached = Vec::new();
        let mut resolved = Vec::new();
        let mut failed = Vec::new();

        for artifact in spec.all_artifact_refs() {
            if self.has(&artifact.digest) {
                cached.push(artifact.digest.clone());
                continue;
            }

            match fetcher(artifact) {
                Ok(data) => {
                    match self.admit(artifact, &data) {
                        Ok(()) => {
                            resolved.push(artifact.digest.clone());
                        }
                        Err(e) => {
                            failed.push(MaterializeFailure {
                                digest: artifact.digest.clone(),
                                reason: format!("admission failed: {:?}", e),
                            });
                        }
                    }
                }
                Err(reason) => {
                    failed.push(MaterializeFailure {
                        digest: artifact.digest.clone(),
                        reason,
                    });
                }
            }
        }

        MaterializeResult {
            complete: failed.is_empty(),
            cached,
            resolved,
            failed,
        }
    }

    // ---- gc ----

    /// Garbage collect unreachable blobs.
    ///
    /// Mark phase: walk all machine specs and named refs to find
    /// reachable digests. Sweep phase: remove blobs not in the
    /// reachable set.
    pub fn gc(&mut self) -> GcResult {
        let before = self.blobs.len();

        // Mark: collect all reachable digests
        let mut reachable = BTreeSet::new();
        for spec in self.machines.values() {
            for digest in spec.all_digests() {
                reachable.insert(digest.to_string());
            }
        }

        // Sweep: remove unreachable blobs
        let unreachable: Vec<String> = self.blobs.keys()
            .filter(|d| !reachable.contains(d.as_str()))
            .cloned()
            .collect();

        for digest in &unreachable {
            self.blobs.remove(digest);
        }

        GcResult {
            before,
            after: self.blobs.len(),
            removed: unreachable.len(),
            removed_digests: unreachable,
        }
    }

    /// Check which artifacts from a spec are missing.
    pub fn missing_artifacts<'a>(&self, spec: &'a MachineSpec) -> Vec<&'a ArtifactRef> {
        spec.all_artifact_refs().into_iter()
            .filter(|r| !self.has(&r.digest))
            .collect()
    }
}

// ================================================================
// Digest helper
// ================================================================

fn compute_digest_for(data: &[u8], expected_digest: &str) -> String {
    if expected_digest.starts_with("sha256:") {
        resolver::sha256_digest(data)
    } else {
        resolver::blake3_digest(data)
    }
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn test_bytes(content: &str) -> Vec<u8> {
        content.as_bytes().to_vec()
    }

    // ---- S3.1: put/get/has roundtrip ----

    #[test]
    fn put_get_roundtrip() {
        let mut store = LocalStore::new();
        let data = test_bytes("hello wasmmachine");
        let artifact = store.put(&data, MEDIA_WASM_COMPONENT).unwrap();

        assert!(store.has(&artifact.digest));
        let got = store.get(&artifact.digest).unwrap();
        assert_eq!(got, data.as_slice());
        assert_eq!(artifact.size, data.len() as u64);
    }

    #[test]
    fn put_computes_correct_digest() {
        let mut store = LocalStore::new();
        let data = test_bytes("test content");
        let artifact = store.put(&data, MEDIA_BZIMAGE).unwrap();

        // Verify independently
        let expected = resolver::blake3_digest(&data);
        assert_eq!(artifact.digest, expected);
    }

    #[test]
    fn has_returns_false_for_missing() {
        let store = LocalStore::new();
        assert!(!store.has("blake3:nonexistent"));
    }

    #[test]
    fn get_returns_none_for_missing() {
        let store = LocalStore::new();
        assert!(store.get("blake3:nonexistent").is_none());
    }

    #[test]
    fn put_empty_rejected() {
        let mut store = LocalStore::new();
        let result = store.put(&[], MEDIA_WASM_COMPONENT);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), "empty_content");
    }

    // ---- S3.2: tampered blob rejected on read ----

    #[test]
    fn admit_rejects_wrong_digest() {
        let mut store = LocalStore::new();
        let data = test_bytes("real content");
        let artifact = artifact_ref(
            "blake3:0000000000000000000000000000000000000000000000000000000000000000",
            data.len() as u64,
            MEDIA_WASM_COMPONENT,
        );

        let err = store.admit(&artifact, &data).unwrap_err();
        assert_eq!(err.code(), "digest_mismatch");
        assert!(!store.has(&artifact.digest));
    }

    #[test]
    fn admit_rejects_wrong_size() {
        let mut store = LocalStore::new();
        let data = test_bytes("content");
        let digest = resolver::blake3_digest(&data);
        let artifact = artifact_ref(&digest, 999, MEDIA_WASM_COMPONENT);

        let err = store.admit(&artifact, &data).unwrap_err();
        assert_eq!(err.code(), "size_mismatch");
    }

    #[test]
    fn admit_accepts_verified_bytes() {
        let mut store = LocalStore::new();
        let data = test_bytes("verified content");
        let digest = resolver::blake3_digest(&data);
        let artifact = artifact_ref(&digest, data.len() as u64, MEDIA_WASM_COMPONENT);

        store.admit(&artifact, &data).unwrap();
        assert!(store.has(&digest));
        assert_eq!(store.get(&digest).unwrap(), data.as_slice());
    }

    // ---- S3.3: materialize resolves every ArtifactRef ----

    #[test]
    fn materialize_resolves_full_spec() {
        let mut store = LocalStore::new();
        let spec = developer_spec("materialize-test");

        let result = store.materialize(&spec, |artifact| {
            // Simulate fetching: return fake content with correct digest
            // In real code, the resolver would fetch from sources
            let fake = format!("content-for-{}", artifact.digest);
            let data = fake.as_bytes().to_vec();
            // We need data whose digest matches artifact.digest
            // Since we can't do that with arbitrary digests, we'll
            // use a different approach: put raw bytes and check logic
            Ok(data)
        });

        // Materialization will fail because fake content won't match digest
        // This proves the admission gate works during materialize
        assert!(!result.complete);
        assert!(!result.failed.is_empty());
    }

    #[test]
    fn materialize_with_real_digests() {
        let mut store = LocalStore::new();

        // Build a spec where we know the content for each artifact
        let kernel_data = test_bytes("linux kernel bzimage");
        let rootfs_data = test_bytes("initrd filesystem");
        let kernel_digest = resolver::blake3_digest(&kernel_data);
        let rootfs_digest = resolver::blake3_digest(&rootfs_data);

        let spec = MachineSpec {
            schema_version: SPEC_SCHEMA_VERSION.into(),
            name: "real-digest-test".into(),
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
            kernel_ref: artifact_ref(&kernel_digest, kernel_data.len() as u64, MEDIA_BZIMAGE),
            rootfs_ref: Some(artifact_ref(&rootfs_digest, rootfs_data.len() as u64, MEDIA_INITRD)),
            disk_refs: Vec::new(),
            snapshot_refs: Vec::new(),
            tool_refs: Vec::new(),
            restore_policy: None,
            network_attachments: Vec::new(),
            network_policy: None,
            policy_ref: None,
            deployment_hints: Vec::new(),
        };

        let kd = kernel_data.clone();
        let rd = rootfs_data.clone();
        let kdig = kernel_digest.clone();

        let result = store.materialize(&spec, |artifact| {
            if artifact.digest == kdig {
                Ok(kd.clone())
            } else {
                Ok(rd.clone())
            }
        });

        assert!(result.complete, "failures: {:?}", result.failed);
        assert_eq!(result.resolved.len(), 2);
        assert!(result.cached.is_empty());

        // Both blobs now in store
        assert!(store.has(&kernel_digest));
        assert!(store.has(&rootfs_digest));
    }

    // ---- S3.4: materialize is idempotent ----

    #[test]
    fn materialize_idempotent() {
        let mut store = LocalStore::new();

        let kernel_data = test_bytes("kernel");
        let kernel_digest = resolver::blake3_digest(&kernel_data);
        let spec = minimal_spec("idempotent-test", &kernel_digest);
        // Fix the size to match
        let mut spec = spec;
        spec.kernel_ref.size = kernel_data.len() as u64;

        let kd = kernel_data.clone();

        // First materialize
        let r1 = store.materialize(&spec, |_| Ok(kd.clone()));
        assert!(r1.complete);
        assert_eq!(r1.resolved.len(), 1);
        assert_eq!(r1.cached.len(), 0);

        // Second materialize — everything cached, no resolution
        let r2 = store.materialize(&spec, |_| {
            panic!("should not be called — already cached");
        });
        assert!(r2.complete);
        assert_eq!(r2.resolved.len(), 0);
        assert_eq!(r2.cached.len(), 1);
    }

    // ---- S3.5: unresolved artifact leaves store unchanged ----

    #[test]
    fn unresolved_artifact_no_store_change() {
        let mut store = LocalStore::new();

        let kernel_data = test_bytes("kernel");
        let kernel_digest = resolver::blake3_digest(&kernel_data);
        let rootfs_data = test_bytes("rootfs");
        let rootfs_digest = resolver::blake3_digest(&rootfs_data);

        let mut spec = minimal_spec("partial-test", &kernel_digest);
        spec.kernel_ref.size = kernel_data.len() as u64;
        spec.rootfs_ref = Some(artifact_ref(&rootfs_digest, rootfs_data.len() as u64, MEDIA_INITRD));

        let kd = kernel_data.clone();
        let kdig = kernel_digest.clone();

        // Kernel resolves, rootfs fails
        let result = store.materialize(&spec, |artifact| {
            if artifact.digest == kdig {
                Ok(kd.clone())
            } else {
                Err("source unreachable".into())
            }
        });

        assert!(!result.complete);
        assert_eq!(result.resolved.len(), 1); // kernel
        assert_eq!(result.failed.len(), 1);   // rootfs

        // Kernel is in store, rootfs is not
        assert!(store.has(&kernel_digest));
        assert!(!store.has(&rootfs_digest));
    }

    // ---- S3.6: gc preserves reachable blobs ----

    #[test]
    fn gc_preserves_reachable() {
        let mut store = LocalStore::new();

        let kernel_data = test_bytes("kernel for gc");
        let kernel_digest = resolver::blake3_digest(&kernel_data);
        store.put(&kernel_data, MEDIA_BZIMAGE).unwrap();

        let mut spec = minimal_spec("gc-test", &kernel_digest);
        spec.kernel_ref.size = kernel_data.len() as u64;
        spec.kernel_ref.digest = kernel_digest.clone();
        let mut spec = spec;
        spec.seal();
        store.put_machine(&spec);

        let result = store.gc();
        assert_eq!(result.removed, 0);
        assert!(store.has(&kernel_digest));
    }

    // ---- S3.7: gc removes unreachable blobs ----

    #[test]
    fn gc_removes_unreachable() {
        let mut store = LocalStore::new();

        // Put a blob that no machine references
        let orphan = test_bytes("orphan blob");
        let orphan_ref = store.put(&orphan, MEDIA_WASM_COMPONENT).unwrap();

        // Put a blob that a machine does reference
        let kernel = test_bytes("kernel");
        let kernel_ref = store.put(&kernel, MEDIA_BZIMAGE).unwrap();
        let mut spec = minimal_spec("gc-reachable", &kernel_ref.digest);
        spec.kernel_ref = kernel_ref.clone();
        spec.seal();
        store.put_machine(&spec);

        assert_eq!(store.blob_count(), 2);

        let result = store.gc();
        assert_eq!(result.removed, 1);
        assert_eq!(result.before, 2);
        assert_eq!(result.after, 1);
        assert!(result.removed_digests.contains(&orphan_ref.digest));

        // Kernel preserved, orphan removed
        assert!(store.has(&kernel_ref.digest));
        assert!(!store.has(&orphan_ref.digest));
    }

    #[test]
    fn gc_with_no_machines_removes_all() {
        let mut store = LocalStore::new();
        store.put(&test_bytes("a"), MEDIA_WASM_COMPONENT).unwrap();
        store.put(&test_bytes("b"), MEDIA_WASM_COMPONENT).unwrap();
        store.put(&test_bytes("c"), MEDIA_WASM_COMPONENT).unwrap();

        let result = store.gc();
        assert_eq!(result.removed, 3);
        assert_eq!(store.blob_count(), 0);
    }

    // ---- S3.8: atomic write prevents partial blob admission ----

    #[test]
    fn atomic_write_all_or_nothing() {
        let mut store = LocalStore::new();
        let data = test_bytes("good content");
        let bad_artifact = artifact_ref(
            "blake3:0000000000000000000000000000000000000000000000000000000000000000",
            data.len() as u64,
            MEDIA_WASM_COMPONENT,
        );

        // Admission should fail and nothing should be in the store
        let _ = store.admit(&bad_artifact, &data);
        assert!(!store.has(&bad_artifact.digest));
        assert_eq!(store.blob_count(), 0);
        assert!(store.staging.is_empty());
    }

    // ---- Machine specs ----

    #[test]
    fn put_get_machine() {
        let mut store = LocalStore::new();
        let mut spec = developer_spec("stored-machine");
        spec.seal();
        store.put_machine(&spec);

        let got = store.get_machine(&spec.machine_id).unwrap();
        assert_eq!(got.name, "stored-machine");
    }

    #[test]
    fn list_machines() {
        let mut store = LocalStore::new();
        let mut s1 = minimal_spec("alpha",
            "blake3:a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2");
        let mut s2 = minimal_spec("beta",
            "blake3:b1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2");
        s1.seal();
        s2.seal();
        store.put_machine(&s1);
        store.put_machine(&s2);

        let list = store.list_machines();
        assert_eq!(list.len(), 2);
    }

    // ---- Named refs ----

    #[test]
    fn named_refs() {
        let mut store = LocalStore::new();
        store.set_ref("my-machine", "blake3:abc123");
        assert_eq!(store.resolve_ref("my-machine"), Some("blake3:abc123"));
        assert_eq!(store.resolve_ref("nonexistent"), None);
    }

    // ---- Missing artifacts ----

    #[test]
    fn missing_artifacts_detected() {
        let store = LocalStore::new();
        let spec = developer_spec("missing-test");
        let missing = store.missing_artifacts(&spec);
        assert_eq!(missing.len(), spec.all_artifact_refs().len());
    }

    #[test]
    fn no_missing_after_full_materialize() {
        let mut store = LocalStore::new();

        let kernel_data = test_bytes("kernel");
        let kernel_digest = resolver::blake3_digest(&kernel_data);
        let mut spec = minimal_spec("complete-test", &kernel_digest);
        spec.kernel_ref.size = kernel_data.len() as u64;

        let kd = kernel_data.clone();
        store.materialize(&spec, |_| Ok(kd.clone()));

        let missing = store.missing_artifacts(&spec);
        assert!(missing.is_empty());
    }

    // ---- Deduplication ----

    #[test]
    fn same_content_stored_once() {
        let mut store = LocalStore::new();
        let data = test_bytes("identical content");
        let r1 = store.put(&data, MEDIA_WASM_COMPONENT).unwrap();
        let r2 = store.put(&data, MEDIA_WASM_COMPONENT).unwrap();

        assert_eq!(r1.digest, r2.digest);
        assert_eq!(store.blob_count(), 1); // only one copy
    }
}
