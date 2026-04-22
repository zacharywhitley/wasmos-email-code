//! F1.2 — Writable filesystem overlay and persistence policy.
//!
//! A filesystem attachment with mode=rw needs a concrete mechanism
//! for guest writes. This module defines a layered overlay model:
//!
//!   base layer (readonly realized content)
//!     + delta layer (guest modifications)
//!     = effective filesystem state
//!
//! Doctrine:
//!   - The base layer is never mutated — it is the realization artifact
//!   - Guest writes accumulate in a delta layer
//!   - Persistence policy determines what happens to the delta on restore
//!   - The overlay is inspectable: you can always see base vs delta
//!   - Restore behavior is explicit and policy-driven, not accidental

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

// ----------------------------------------------------------------
// Persistence policy
// ----------------------------------------------------------------

/// What happens to guest writes across snapshot/restore.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PersistencePolicy {
    /// Delta is discarded on restore. Guest sees fresh base every time.
    /// Suitable for scratch/tmp/cache filesystems.
    Ephemeral,
    /// Delta is preserved and re-applied on restore.
    /// The delta is stored alongside the snapshot as a separate artifact.
    Persistent,
    /// Delta is captured inline in the snapshot.
    /// Restore produces byte-identical effective state.
    SnapshotCapture,
}

impl PersistencePolicy {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Ephemeral => "ephemeral",
            Self::Persistent => "persistent",
            Self::SnapshotCapture => "snapshot-capture",
        }
    }

    /// Whether the delta survives a restore cycle.
    pub fn preserves_delta(&self) -> bool {
        matches!(self, Self::Persistent | Self::SnapshotCapture)
    }
}

// ----------------------------------------------------------------
// Delta operations
// ----------------------------------------------------------------

/// A single modification in the delta layer.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case")]
pub enum DeltaOp {
    /// Write or overwrite a file.
    WriteFile {
        path: String,
        content: Vec<u8>,
    },
    /// Delete a file or directory.
    Delete {
        path: String,
    },
    /// Create a directory.
    Mkdir {
        path: String,
    },
}

impl DeltaOp {
    pub fn path(&self) -> &str {
        match self {
            Self::WriteFile { path, .. } => path,
            Self::Delete { path } => path,
            Self::Mkdir { path } => path,
        }
    }

    pub fn summary(&self) -> String {
        match self {
            Self::WriteFile { path, content } =>
                format!("write {} ({} bytes)", path, content.len()),
            Self::Delete { path } =>
                format!("delete {}", path),
            Self::Mkdir { path } =>
                format!("mkdir {}", path),
        }
    }
}

// ----------------------------------------------------------------
// Writable overlay
// ----------------------------------------------------------------

/// Layered filesystem overlay: readonly base + mutable delta.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct WritableOverlay {
    /// Filesystem attachment ID.
    pub manifest_id: String,
    /// Guest mount point.
    pub mount_point: String,
    /// Persistence policy for this overlay.
    pub policy: PersistencePolicy,
    /// Base layer: path → content (from realization).
    /// This is never mutated after initialization.
    #[serde(skip)]
    base: BTreeMap<String, Vec<u8>>,
    /// Delta layer: ordered list of modifications.
    /// Applied on top of base to produce effective state.
    delta_ops: Vec<DeltaOp>,
    /// Effective state cache: path → content (base + delta merged).
    /// Rebuilt on demand.
    #[serde(skip)]
    effective: BTreeMap<String, Vec<u8>>,
    /// Whether effective cache is current.
    #[serde(skip)]
    effective_dirty: bool,
    /// Content digest of the base layer.
    pub base_digest: String,
}

impl WritableOverlay {
    /// Create a new overlay from base content (injected files map).
    pub fn new(
        manifest_id: &str,
        mount_point: &str,
        policy: PersistencePolicy,
        base_files: BTreeMap<String, Vec<u8>>,
    ) -> Self {
        let base_digest = compute_digest(&base_files);
        let effective = base_files.clone();
        Self {
            manifest_id: manifest_id.into(),
            mount_point: mount_point.into(),
            policy,
            base: base_files,
            delta_ops: Vec::new(),
            effective,
            effective_dirty: false,
            base_digest,
        }
    }

