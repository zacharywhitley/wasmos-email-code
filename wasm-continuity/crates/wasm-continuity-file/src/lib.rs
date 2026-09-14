//! File resource profile — bridges an in-memory reference filesystem to the
//! WasmOS continuity [`ResourceProfile`] trait.
//!
//! The workload observes a file by its (path, content-hash) identity.
//! [`freeze_resource`](FileResourceProfile::freeze_resource) reads the file
//! from the backing store, computes a BLAKE3 digest, and snapshots
//! `(path, digest_hex)` into [`ResourceState::profile_state`] with
//! [`Disposition::Revalidate`].
//! [`restore_resource`](FileResourceProfile::restore_resource) reads the file
//! at the same path on the destination store, recomputes the digest, and
//! either succeeds (digests match), fails with
//! [`ProfileError::NotFound`] (file missing), or fails with
//! [`ProfileError::Incompatible`] (content drift).
//! [`reconcile_effect`](FileResourceProfile::reconcile_effect) returns
//! [`ReconciliationOutcome::Ignored`]: files are not the effect journal in
//! this profile. A crash-consistent buffered-write journal that would let
//! freeze happen mid-write and reconcile the partial effect on the
//! destination is future work.
//!
//! ## Serialization
//!
//! [`ResourceState::profile_state`] is opaque bytes at the envelope level;
//! this profile encodes `(path, digest_hex)` as JSON, matching the KV
//! profile's convention and requiring no new dependencies.
//!
//! ## Digest
//!
//! BLAKE3 is used for the content hash: fast, cryptographically strong, and
//! already a workspace dependency. The digest is carried as its lowercase
//! hex encoding so the serialized `profile_state` is human-inspectable.
//!
//! ## Backend
//!
//! [`InMemoryFileStore`] is a reference backend for tests — a mutex-guarded
//! `HashMap<PathBuf, Vec<u8>>` that gives deterministic file state without
//! touching disk. A production embedder would replace it with a real FS
//! adapter of the same shape.

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use wasm_continuity::{
    CapabilityRequirement, Disposition, EffectState, ProfileError, ReconciliationOutcome,
    ResourceProfile, ResourceState, RestoreContext,
};

/// Profile name — matches [`ResourceState::profile`] and
/// [`EffectState::profile`] on any envelope this profile produces or
/// consumes.
pub const PROFILE_NAME: &str = "file";

/// In-memory reference filesystem backend.
///
/// Gives tests deterministic file state without touching disk. Production
/// embedders wire the profile to a real FS adapter with the same shape.
#[derive(Debug, Default)]
pub struct InMemoryFileStore {
    files: Mutex<HashMap<PathBuf, Vec<u8>>>,
}

impl InMemoryFileStore {
    /// Construct an empty file store. The workload wraps the returned
    /// value in an `Arc` and hands one clone to [`FileResourceProfile::new`]
    /// so freeze/restore see the same bytes it wrote.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Write `bytes` at `path`, replacing any existing entry. The workload
    /// calls this whenever it would otherwise touch the real filesystem,
    /// so that [`FileResourceProfile::freeze_resource`] can later hash the
    /// same bytes and stamp them into [`ResourceState::profile_state`].
    pub fn write(&self, path: impl Into<PathBuf>, bytes: impl Into<Vec<u8>>) {
        let mut guard = self.files.lock().expect("file store poisoned");
        guard.insert(path.into(), bytes.into());
    }

    /// Read the bytes at `path`, or `None` if no entry exists.
    /// [`FileResourceProfile::freeze_resource`] and its restore counterpart
    /// call this to compute the BLAKE3 digest that anchors
    /// [`Disposition::Revalidate`].
    #[must_use]
    pub fn read(&self, path: &Path) -> Option<Vec<u8>> {
        let guard = self.files.lock().expect("file store poisoned");
        guard.get(path).cloned()
    }

    /// Delete the entry at `path` if one exists; no-op otherwise. Tests
    /// use this to simulate a file that has vanished on the destination
    /// (making restore fail with [`ProfileError::NotFound`]).
    pub fn remove(&self, path: &Path) {
        let mut guard = self.files.lock().expect("file store poisoned");
        guard.remove(path);
    }
}

