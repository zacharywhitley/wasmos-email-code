//! F1.4 — Host-directory write-through and synchronization policy.
//!
//! F1.3 proved that guest writes exist in the overlay. This module
//! defines how those writes relate back to a host-directory backing:
//!
//!   overlay delta → sync policy → host directory mutation
//!
//! Doctrine:
//!   - Host backing is never mutated without an explicit sync step
//!   - The sync policy is declared, not implicit
//!   - Conflicts (host changed since realization) are detected, not
//!     silently overwritten
//!   - Every sync is auditable: what changed, what was skipped, why
//!   - "Never sync" is a valid and useful policy (overlay-only mode)

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use crate::fs_overlay::{WritableOverlay, DeltaOp};

// ----------------------------------------------------------------
// Sync policy
// ----------------------------------------------------------------

/// How overlay mutations relate to the host backing directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SyncPolicy {
    /// Overlay mutations never propagate to host.
    /// The host directory is treated as immutable source.
    /// Useful for read-only base with ephemeral scratch layer.
    Never,
    /// Mutations propagate only when explicitly triggered.
    /// The operator or lifecycle event calls sync_to_host().
    ExplicitSync,
    /// Each overlay mutation is immediately applied to host.
    /// Most dangerous; conflicts are resolved by last-writer-wins.
    /// Not recommended for shared directories.
    WriteThrough,
}

impl SyncPolicy {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Never => "never",
            Self::ExplicitSync => "explicit-sync",
            Self::WriteThrough => "write-through",
        }
    }

    /// Whether this policy ever mutates the host backing.
    pub fn mutates_host(&self) -> bool {
        !matches!(self, Self::Never)
    }
}

// ----------------------------------------------------------------
// Sync direction
// ----------------------------------------------------------------

/// Direction of synchronization.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SyncDirection {
    /// Push overlay delta to host directory.
    GuestToHost,
    /// Pull host directory changes into overlay base.
    HostToGuest,
}

// ----------------------------------------------------------------
// Conflict resolution
// ----------------------------------------------------------------

/// How to handle conflicts when host file changed since realization.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ConflictStrategy {
    /// Skip conflicting files — do not overwrite host changes.
    Skip,
    /// Overwrite host — guest delta wins.
    GuestWins,
    /// Abort the entire sync on any conflict.
    Abort,
}

impl ConflictStrategy {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Skip => "skip",
            Self::GuestWins => "guest-wins",
            Self::Abort => "abort",
        }
    }
}

// ----------------------------------------------------------------
// Sync manifest
// ----------------------------------------------------------------

/// Configuration for a sync operation.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SyncConfig {
    /// Sync policy.
    pub policy: SyncPolicy,
    /// Conflict resolution strategy.
    pub conflict_strategy: ConflictStrategy,
    /// Host directory path (the backing source).
    pub host_dir: String,
    /// Guest mount point (for path translation).
    pub mount_point: String,
}

impl SyncConfig {
    pub fn new(host_dir: &str, mount_point: &str, policy: SyncPolicy) -> Self {
        Self {
            policy,
            conflict_strategy: ConflictStrategy::Skip,
            host_dir: host_dir.into(),
            mount_point: mount_point.into(),
        }
    }

    pub fn with_conflict_strategy(mut self, strategy: ConflictStrategy) -> Self {
        self.conflict_strategy = strategy;
        self
    }

    /// Translate a guest path to a host path.
    fn guest_to_host_path(&self, guest_path: &str) -> Option<PathBuf> {
        let prefix = if self.mount_point.ends_with('/') {
            self.mount_point.clone()
        } else {
            format!("{}/", self.mount_point)
        };
        if guest_path.starts_with(&prefix) {
            let relative = &guest_path[prefix.len()..];
            Some(Path::new(&self.host_dir).join(relative))
        } else {
            None
        }
    }
}

// ----------------------------------------------------------------
// Conflict detection
// ----------------------------------------------------------------

/// A detected conflict between overlay delta and host state.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SyncConflict {
    /// Guest path of the conflicting file.
    pub guest_path: String,
    /// Host path.
    pub host_path: String,
    /// What changed on the host.
    pub host_change: String,
    /// What the overlay wants to do.
    pub overlay_op: String,
    /// How it was resolved.
    pub resolution: String,
}