    // -- Read operations --

    /// Read a file from the effective filesystem state.
    pub fn read_file(&mut self, path: &str) -> Option<&[u8]> {
        if self.effective_dirty {
            self.rebuild_effective();
        }
        self.effective.get(path).map(|v| v.as_slice())
    }

    /// Check if a path exists in the effective state.
    pub fn exists(&mut self, path: &str) -> bool {
        if self.effective_dirty {
            self.rebuild_effective();
        }
        self.effective.contains_key(path)
    }

    /// List all paths in the effective state.
    pub fn list_files(&mut self) -> Vec<String> {
        if self.effective_dirty {
            self.rebuild_effective();
        }
        self.effective.keys().cloned().collect()
    }

    /// List paths under a directory prefix.
    pub fn list_dir(&mut self, dir_prefix: &str) -> Vec<String> {
        if self.effective_dirty {
            self.rebuild_effective();
        }
        let prefix = if dir_prefix.ends_with('/') {
            dir_prefix.to_string()
        } else {
            format!("{}/", dir_prefix)
        };
        self.effective.keys()
            .filter(|k| k.starts_with(&prefix))
            .cloned()
            .collect()
    }

    // -- Write operations --

    /// Write or overwrite a file in the delta layer.
    pub fn write_file(&mut self, path: &str, content: Vec<u8>) {
        self.delta_ops.push(DeltaOp::WriteFile {
            path: path.into(),
            content,
        });
        self.effective_dirty = true;
    }

    /// Delete a file from the effective state.
    pub fn delete_file(&mut self, path: &str) {
        self.delta_ops.push(DeltaOp::Delete {
            path: path.into(),
        });
        self.effective_dirty = true;
    }

    /// Create a directory marker.
    pub fn mkdir(&mut self, path: &str) {
        self.delta_ops.push(DeltaOp::Mkdir {
            path: path.into(),
        });
        self.effective_dirty = true;
    }

    // -- Delta inspection --

    /// Number of delta operations.
    pub fn delta_count(&self) -> usize {
        self.delta_ops.len()
    }

    /// Whether there are any modifications.
    pub fn has_modifications(&self) -> bool {
        !self.delta_ops.is_empty()
    }

    /// Get all delta operations.
    pub fn delta_operations(&self) -> &[DeltaOp] {
        &self.delta_ops
    }

    // -- Materialization --

    /// Rebuild the effective state from base + delta.
    fn rebuild_effective(&mut self) {
        self.effective = self.base.clone();
        for op in &self.delta_ops {
            match op {
                DeltaOp::WriteFile { path, content } => {
                    self.effective.insert(path.clone(), content.clone());
                }
                DeltaOp::Delete { path } => {
                    self.effective.remove(path);
                }
                DeltaOp::Mkdir { path } => {
                    // Directory markers: empty entry
                    self.effective.entry(path.clone()).or_insert_with(Vec::new);
                }
            }
        }
        self.effective_dirty = false;
    }

    /// Materialize the delta to a directory on disk.
    pub fn materialize_delta(&self, target_dir: &Path) -> Result<DeltaMaterialization, String> {
        let _ = std::fs::create_dir_all(target_dir);
        let mut files_written = 0;
        let mut files_deleted = 0;
        let mut total_bytes = 0u64;

        for op in &self.delta_ops {
            match op {
                DeltaOp::WriteFile { path, content } => {
                    let full_path = target_dir.join(path.trim_start_matches('/'));
                    if let Some(parent) = full_path.parent() {
                        std::fs::create_dir_all(parent)
                            .map_err(|e| format!("mkdir: {}", e))?;
                    }
                    std::fs::write(&full_path, content)
                        .map_err(|e| format!("write {}: {}", path, e))?;
                    files_written += 1;
                    total_bytes += content.len() as u64;
                }
                DeltaOp::Delete { path } => {
                    let full_path = target_dir.join(path.trim_start_matches('/'));
                    let _ = std::fs::remove_file(&full_path);
                    let _ = std::fs::remove_dir(&full_path);
                    files_deleted += 1;
                }
                DeltaOp::Mkdir { path } => {
                    let full_path = target_dir.join(path.trim_start_matches('/'));
                    std::fs::create_dir_all(&full_path)
                        .map_err(|e| format!("mkdir {}: {}", path, e))?;
                }
            }
        }

        Ok(DeltaMaterialization {
            target_path: target_dir.to_string_lossy().into(),
            files_written,
            files_deleted,
            total_bytes,
            delta_digest: self.delta_digest(),
        })
    }