/// On-the-wire shape of [`ResourceState::profile_state`] for this profile.
///
/// JSON-encoded so the payload is human-inspectable and consistent with the
/// KV profile's convention. Not part of the public API — the trait surface
/// hands out opaque bytes.
#[derive(Debug, Serialize, Deserialize)]
struct FileProfileState {
    path: PathBuf,
    digest_hex: String,
}

/// Bridges an [`InMemoryFileStore`] to the [`ResourceProfile`] trait.
///
/// The store is held behind an `Arc` so the workload and the profile can
/// share the same backend: the workload writes files through the store, the
/// profile reads them through the same handle at freeze / restore time.
#[derive(Debug)]
pub struct FileResourceProfile {
    store: Arc<InMemoryFileStore>,
}

impl FileResourceProfile {
    /// Construct a profile bound to `store`. Register the returned value
    /// with the substrate's [`ProfileRegistry`](wasm_continuity::ProfileRegistry)
    /// under [`PROFILE_NAME`] on both the source and destination sides —
    /// the two ends must resolve the same profile name to see the same
    /// backing store on each host.
    #[must_use]
    pub fn new(store: Arc<InMemoryFileStore>) -> Self {
        Self { store }
    }

    /// Borrow the shared `Arc<InMemoryFileStore>` so the workload can keep
    /// writing files through the same handle the profile freezes from.
    #[must_use]
    pub fn store(&self) -> &Arc<InMemoryFileStore> {
        &self.store
    }
}

impl Default for FileResourceProfile {
    fn default() -> Self {
        Self::new(Arc::new(InMemoryFileStore::new()))
    }
}

impl ResourceProfile for FileResourceProfile {
    fn name(&self) -> &str {
        PROFILE_NAME
    }

    /// `logical_id` is the file path — the workload chose it, so we do not
    /// validate absolute vs relative. Reads the file's current content,
    /// computes its BLAKE3 digest, and JSON-encodes `(path, digest_hex)`
    /// into [`ResourceState::profile_state`] with [`Disposition::Revalidate`].
    fn freeze_resource(&self, logical_id: &str) -> Result<ResourceState, ProfileError> {
        let path = PathBuf::from(logical_id);
        let bytes = self
            .store
            .read(&path)
            .ok_or_else(|| ProfileError::NotFound(logical_id.to_owned()))?;
        let digest_hex = blake3::hash(&bytes).to_hex().to_string();
        let payload = FileProfileState {
            path: path.clone(),
            digest_hex,
        };
        let profile_state = serde_json::to_vec(&payload)
            .map_err(|e| ProfileError::Internal(format!("file profile_state serialize: {e}")))?;
        Ok(ResourceState {
            profile: PROFILE_NAME.to_owned(),
            logical_id: logical_id.to_owned(),
            disposition: Disposition::Revalidate,
            profile_state,
        })
    }

    /// Reads `(path, digest_hex)` from [`ResourceState::profile_state`],
    /// reads the file at `path` from the destination store, recomputes its
    /// BLAKE3 digest, and matches:
    /// * digest matches → `Ok(())`
    /// * file missing on destination → [`ProfileError::NotFound`]
    /// * digest differs → [`ProfileError::Incompatible`] with reason
    ///   `"content drift"`
    ///
    /// Returns [`ProfileError::Incompatible`] if [`ResourceState::profile`]
    /// does not match [`PROFILE_NAME`]. [`RestoreContext`] is currently
    /// unused.
    fn restore_resource(
        &self,
        state: &ResourceState,
        _ctx: &RestoreContext,
    ) -> Result<(), ProfileError> {
        if state.profile != PROFILE_NAME {
            return Err(ProfileError::Incompatible(format!(
                "expected profile {PROFILE_NAME}, got {}",
                state.profile
            )));
        }
        let payload: FileProfileState = serde_json::from_slice(&state.profile_state)
            .map_err(|e| ProfileError::Internal(format!("file profile_state deserialize: {e}")))?;
        let bytes = self
            .store
            .read(&payload.path)
            .ok_or_else(|| ProfileError::NotFound(payload.path.to_string_lossy().into_owned()))?;
        let actual_hex = blake3::hash(&bytes).to_hex().to_string();
        if actual_hex == payload.digest_hex {
            Ok(())
        } else {
            Err(ProfileError::Incompatible(format!(
                "content drift at {}: expected digest {}, got {}",
                payload.path.display(),
                payload.digest_hex,
                actual_hex
            )))
        }
    }