/// Check if a host file has changed since it was captured in the base.
fn detect_conflict(
    host_path: &Path,
    base_content: Option<&[u8]>,
) -> Option<String> {
    match (host_path.exists(), base_content) {
        (true, Some(base)) => {
            // Host file exists and we have a base copy — compare
            if let Ok(current) = std::fs::read(host_path) {
                if current != base {
                    Some("host file modified since realization".into())
                } else {
                    None // No conflict
                }
            } else {
                Some("host file unreadable".into())
            }
        }
        (false, Some(_)) => {
            // Host file was deleted but base had it
            Some("host file deleted since realization".into())
        }
        (true, None) => {
            // Host file exists but wasn't in base — new file on host
            None // Not a conflict for overlay writes
        }
        (false, None) => {
            None // Neither existed
        }
    }
}

// ----------------------------------------------------------------
// Sync execution
// ----------------------------------------------------------------

/// Result of a sync operation.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SyncResult {
    /// Whether the sync completed successfully.
    pub success: bool,
    /// Number of files written to host.
    pub files_written: usize,
    /// Number of files deleted from host.
    pub files_deleted: usize,
    /// Number of directories created on host.
    pub dirs_created: usize,
    /// Files skipped due to conflicts.
    pub files_skipped: usize,
    /// Detected conflicts.
    pub conflicts: Vec<SyncConflict>,
    /// Total bytes written.
    pub bytes_written: u64,
    /// Error if sync failed.
    pub error: Option<String>,
    /// Host directory digest before sync.
    pub pre_sync_digest: String,
    /// Host directory digest after sync.
    pub post_sync_digest: String,
}

impl SyncResult {
    pub fn explain(&self) -> String {
        let mut lines = Vec::new();
        let status = if self.success { "ok" } else { "failed" };
        lines.push(format!(
            "sync: {} (written={}, deleted={}, dirs={}, skipped={}, bytes={})",
            status, self.files_written, self.files_deleted,
            self.dirs_created, self.files_skipped, self.bytes_written,
        ));
        if !self.conflicts.is_empty() {
            lines.push(format!("  conflicts: {}", self.conflicts.len()));
            for c in &self.conflicts {
                lines.push(format!(
                    "    {} — {} ({})",
                    c.guest_path, c.host_change, c.resolution,
                ));
            }
        }
        lines.push(format!(
            "  digest: {} → {}",
            &self.pre_sync_digest[..16.min(self.pre_sync_digest.len())],
            &self.post_sync_digest[..16.min(self.post_sync_digest.len())],
        ));
        if let Some(ref e) = self.error {
            lines.push(format!("  error: {}", e));
        }
        lines.join("\n")
    }
}