    /// Compute a digest of the delta operations.
    pub fn delta_digest(&self) -> String {
        let mut hasher = blake3::Hasher::new();
        for op in &self.delta_ops {
            match op {
                DeltaOp::WriteFile { path, content } => {
                    hasher.update(b"W");
                    hasher.update(path.as_bytes());
                    hasher.update(content);
                }
                DeltaOp::Delete { path } => {
                    hasher.update(b"D");
                    hasher.update(path.as_bytes());
                }
                DeltaOp::Mkdir { path } => {
                    hasher.update(b"M");
                    hasher.update(path.as_bytes());
                }
            }
        }
        hasher.finalize().to_hex().to_string()
    }

    /// Digest of the effective (merged) state.
    pub fn effective_digest(&mut self) -> String {
        if self.effective_dirty {
            self.rebuild_effective();
        }
        compute_digest(&self.effective)
    }

    // -- Restore --

    /// Restore this overlay according to its persistence policy.
    ///
    /// Returns the delta operations to re-apply (may be empty).
    pub fn restore(&self) -> RestoredOverlay {
        match self.policy {
            PersistencePolicy::Ephemeral => {
                // Discard delta — fresh base
                RestoredOverlay {
                    policy: self.policy,
                    delta_preserved: false,
                    delta_ops: Vec::new(),
                    reason: "ephemeral: delta discarded".into(),
                }
            }
            PersistencePolicy::Persistent => {
                // Re-apply delta
                RestoredOverlay {
                    policy: self.policy,
                    delta_preserved: true,
                    delta_ops: self.delta_ops.clone(),
                    reason: format!(
                        "persistent: {} delta ops preserved",
                        self.delta_ops.len(),
                    ),
                }
            }
            PersistencePolicy::SnapshotCapture => {
                // Delta is inline in snapshot — same as persistent
                // but the mechanism is different (stored with snapshot)
                RestoredOverlay {
                    policy: self.policy,
                    delta_preserved: true,
                    delta_ops: self.delta_ops.clone(),
                    reason: format!(
                        "snapshot-capture: {} delta ops inline",
                        self.delta_ops.len(),
                    ),
                }
            }
        }
    }

    /// Apply a restored delta to reconstruct state.
    pub fn apply_restored_delta(&mut self, restored: &RestoredOverlay) {
        if restored.delta_preserved {
            self.delta_ops = restored.delta_ops.clone();
            self.effective_dirty = true;
        }
    }

    // -- Explain --

    pub fn explain(&self) -> String {
        let mut lines = Vec::new();
        lines.push(format!(
            "overlay: {} at {} (policy={})",
            self.manifest_id, self.mount_point, self.policy.name(),
        ));
        lines.push(format!(
            "  base: {} files, digest={}",
            self.base.len(),
            &self.base_digest[..16.min(self.base_digest.len())],
        ));
        lines.push(format!(
            "  delta: {} ops, modified={}",
            self.delta_ops.len(), self.has_modifications(),
        ));
        if !self.delta_ops.is_empty() {
            for (i, op) in self.delta_ops.iter().enumerate().take(10) {
                lines.push(format!("    #{}: {}", i, op.summary()));
            }
            if self.delta_ops.len() > 10 {
                lines.push(format!("    ... and {} more", self.delta_ops.len() - 10));
            }
        }
        lines.join("\n")
    }
}