    /// Files do not carry effect state in this profile — the file store is
    /// not the operation journal — so an effect from this profile
    /// reconciles to [`ReconciliationOutcome::Ignored`]. An effect from
    /// another profile is still rejected with [`ProfileError::Incompatible`]
    /// (the trait's provenance invariant: profiles must not silently
    /// accept effects tagged for someone else). A crash-consistent
    /// buffered-write journal that would surface `Succeeded` / `Failed` /
    /// `Indeterminate` for mid-write freezes is future work.
    fn reconcile_effect(
        &self,
        effect: &EffectState,
    ) -> Result<ReconciliationOutcome, ProfileError> {
        if effect.profile != PROFILE_NAME {
            return Err(ProfileError::Incompatible(format!(
                "expected profile {PROFILE_NAME}, got {}",
                effect.profile
            )));
        }
        Ok(ReconciliationOutcome::Ignored)
    }

    fn capability_requirements(&self, logical_id: &str) -> Vec<CapabilityRequirement> {
        vec![CapabilityRequirement {
            name: format!("file:{logical_id}"),
            scope: Some("read".into()),
            claims: serde_json::json!({ "path": logical_id }),
        }]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasm_continuity::{EffectStatus, Generation, ReplayPolicy, WorkloadId};

    fn ctx() -> RestoreContext {
        RestoreContext::new(WorkloadId::new(), Generation::new(2))
    }

    fn shared_store() -> Arc<InMemoryFileStore> {
        Arc::new(InMemoryFileStore::new())
    }

    #[test]
    fn freeze_resource_produces_revalidate_state_with_path_and_digest() {
        let store = shared_store();
        store.write("/etc/greeting", b"hello".to_vec());
        let profile = FileResourceProfile::new(store);

        let frozen = profile.freeze_resource("/etc/greeting").unwrap();
        assert_eq!(frozen.profile, PROFILE_NAME);
        assert_eq!(frozen.logical_id, "/etc/greeting");
        assert_eq!(frozen.disposition, Disposition::Revalidate);

        let payload: FileProfileState = serde_json::from_slice(&frozen.profile_state).unwrap();
        assert_eq!(payload.path, PathBuf::from("/etc/greeting"));
        let expected = blake3::hash(b"hello").to_hex().to_string();
        assert_eq!(payload.digest_hex, expected);
    }

    #[test]
    fn freeze_resource_missing_file_is_not_found() {
        let profile = FileResourceProfile::new(shared_store());
        let err = profile.freeze_resource("/nope").unwrap_err();
        assert!(matches!(err, ProfileError::NotFound(_)));
    }

    #[test]
    fn restore_resource_happy_path_matches_digest_on_destination() {
        let src_store = shared_store();
        src_store.write("/data.bin", vec![1, 2, 3, 4, 5]);
        let src = FileResourceProfile::new(src_store);
        let frozen = src.freeze_resource("/data.bin").unwrap();

        let dst_store = shared_store();
        dst_store.write("/data.bin", vec![1, 2, 3, 4, 5]);
        let dst = FileResourceProfile::new(dst_store);
        dst.restore_resource(&frozen, &ctx()).unwrap();
    }

    #[test]
    fn restore_resource_missing_file_on_destination_is_not_found() {
        let src_store = shared_store();
        src_store.write("/data.bin", vec![9, 9, 9]);
        let src = FileResourceProfile::new(src_store);
        let frozen = src.freeze_resource("/data.bin").unwrap();

        let dst = FileResourceProfile::default();
        let err = dst.restore_resource(&frozen, &ctx()).unwrap_err();
        assert!(matches!(err, ProfileError::NotFound(_)));
    }

    #[test]
    fn restore_resource_content_drift_is_incompatible() {
        let src_store = shared_store();
        src_store.write("/data.bin", b"original".to_vec());
        let src = FileResourceProfile::new(src_store);
        let frozen = src.freeze_resource("/data.bin").unwrap();

        let dst_store = shared_store();
        dst_store.write("/data.bin", b"tampered".to_vec());
        let dst = FileResourceProfile::new(dst_store);

        let err = dst.restore_resource(&frozen, &ctx()).unwrap_err();
        match err {
            ProfileError::Incompatible(reason) => {
                assert!(
                    reason.contains("content drift"),
                    "expected reason to mention 'content drift', got: {reason}"
                );
            }
            other => panic!("expected Incompatible, got {other:?}"),
        }
    }

    #[test]
    fn restore_resource_rejects_profile_mismatch() {
        let profile = FileResourceProfile::default();
        let bogus = ResourceState {
            profile: "not-file".into(),
            logical_id: "/x".into(),
            disposition: Disposition::Revalidate,
            profile_state: Vec::new(),
        };
        let err = profile.restore_resource(&bogus, &ctx()).unwrap_err();
        assert!(matches!(err, ProfileError::Incompatible(_)));
    }

    #[test]
    fn reconcile_effect_returns_ignored_for_own_profile() {
        let profile = FileResourceProfile::default();
        let effect = EffectState {
            operation_id: "op-1".into(),
            profile: PROFILE_NAME.into(),
            resource: "/x".into(),
            status: EffectStatus::Indeterminate,
            idempotency_key: None,
            replay_policy: ReplayPolicy::Never,
            payload: Vec::new(),
        };
        assert_eq!(
            profile.reconcile_effect(&effect).unwrap(),
            ReconciliationOutcome::Ignored
        );
    }

    #[test]
    fn reconcile_effect_rejects_profile_mismatch() {
        let profile = FileResourceProfile::default();
        let foreign = EffectState {
            operation_id: "op-1".into(),
            profile: "not-file".into(),
            resource: "/x".into(),
            status: EffectStatus::Indeterminate,
            idempotency_key: None,
            replay_policy: ReplayPolicy::Never,
            payload: Vec::new(),
        };
        let err = profile.reconcile_effect(&foreign).unwrap_err();
        assert!(matches!(err, ProfileError::Incompatible(_)));
    }

    #[test]
    fn capability_requirements_shape_matches_spec() {
        let profile = FileResourceProfile::default();
        let reqs = profile.capability_requirements("/etc/config");
        assert_eq!(reqs.len(), 1);
        let req = &reqs[0];
        assert_eq!(req.name, "file:/etc/config");
        assert_eq!(req.scope.as_deref(), Some("read"));
        assert_eq!(req.claims, serde_json::json!({ "path": "/etc/config" }));
    }

    #[test]
    fn profile_is_object_safe_and_dispatches_via_trait() {
        let profile: Box<dyn ResourceProfile + Send + Sync> =
            Box::new(FileResourceProfile::default());
        assert_eq!(profile.name(), PROFILE_NAME);
    }

    #[test]
    fn shared_store_arc_lets_workload_and_profile_see_the_same_bytes() {
        let store = shared_store();
        let profile = FileResourceProfile::new(Arc::clone(&store));
        store.write("/late.txt", b"written after profile ctor".to_vec());

        let frozen = profile.freeze_resource("/late.txt").unwrap();
        let payload: FileProfileState = serde_json::from_slice(&frozen.profile_state).unwrap();
        assert_eq!(
            payload.digest_hex,
            blake3::hash(b"written after profile ctor")
                .to_hex()
                .to_string()
        );

        store.remove(&PathBuf::from("/late.txt"));
        let err = profile.freeze_resource("/late.txt").unwrap_err();
        assert!(matches!(err, ProfileError::NotFound(_)));
    }
}