/// Sync overlay delta to host directory.
///
/// This is the explicit sync step. It translates each delta operation
/// into a host filesystem mutation, with conflict detection.
pub fn sync_to_host(
    overlay: &WritableOverlay,
    config: &SyncConfig,
    base_snapshot: &BTreeMap<String, Vec<u8>>,
) -> SyncResult {
    // Policy check
    if config.policy == SyncPolicy::Never {
        return SyncResult {
            success: false,
            files_written: 0,
            files_deleted: 0,
            dirs_created: 0,
            files_skipped: 0,
            conflicts: Vec::new(),
            bytes_written: 0,
            error: Some("sync policy is 'never' — host mutation blocked".into()),
            pre_sync_digest: String::new(),
            post_sync_digest: String::new(),
        };
    }

    let host_dir = Path::new(&config.host_dir);
    if !host_dir.is_dir() {
        return SyncResult {
            success: false,
            files_written: 0,
            files_deleted: 0,
            dirs_created: 0,
            files_skipped: 0,
            conflicts: Vec::new(),
            bytes_written: 0,
            error: Some(format!("host directory not found: {}", config.host_dir)),
            pre_sync_digest: String::new(),
            post_sync_digest: String::new(),
        };
    }

    let pre_digest = dir_digest(host_dir);
    let mut files_written = 0;
    let mut files_deleted = 0;
    let mut dirs_created = 0;
    let mut files_skipped = 0;
    let mut bytes_written = 0u64;
    let mut conflicts = Vec::new();

    for op in overlay.delta_operations() {
        let guest_path = op.path();
        let host_path = match config.guest_to_host_path(guest_path) {
            Some(p) => p,
            None => continue, // Path not under mount point
        };

        match op {
            DeltaOp::WriteFile { path, content } => {
                let base_content = base_snapshot.get(path).map(|v| v.as_slice());
                if let Some(change) = detect_conflict(&host_path, base_content) {
                    let conflict = SyncConflict {
                        guest_path: path.clone(),
                        host_path: host_path.to_string_lossy().into(),
                        host_change: change,
                        overlay_op: format!("write {} bytes", content.len()),
                        resolution: String::new(),
                    };

                    match config.conflict_strategy {
                        ConflictStrategy::Skip => {
                            let mut c = conflict;
                            c.resolution = "skipped".into();
                            conflicts.push(c);
                            files_skipped += 1;
                            continue;
                        }
                        ConflictStrategy::Abort => {
                            let mut c = conflict;
                            c.resolution = "abort".into();
                            conflicts.push(c);
                            return SyncResult {
                                success: false,
                                files_written,
                                files_deleted,
                                dirs_created,
                                files_skipped,
                                conflicts,
                                bytes_written,
                                error: Some("sync aborted due to conflict".into()),
                                pre_sync_digest: pre_digest,
                                post_sync_digest: dir_digest(host_dir),
                            };
                        }
                        ConflictStrategy::GuestWins => {
                            let mut c = conflict;
                            c.resolution = "guest-wins: overwritten".into();
                            conflicts.push(c);
                            // Fall through to write
                        }
                    }
                }

                if let Some(parent) = host_path.parent() {
                    if !parent.exists() {
                        if let Err(e) = std::fs::create_dir_all(parent) {
                            return SyncResult {
                                success: false,
                                files_written, files_deleted, dirs_created,
                                files_skipped, conflicts, bytes_written,
                                error: Some(format!("mkdir: {}", e)),
                                pre_sync_digest: pre_digest,
                                post_sync_digest: dir_digest(host_dir),
                            };
                        }
                        dirs_created += 1;
                    }
                }

                if let Err(e) = std::fs::write(&host_path, content) {
                    return SyncResult {
                        success: false,
                        files_written, files_deleted, dirs_created,
                        files_skipped, conflicts, bytes_written,
                        error: Some(format!("write {}: {}", guest_path, e)),
                        pre_sync_digest: pre_digest,
                        post_sync_digest: dir_digest(host_dir),
                    };
                }
                bytes_written += content.len() as u64;
                files_written += 1;
            }

            DeltaOp::Delete { path } => {
                if host_path.is_file() {
                    let _ = std::fs::remove_file(&host_path);
                    files_deleted += 1;
                } else if host_path.is_dir() {
                    let _ = std::fs::remove_dir_all(&host_path);
                    files_deleted += 1;
                }
                let _ = path; // suppress unused
            }

            DeltaOp::Mkdir { .. } => {
                if !host_path.exists() {
                    if let Err(e) = std::fs::create_dir_all(&host_path) {
                        return SyncResult {
                            success: false,
                            files_written, files_deleted, dirs_created,
                            files_skipped, conflicts, bytes_written,
                            error: Some(format!("mkdir: {}", e)),
                            pre_sync_digest: pre_digest,
                            post_sync_digest: dir_digest(host_dir),
                        };
                    }
                    dirs_created += 1;
                }
            }
        }
    }

    SyncResult {
        success: true,
        files_written,
        files_deleted,
        dirs_created,
        files_skipped,
        conflicts,
        bytes_written,
        error: None,
        pre_sync_digest: pre_digest,
        post_sync_digest: dir_digest(host_dir),
    }
}