// ----------------------------------------------------------------
// Restore result
// ----------------------------------------------------------------

/// The result of a restore decision for an overlay.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RestoredOverlay {
    pub policy: PersistencePolicy,
    pub delta_preserved: bool,
    pub delta_ops: Vec<DeltaOp>,
    pub reason: String,
}

// ----------------------------------------------------------------
// Delta materialization result
// ----------------------------------------------------------------

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DeltaMaterialization {
    pub target_path: String,
    pub files_written: usize,
    pub files_deleted: usize,
    pub total_bytes: u64,
    pub delta_digest: String,
}

impl DeltaMaterialization {
    pub fn explain(&self) -> String {
        format!(
            "delta: {} written, {} deleted, {} bytes (digest={})",
            self.files_written, self.files_deleted,
            self.total_bytes,
            &self.delta_digest[..16.min(self.delta_digest.len())],
        )
    }
}

// ----------------------------------------------------------------
// Helpers
// ----------------------------------------------------------------

fn compute_digest(files: &BTreeMap<String, Vec<u8>>) -> String {
    let mut hasher = blake3::Hasher::new();
    for (path, content) in files {
        hasher.update(path.as_bytes());
        hasher.update(content);
    }
    hasher.finalize().to_hex().to_string()
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_base() -> BTreeMap<String, Vec<u8>> {
        let mut base = BTreeMap::new();
        base.insert("/mnt/data/config.json".into(), br#"{"key":"value"}"#.to_vec());
        base.insert("/mnt/data/readme.txt".into(), b"hello world".to_vec());
        base.insert("/mnt/data/version".into(), b"1.0.0".to_vec());
        base
    }

    fn test_overlay(policy: PersistencePolicy) -> WritableOverlay {
        WritableOverlay::new("fs-test", "/mnt/data", policy, sample_base())
    }

    // -- Read from base --

    #[test]
    fn read_base_file() {
        let mut ov = test_overlay(PersistencePolicy::Ephemeral);
        let content = ov.read_file("/mnt/data/config.json").unwrap();
        assert_eq!(content, br#"{"key":"value"}"#);
    }

    #[test]
    fn read_nonexistent_returns_none() {
        let mut ov = test_overlay(PersistencePolicy::Ephemeral);
        assert!(ov.read_file("/mnt/data/missing").is_none());
    }

    #[test]
    fn list_files_shows_base() {
        let mut ov = test_overlay(PersistencePolicy::Ephemeral);
        let files = ov.list_files();
        assert_eq!(files.len(), 3);
        assert!(files.contains(&"/mnt/data/config.json".to_string()));
    }

    #[test]
    fn list_dir_filters_by_prefix() {
        let mut base = sample_base();
        base.insert("/mnt/other/file.txt".into(), b"other".to_vec());
        let mut ov = WritableOverlay::new("fs-test", "/mnt/data", PersistencePolicy::Ephemeral, base);
        let data_files = ov.list_dir("/mnt/data");
        assert_eq!(data_files.len(), 3);
    }

    // -- Write operations --

    #[test]
    fn write_new_file() {
        let mut ov = test_overlay(PersistencePolicy::Ephemeral);
        ov.write_file("/mnt/data/new.txt", b"new content".to_vec());

        assert!(ov.exists("/mnt/data/new.txt"));
        let content = ov.read_file("/mnt/data/new.txt").unwrap();
        assert_eq!(content, b"new content");
        assert_eq!(ov.delta_count(), 1);
    }

    #[test]
    fn overwrite_existing_file() {
        let mut ov = test_overlay(PersistencePolicy::Ephemeral);
        ov.write_file("/mnt/data/version", b"2.0.0".to_vec());

        let content = ov.read_file("/mnt/data/version").unwrap();
        assert_eq!(content, b"2.0.0");
    }

    #[test]
    fn delete_file() {
        let mut ov = test_overlay(PersistencePolicy::Ephemeral);
        assert!(ov.exists("/mnt/data/readme.txt"));

        ov.delete_file("/mnt/data/readme.txt");
        assert!(!ov.exists("/mnt/data/readme.txt"));
        assert_eq!(ov.list_files().len(), 2);
    }

    #[test]
    fn mkdir_creates_entry() {
        let mut ov = test_overlay(PersistencePolicy::Ephemeral);
        ov.mkdir("/mnt/data/subdir");
        assert!(ov.exists("/mnt/data/subdir"));
    }

    #[test]
    fn multiple_operations_compose() {
        let mut ov = test_overlay(PersistencePolicy::Ephemeral);
        ov.write_file("/mnt/data/a.txt", b"aaa".to_vec());
        ov.write_file("/mnt/data/b.txt", b"bbb".to_vec());
        ov.delete_file("/mnt/data/version");
        ov.write_file("/mnt/data/config.json", b"{}".to_vec());

        assert_eq!(ov.delta_count(), 4);
        assert_eq!(ov.list_files().len(), 4); // 3 base - 1 delete + 2 new
        assert_eq!(ov.read_file("/mnt/data/config.json").unwrap(), b"{}");
        assert!(!ov.exists("/mnt/data/version"));
    }

    // -- Base immutability --

    #[test]
    fn base_not_mutated_by_writes() {
        let mut ov = test_overlay(PersistencePolicy::Ephemeral);
        let digest_before = ov.base_digest.clone();

        ov.write_file("/mnt/data/new.txt", b"data".to_vec());
        ov.delete_file("/mnt/data/version");

        // Base digest unchanged
        assert_eq!(ov.base_digest, digest_before);
        // Base files still intact
        assert_eq!(ov.base.len(), 3);
        assert!(ov.base.contains_key("/mnt/data/version"));
    }

    // -- Delta digest --

    #[test]
    fn delta_digest_changes_with_operations() {
        let mut ov = test_overlay(PersistencePolicy::Ephemeral);
        let d0 = ov.delta_digest();

        ov.write_file("/mnt/data/x", b"y".to_vec());
        let d1 = ov.delta_digest();
        assert_ne!(d0, d1);

        ov.delete_file("/mnt/data/readme.txt");
        let d2 = ov.delta_digest();
        assert_ne!(d1, d2);
    }

    #[test]
    fn effective_digest_reflects_merged_state() {
        let mut ov = test_overlay(PersistencePolicy::Ephemeral);
        let base_eff = ov.effective_digest();

        ov.write_file("/mnt/data/extra", b"extra".to_vec());
        let modified_eff = ov.effective_digest();
        assert_ne!(base_eff, modified_eff);
    }

    // -- Persistence policy: Ephemeral --

    #[test]
    fn ephemeral_discards_delta_on_restore() {
        let mut ov = test_overlay(PersistencePolicy::Ephemeral);
        ov.write_file("/mnt/data/temp.txt", b"temporary".to_vec());
        ov.delete_file("/mnt/data/version");

        let restored = ov.restore();
        assert!(!restored.delta_preserved);
        assert!(restored.delta_ops.is_empty());
        assert!(restored.reason.contains("discarded"));

        // Apply restored state — should get back to base
        let mut fresh = test_overlay(PersistencePolicy::Ephemeral);
        fresh.apply_restored_delta(&restored);
        assert!(!fresh.has_modifications());
        assert!(fresh.exists("/mnt/data/version")); // restored from base
        assert!(!fresh.exists("/mnt/data/temp.txt")); // delta discarded
    }

    // -- Persistence policy: Persistent --

    #[test]
    fn persistent_preserves_delta_on_restore() {
        let mut ov = test_overlay(PersistencePolicy::Persistent);
        ov.write_file("/mnt/data/persistent.txt", b"keep me".to_vec());
        ov.delete_file("/mnt/data/readme.txt");

        let restored = ov.restore();
        assert!(restored.delta_preserved);
        assert_eq!(restored.delta_ops.len(), 2);
        assert!(restored.reason.contains("preserved"));

        // Apply to a fresh overlay with same base
        let mut fresh = test_overlay(PersistencePolicy::Persistent);
        fresh.apply_restored_delta(&restored);
        assert!(fresh.exists("/mnt/data/persistent.txt"));
        assert!(!fresh.exists("/mnt/data/readme.txt"));
        assert_eq!(
            fresh.read_file("/mnt/data/persistent.txt").unwrap(),
            b"keep me",
        );
    }

    // -- Persistence policy: SnapshotCapture --

    #[test]
    fn snapshot_capture_preserves_delta() {
        let mut ov = test_overlay(PersistencePolicy::SnapshotCapture);
        ov.write_file("/mnt/data/captured.txt", b"snapshot data".to_vec());

        let restored = ov.restore();
        assert!(restored.delta_preserved);
        assert!(restored.reason.contains("inline"));

        let mut fresh = test_overlay(PersistencePolicy::SnapshotCapture);
        fresh.apply_restored_delta(&restored);
        assert_eq!(
            fresh.read_file("/mnt/data/captured.txt").unwrap(),
            b"snapshot data",
        );
    }

    // -- Delta materialization --

    #[test]
    fn materialize_delta_to_disk() {
        let mut ov = test_overlay(PersistencePolicy::Persistent);
        ov.write_file("/mnt/data/out.txt", b"output data".to_vec());
        ov.mkdir("/mnt/data/subdir");

        let target = std::env::temp_dir().join("v86-fs-delta-test");
        let _ = std::fs::remove_dir_all(&target);

        let mat = ov.materialize_delta(&target).unwrap();
        assert_eq!(mat.files_written, 1);
        assert!(mat.total_bytes > 0);
        assert!(!mat.delta_digest.is_empty());

        // Verify file on disk
        let written = target.join("mnt/data/out.txt");
        assert!(written.is_file());
        assert_eq!(std::fs::read(&written).unwrap(), b"output data");

        let _ = std::fs::remove_dir_all(&target);
    }

    // -- Restore round-trip --

    #[test]
    fn persistent_restore_round_trip_produces_same_effective() {
        let mut ov = test_overlay(PersistencePolicy::Persistent);
        ov.write_file("/mnt/data/added.txt", b"added".to_vec());
        ov.write_file("/mnt/data/version", b"2.0.0".to_vec());
        ov.delete_file("/mnt/data/readme.txt");

        let effective_before = ov.effective_digest();
        let restored = ov.restore();

        let mut fresh = test_overlay(PersistencePolicy::Persistent);
        fresh.apply_restored_delta(&restored);
        let effective_after = fresh.effective_digest();

        assert_eq!(effective_before, effective_after);
    }

    #[test]
    fn ephemeral_restore_returns_to_base() {
        let mut ov = test_overlay(PersistencePolicy::Ephemeral);
        let base_digest = ov.effective_digest();

        ov.write_file("/mnt/data/temp", b"x".to_vec());
        let modified_digest = ov.effective_digest();
        assert_ne!(base_digest, modified_digest);

        // Restore
        let restored = ov.restore();
        let mut fresh = test_overlay(PersistencePolicy::Ephemeral);
        fresh.apply_restored_delta(&restored);
        let restored_digest = fresh.effective_digest();

        assert_eq!(base_digest, restored_digest);
    }

    // -- Explain --

    #[test]
    fn explain_shows_overlay_state() {
        let mut ov = test_overlay(PersistencePolicy::Persistent);
        ov.write_file("/mnt/data/x", b"y".to_vec());

        let explain = ov.explain();
        assert!(explain.contains("fs-test"));
        assert!(explain.contains("/mnt/data"));
        assert!(explain.contains("persistent"));
        assert!(explain.contains("3 files"));
        assert!(explain.contains("1 ops"));
        assert!(explain.contains("write /mnt/data/x"));
    }

    #[test]
    fn explain_no_modifications() {
        let ov = test_overlay(PersistencePolicy::Ephemeral);
        let explain = ov.explain();
        assert!(explain.contains("0 ops"));
        assert!(explain.contains("modified=false"));
    }
}