/// Compute a digest of a directory's immediate contents.
fn dir_digest(dir: &Path) -> String {
    let mut hasher = blake3::Hasher::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        let mut paths: Vec<PathBuf> = entries
            .filter_map(|e| e.ok().map(|e| e.path()))
            .collect();
        paths.sort();
        for path in paths {
            hasher.update(path.file_name().unwrap_or_default().as_encoded_bytes());
            if path.is_file() {
                if let Ok(data) = std::fs::read(&path) {
                    hasher.update(&data);
                }
            }
        }
    }
    hasher.finalize().to_hex().to_string()
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs_overlay::PersistencePolicy;

    fn test_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("v86-fs-sync-{}", name));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn setup_host_dir(name: &str) -> (PathBuf, BTreeMap<String, Vec<u8>>) {
        let dir = test_dir(name);
        std::fs::write(dir.join("existing.txt"), b"original content").unwrap();
        std::fs::write(dir.join("data.csv"), b"id,name\n1,alice\n").unwrap();

        let mut base = BTreeMap::new();
        base.insert("/mnt/host/existing.txt".into(), b"original content".to_vec());
        base.insert("/mnt/host/data.csv".into(), b"id,name\n1,alice\n".to_vec());

        (dir, base)
    }

    fn make_overlay(base: BTreeMap<String, Vec<u8>>) -> WritableOverlay {
        WritableOverlay::new("fs-test", "/mnt/host", PersistencePolicy::Persistent, base)
    }

    fn sync_config(host_dir: &Path) -> SyncConfig {
        SyncConfig::new(
            &host_dir.to_string_lossy(),
            "/mnt/host",
            SyncPolicy::ExplicitSync,
        )
    }

    // -- Policy gating --

    #[test]
    fn never_policy_blocks_sync() {
        let (host_dir, base) = setup_host_dir("never");
        let mut overlay = make_overlay(base.clone());
        overlay.write_file("/mnt/host/new.txt", b"data".to_vec());

        let config = SyncConfig::new(&host_dir.to_string_lossy(), "/mnt/host", SyncPolicy::Never);
        let result = sync_to_host(&overlay, &config, &base);
        assert!(!result.success);
        assert!(result.error.as_deref().unwrap().contains("never"));

        // Host should be untouched
        assert!(!host_dir.join("new.txt").exists());

        let _ = std::fs::remove_dir_all(&host_dir);
    }

    // -- Basic sync operations --

    #[test]
    fn sync_new_file_to_host() {
        let (host_dir, base) = setup_host_dir("new-file");
        let mut overlay = make_overlay(base.clone());
        overlay.write_file("/mnt/host/new.txt", b"new content".to_vec());

        let config = sync_config(&host_dir);
        let result = sync_to_host(&overlay, &config, &base);
        assert!(result.success);
        assert_eq!(result.files_written, 1);
        assert_eq!(result.bytes_written, 11);

        let written = std::fs::read(host_dir.join("new.txt")).unwrap();
        assert_eq!(written, b"new content");

        let _ = std::fs::remove_dir_all(&host_dir);
    }

    #[test]
    fn sync_overwrite_unchanged_file() {
        let (host_dir, base) = setup_host_dir("overwrite");
        let mut overlay = make_overlay(base.clone());
        overlay.write_file("/mnt/host/existing.txt", b"updated content".to_vec());

        let config = sync_config(&host_dir);
        let result = sync_to_host(&overlay, &config, &base);
        assert!(result.success);
        assert_eq!(result.files_written, 1);
        assert!(result.conflicts.is_empty());

        let content = std::fs::read(host_dir.join("existing.txt")).unwrap();
        assert_eq!(content, b"updated content");

        let _ = std::fs::remove_dir_all(&host_dir);
    }

    #[test]
    fn sync_delete_from_host() {
        let (host_dir, base) = setup_host_dir("delete");
        assert!(host_dir.join("data.csv").exists());

        let mut overlay = make_overlay(base.clone());
        overlay.delete_file("/mnt/host/data.csv");

        let config = sync_config(&host_dir);
        let result = sync_to_host(&overlay, &config, &base);
        assert!(result.success);
        assert_eq!(result.files_deleted, 1);
        assert!(!host_dir.join("data.csv").exists());

        let _ = std::fs::remove_dir_all(&host_dir);
    }

    #[test]
    fn sync_creates_subdirectory() {
        let (host_dir, base) = setup_host_dir("subdir");
        let mut overlay = make_overlay(base.clone());
        overlay.write_file("/mnt/host/sub/deep/file.txt", b"deep".to_vec());

        let config = sync_config(&host_dir);
        let result = sync_to_host(&overlay, &config, &base);
        assert!(result.success);
        assert!(result.dirs_created >= 1);
        assert!(host_dir.join("sub/deep/file.txt").is_file());

        let _ = std::fs::remove_dir_all(&host_dir);
    }

    // -- Conflict detection --

    #[test]
    fn conflict_detected_when_host_changed() {
        let (host_dir, base) = setup_host_dir("conflict");

        // Modify host file after base was captured
        std::fs::write(host_dir.join("existing.txt"), b"host modified this").unwrap();

        let mut overlay = make_overlay(base.clone());
        overlay.write_file("/mnt/host/existing.txt", b"guest wants this".to_vec());

        let config = sync_config(&host_dir);
        let result = sync_to_host(&overlay, &config, &base);
        assert!(result.success); // Skip doesn't fail
        assert_eq!(result.files_skipped, 1);
        assert_eq!(result.conflicts.len(), 1);
        assert!(result.conflicts[0].host_change.contains("modified"));
        assert_eq!(result.conflicts[0].resolution, "skipped");

        // Host file should still have the host's version
        let content = std::fs::read(host_dir.join("existing.txt")).unwrap();
        assert_eq!(content, b"host modified this");

        let _ = std::fs::remove_dir_all(&host_dir);
    }

    #[test]
    fn conflict_guest_wins_overwrites() {
        let (host_dir, base) = setup_host_dir("guest-wins");
        std::fs::write(host_dir.join("existing.txt"), b"host version").unwrap();

        let mut overlay = make_overlay(base.clone());
        overlay.write_file("/mnt/host/existing.txt", b"guest version".to_vec());

        let config = sync_config(&host_dir)
            .with_conflict_strategy(ConflictStrategy::GuestWins);
        let result = sync_to_host(&overlay, &config, &base);
        assert!(result.success);
        assert_eq!(result.files_written, 1);
        assert_eq!(result.conflicts.len(), 1);
        assert!(result.conflicts[0].resolution.contains("guest-wins"));

        let content = std::fs::read(host_dir.join("existing.txt")).unwrap();
        assert_eq!(content, b"guest version");

        let _ = std::fs::remove_dir_all(&host_dir);
    }

    #[test]
    fn conflict_abort_stops_sync() {
        let (host_dir, base) = setup_host_dir("abort");
        std::fs::write(host_dir.join("existing.txt"), b"host changed").unwrap();

        let mut overlay = make_overlay(base.clone());
        overlay.write_file("/mnt/host/existing.txt", b"guest change".to_vec());
        overlay.write_file("/mnt/host/second.txt", b"should not appear".to_vec());

        let config = sync_config(&host_dir)
            .with_conflict_strategy(ConflictStrategy::Abort);
        let result = sync_to_host(&overlay, &config, &base);
        assert!(!result.success);
        assert!(result.error.as_deref().unwrap().contains("aborted"));
        assert!(!host_dir.join("second.txt").exists());

        let _ = std::fs::remove_dir_all(&host_dir);
    }

    // -- Digest tracking --

    #[test]
    fn sync_changes_post_digest() {
        let (host_dir, base) = setup_host_dir("digest");
        let mut overlay = make_overlay(base.clone());
        overlay.write_file("/mnt/host/new.txt", b"data".to_vec());

        let config = sync_config(&host_dir);
        let result = sync_to_host(&overlay, &config, &base);
        assert!(result.success);
        assert_ne!(result.pre_sync_digest, result.post_sync_digest);

        let _ = std::fs::remove_dir_all(&host_dir);
    }

    // -- Explain output --

    #[test]
    fn explain_shows_sync_details() {
        let (host_dir, base) = setup_host_dir("explain");
        std::fs::write(host_dir.join("existing.txt"), b"host changed").unwrap();

        let mut overlay = make_overlay(base.clone());
        overlay.write_file("/mnt/host/existing.txt", b"guest".to_vec());
        overlay.write_file("/mnt/host/new.txt", b"new".to_vec());

        let config = sync_config(&host_dir);
        let result = sync_to_host(&overlay, &config, &base);

        let explain = result.explain();
        assert!(explain.contains("sync: ok"));
        assert!(explain.contains("written="));
        assert!(explain.contains("skipped="));
        assert!(explain.contains("digest:"));
        if !result.conflicts.is_empty() {
            assert!(explain.contains("conflicts:"));
        }

        let _ = std::fs::remove_dir_all(&host_dir);
    }

    // -- Missing host directory --

    #[test]
    fn sync_to_missing_host_dir_fails() {
        let base = BTreeMap::new();
        let mut overlay = make_overlay(base.clone());
        overlay.write_file("/mnt/host/file.txt", b"data".to_vec());

        let config = SyncConfig::new("/nonexistent/dir", "/mnt/host", SyncPolicy::ExplicitSync);
        let result = sync_to_host(&overlay, &config, &base);
        assert!(!result.success);
        assert!(result.error.as_deref().unwrap().contains("not found"));
    }

    // -- No delta to sync --

    #[test]
    fn sync_empty_delta_succeeds() {
        let (host_dir, base) = setup_host_dir("empty-delta");
        let overlay = make_overlay(base.clone());

        let config = sync_config(&host_dir);
        let result = sync_to_host(&overlay, &config, &base);
        assert!(result.success);
        assert_eq!(result.files_written, 0);
        assert_eq!(result.files_deleted, 0);

        let _ = std::fs::remove_dir_all(&host_dir);
    }

    // -- Sync policy names --

    #[test]
    fn sync_policy_properties() {
        assert!(!SyncPolicy::Never.mutates_host());
        assert!(SyncPolicy::ExplicitSync.mutates_host());
        assert!(SyncPolicy::WriteThrough.mutates_host());
    }
}
