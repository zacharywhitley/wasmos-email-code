//! F1.1 — Filesystem realization and guest exposure.
//!
//! Translates a resolved FilesystemManifest into guest-visible content.
//!
//! Pipeline:
//!   manifest → realization → materialized content → exposure → guest
//!
//! Doctrine:
//!   - Realization is deterministic for the same manifest
//!   - Materialized content is inspectable before guest exposure
//!   - Restore with ReRealize reproduces the same tree from the same spec
//!   - The exposure method determines how content reaches the guest
//!   - Missing sources fail explicitly, never silently degrade

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use crate::filesystem::*;

// ----------------------------------------------------------------
// Realization result
// ----------------------------------------------------------------

/// Outcome of materializing a filesystem manifest.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RealizationResult {
    /// Filesystem manifest ID.
    pub manifest_id: String,
    /// Whether realization succeeded.
    pub success: bool,
    /// Path to materialized content (temp directory or image file).
    pub materialized_path: String,
    /// Number of entries materialized.
    pub entry_count: usize,
    /// Total content bytes.
    pub total_bytes: u64,
    /// Error message if failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Digest of materialized content (for restore verification).
    pub content_digest: String,
}

impl RealizationResult {
    pub fn explain(&self) -> String {
        if self.success {
            format!(
                "realized: {} ({} entries, {} bytes, digest={})",
                self.manifest_id, self.entry_count,
                self.total_bytes, &self.content_digest[..16.min(self.content_digest.len())],
            )
        } else {
            format!(
                "realization failed: {} — {}",
                self.manifest_id,
                self.error.as_deref().unwrap_or("unknown"),
            )
        }
    }
}

// ----------------------------------------------------------------
// Realization
// ----------------------------------------------------------------

/// Realize a filesystem manifest into materialized content on disk.
///
/// For Synthetic: writes tree entries to a temp directory.
/// For HostDirectory: validates source exists and is accessible.
/// For Remote/ComputeBacked: not yet implemented (returns error).
pub fn realize_filesystem(
    manifest: &FilesystemManifest,
    work_dir: &Path,
) -> RealizationResult {
    // Validate first
    if let Err(errors) = manifest.validate() {
        return RealizationResult {
            manifest_id: manifest.id.clone(),
            success: false,
            materialized_path: String::new(),
            entry_count: 0,
            total_bytes: 0,
            error: Some(format!("validation: {}", errors.join("; "))),
            content_digest: String::new(),
        };
    }

    match manifest.backing {
        FilesystemBacking::Synthetic => realize_synthetic(manifest, work_dir),
        FilesystemBacking::HostDirectory => realize_host_directory(manifest),
        FilesystemBacking::Remote => RealizationResult {
            manifest_id: manifest.id.clone(),
            success: false,
            materialized_path: String::new(),
            entry_count: 0,
            total_bytes: 0,
            error: Some("remote filesystem backing not yet implemented".into()),
            content_digest: String::new(),
        },
        FilesystemBacking::ComputeBacked => RealizationResult {
            manifest_id: manifest.id.clone(),
            success: false,
            materialized_path: String::new(),
            entry_count: 0,
            total_bytes: 0,
            error: Some("compute-backed filesystem not yet implemented".into()),
            content_digest: String::new(),
        },
    }
}

/// Materialize a synthetic filesystem tree to a directory on disk.
fn realize_synthetic(
    manifest: &FilesystemManifest,
    work_dir: &Path,
) -> RealizationResult {
    let target_dir = work_dir.join(&manifest.id);

    if let Err(e) = std::fs::create_dir_all(&target_dir) {
        return RealizationResult {
            manifest_id: manifest.id.clone(),
            success: false,
            materialized_path: String::new(),
            entry_count: 0,
            total_bytes: 0,
            error: Some(format!("create dir: {}", e)),
            content_digest: String::new(),
        };
    }

    let mut entry_count = 0;
    let mut total_bytes = 0u64;
    let mut hasher = blake3::Hasher::new();

    // Materialize entries in sorted order (deterministic)
    let mut sorted_entries: Vec<(&String, &SyntheticEntry)> =
        manifest.synthetic_tree.iter().collect();
    sorted_entries.sort_by_key(|(k, _)| *k);

    for (path, entry) in &sorted_entries {
        let full_path = target_dir.join(path);

        match entry {
            SyntheticEntry::File { content } => {
                // Ensure parent directory exists
                if let Some(parent) = full_path.parent() {
                    if let Err(e) = std::fs::create_dir_all(parent) {
                        return RealizationResult {
                            manifest_id: manifest.id.clone(),
                            success: false,
                            materialized_path: target_dir.to_string_lossy().into(),
                            entry_count,
                            total_bytes,
                            error: Some(format!("mkdir {}: {}", parent.display(), e)),
                            content_digest: String::new(),
                        };
                    }
                }
                if let Err(e) = std::fs::write(&full_path, content.as_bytes()) {
                    return RealizationResult {
                        manifest_id: manifest.id.clone(),
                        success: false,
                        materialized_path: target_dir.to_string_lossy().into(),
                        entry_count,
                        total_bytes,
                        error: Some(format!("write {}: {}", path, e)),
                        content_digest: String::new(),
                    };
                }
                hasher.update(path.as_bytes());
                hasher.update(content.as_bytes());
                total_bytes += content.len() as u64;
                entry_count += 1;
            }
            SyntheticEntry::Directory => {
                if let Err(e) = std::fs::create_dir_all(&full_path) {
                    return RealizationResult {
                        manifest_id: manifest.id.clone(),
                        success: false,
                        materialized_path: target_dir.to_string_lossy().into(),
                        entry_count,
                        total_bytes,
                        error: Some(format!("mkdir {}: {}", path, e)),
                        content_digest: String::new(),
                    };
                }
                hasher.update(path.as_bytes());
                hasher.update(b"DIR");
                entry_count += 1;
            }
            SyntheticEntry::Symlink { target } => {
                // Ensure parent exists
                if let Some(parent) = full_path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                // On WASI/some platforms, symlinks may not be supported.
                // Write a marker file instead for portability.
                let marker = format!("SYMLINK:{}", target);
                if let Err(e) = std::fs::write(&full_path, marker.as_bytes()) {
                    return RealizationResult {
                        manifest_id: manifest.id.clone(),
                        success: false,
                        materialized_path: target_dir.to_string_lossy().into(),
                        entry_count,
                        total_bytes,
                        error: Some(format!("symlink {}: {}", path, e)),
                        content_digest: String::new(),
                    };
                }
                hasher.update(path.as_bytes());
                hasher.update(target.as_bytes());
                total_bytes += marker.len() as u64;
                entry_count += 1;
            }
        }
    }

    RealizationResult {
        manifest_id: manifest.id.clone(),
        success: true,
        materialized_path: target_dir.to_string_lossy().into(),
        entry_count,
        total_bytes,
        error: None,
        content_digest: hasher.finalize().to_hex().to_string(),
    }
}

/// Validate and reference a host directory backing.
fn realize_host_directory(manifest: &FilesystemManifest) -> RealizationResult {
    let source = Path::new(&manifest.source);

    if !source.exists() {
        if manifest.create_if_absent {
            if let Err(e) = std::fs::create_dir_all(source) {
                return RealizationResult {
                    manifest_id: manifest.id.clone(),
                    success: false,
                    materialized_path: String::new(),
                    entry_count: 0,
                    total_bytes: 0,
                    error: Some(format!("create host dir: {}", e)),
                    content_digest: String::new(),
                };
            }
        } else {
            return RealizationResult {
                manifest_id: manifest.id.clone(),
                success: false,
                materialized_path: String::new(),
                entry_count: 0,
                total_bytes: 0,
                error: Some(format!("host directory not found: {}", manifest.source)),
                content_digest: String::new(),
            };
        }
    }

    if !source.is_dir() {
        return RealizationResult {
            manifest_id: manifest.id.clone(),
            success: false,
            materialized_path: String::new(),
            entry_count: 0,
            total_bytes: 0,
            error: Some(format!("{} exists but is not a directory", manifest.source)),
            content_digest: String::new(),
        };
    }

    // Count entries and compute digest
    let (entry_count, total_bytes, digest) = scan_directory(source);

    RealizationResult {
        manifest_id: manifest.id.clone(),
        success: true,
        materialized_path: manifest.source.clone(),
        entry_count,
        total_bytes,
        error: None,
        content_digest: digest,
    }
}

/// Scan a directory for entry count, total bytes, and content digest.
fn scan_directory(dir: &Path) -> (usize, u64, String) {
    let mut count = 0;
    let mut bytes = 0u64;
    let mut hasher = blake3::Hasher::new();

    if let Ok(entries) = std::fs::read_dir(dir) {
        let mut paths: Vec<PathBuf> = entries
            .filter_map(|e| e.ok().map(|e| e.path()))
            .collect();
        paths.sort();

        for path in paths {
            hasher.update(path.file_name().unwrap_or_default().as_encoded_bytes());
            if path.is_file() {
                if let Ok(meta) = path.metadata() {
                    bytes += meta.len();
                }
                count += 1;
            } else if path.is_dir() {
                let (sub_count, sub_bytes, _) = scan_directory(&path);
                count += sub_count + 1;
                bytes += sub_bytes;
            }
        }
    }

    (count, bytes, hasher.finalize().to_hex().to_string())
}

// ----------------------------------------------------------------
// Exposure bridge
// ----------------------------------------------------------------

/// How materialized content is bridged into the guest.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ExposureResult {
    /// Manifest ID.
    pub manifest_id: String,
    /// Exposure method used.
    pub method: GuestExposureMethod,
    /// Guest mount point.
    pub mount_point: String,
    /// For InjectedMount: map of guest_path → content bytes.
    /// These are injected into the guest filesystem (initramfs or disk).
    #[serde(skip)]
    pub injected_files: BTreeMap<String, Vec<u8>>,
    /// For SyntheticImage: path to the generated image file.
    pub image_path: Option<String>,
    /// Number of files exposed to guest.
    pub file_count: usize,
    /// Whether exposure succeeded.
    pub success: bool,
    /// Error if failed.
    pub error: Option<String>,
}

impl ExposureResult {
    pub fn explain(&self) -> String {
        if self.success {
            format!(
                "exposed: {} via {} at {} ({} files)",
                self.manifest_id, self.method.name(),
                self.mount_point, self.file_count,
            )
        } else {
            format!(
                "exposure failed: {} — {}",
                self.manifest_id,
                self.error.as_deref().unwrap_or("unknown"),
            )
        }
    }
}

/// Bridge materialized content to the guest using the specified exposure method.
///
/// For InjectedMount: produces a map of guest paths → content suitable
/// for embedding into initramfs or a mounted filesystem.
///
/// For SyntheticImage: would create a filesystem image file (not yet
/// implemented — returns the injected-files path instead).
pub fn expose_to_guest(
    manifest: &FilesystemManifest,
    realization: &RealizationResult,
) -> ExposureResult {
    if !realization.success {
        return ExposureResult {
            manifest_id: manifest.id.clone(),
            method: manifest.exposure,
            mount_point: manifest.mount_point.clone(),
            injected_files: BTreeMap::new(),
            image_path: None,
            file_count: 0,
            success: false,
            error: Some(format!(
                "cannot expose: realization failed — {}",
                realization.error.as_deref().unwrap_or("unknown"),
            )),
        };
    }

    match manifest.exposure {
        GuestExposureMethod::InjectedMount | GuestExposureMethod::SyntheticImage => {
            expose_injected(manifest, realization)
        }
        GuestExposureMethod::ParavirtualShare | GuestExposureMethod::Plan9Channel => {
            ExposureResult {
                manifest_id: manifest.id.clone(),
                method: manifest.exposure,
                mount_point: manifest.mount_point.clone(),
                injected_files: BTreeMap::new(),
                image_path: None,
                file_count: 0,
                success: false,
                error: Some(format!(
                    "{} exposure not yet implemented",
                    manifest.exposure.name(),
                )),
            }
        }
    }
}

/// Build an injected-files map from materialized content.
fn expose_injected(
    manifest: &FilesystemManifest,
    realization: &RealizationResult,
) -> ExposureResult {
    let mut files = BTreeMap::new();
    let source_dir = Path::new(&realization.materialized_path);

    if manifest.backing == FilesystemBacking::Synthetic {
        // Read back from materialized directory
        collect_files_recursive(source_dir, source_dir, &manifest.mount_point, &mut files);
    } else if manifest.backing == FilesystemBacking::HostDirectory {
        // Read from host directory
        collect_files_recursive(source_dir, source_dir, &manifest.mount_point, &mut files);
    }

    let file_count = files.len();

    ExposureResult {
        manifest_id: manifest.id.clone(),
        method: manifest.exposure,
        mount_point: manifest.mount_point.clone(),
        injected_files: files,
        image_path: None,
        file_count,
        success: true,
        error: None,
    }
}

/// Recursively collect files from a directory into a guest-path → content map.
fn collect_files_recursive(
    base: &Path,
    current: &Path,
    mount_prefix: &str,
    files: &mut BTreeMap<String, Vec<u8>>,
) {
    if let Ok(entries) = std::fs::read_dir(current) {
        for entry in entries.flatten() {
            let path = entry.path();
            let relative = path.strip_prefix(base).unwrap_or(&path);
            let guest_path = format!(
                "{}/{}",
                mount_prefix.trim_end_matches('/'),
                relative.to_string_lossy(),
            );

            if path.is_file() {
                if let Ok(content) = std::fs::read(&path) {
                    files.insert(guest_path, content);
                }
            } else if path.is_dir() {
                collect_files_recursive(base, &path, mount_prefix, files);
            }
        }
    }
}

// ----------------------------------------------------------------
// Full pipeline
// ----------------------------------------------------------------

/// Full explain output for a filesystem attachment pipeline.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct FilesystemExplain {
    pub manifest_id: String,
    pub backing: String,
    pub source: String,
    pub mount_point: String,
    pub mode: String,
    pub exposure_method: String,
    pub realization: RealizationResult,
    #[serde(skip)]
    pub exposure: Option<ExposureResult>,
}

impl FilesystemExplain {
    pub fn from_pipeline(
        manifest: &FilesystemManifest,
        realization: RealizationResult,
        exposure: Option<ExposureResult>,
    ) -> Self {
        Self {
            manifest_id: manifest.id.clone(),
            backing: manifest.backing.name().into(),
            source: manifest.source.clone(),
            mount_point: manifest.mount_point.clone(),
            mode: manifest.mode.name().into(),
            exposure_method: manifest.exposure.name().into(),
            realization,
            exposure,
        }
    }

    pub fn report(&self) -> String {
        let mut lines = Vec::new();
        lines.push(format!("=== Filesystem: {} ===", self.manifest_id));
        lines.push(format!("backing:  {} (source={})", self.backing, self.source));
        lines.push(format!("mount:    {} ({})", self.mount_point, self.mode));
        lines.push(format!("exposure: {}", self.exposure_method));
        lines.push(format!("realize:  {}", self.realization.explain()));
        if let Some(ref exp) = self.exposure {
            lines.push(format!("expose:   {}", exp.explain()));
        }
        lines.join("\n")
    }
}

/// Run the full filesystem realization + exposure pipeline.
pub fn realize_and_expose(
    manifest: &FilesystemManifest,
    work_dir: &Path,
) -> FilesystemExplain {
    let realization = realize_filesystem(manifest, work_dir);
    let exposure = if realization.success {
        Some(expose_to_guest(manifest, &realization))
    } else {
        None
    };
    FilesystemExplain::from_pipeline(manifest, realization, exposure)
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn test_work_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("v86-fs-realize-{}", name));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    fn cleanup(dir: &Path) {
        let _ = std::fs::remove_dir_all(dir);
    }

    fn sample_tree() -> BTreeMap<String, SyntheticEntry> {
        let mut tree = BTreeMap::new();
        tree.insert("app.conf".into(), SyntheticEntry::File {
            content: r#"{"port":8080,"debug":false}"#.into(),
        });
        tree.insert("version.txt".into(), SyntheticEntry::File {
            content: "1.0.0".into(),
        });
        tree.insert("subdir".into(), SyntheticEntry::Directory);
        tree.insert("subdir/nested.txt".into(), SyntheticEntry::File {
            content: "nested content".into(),
        });
        tree
    }

    // -- Synthetic realization --

    #[test]
    fn realize_synthetic_creates_files() {
        let work_dir = test_work_dir("creates");
        let manifest = config_filesystem("test-cfg", "/mnt/config", sample_tree());

        let result = realize_filesystem(&manifest, &work_dir);
        assert!(result.success, "realization failed: {:?}", result.error);
        assert_eq!(result.entry_count, 4); // 3 files + 1 directory
        assert!(result.total_bytes > 0);
        assert!(!result.content_digest.is_empty());

        // Verify files exist on disk
        let mat_dir = Path::new(&result.materialized_path);
        assert!(mat_dir.join("app.conf").is_file());
        assert!(mat_dir.join("version.txt").is_file());
        assert!(mat_dir.join("subdir").is_dir());
        assert!(mat_dir.join("subdir/nested.txt").is_file());

        // Verify content
        let content = std::fs::read_to_string(mat_dir.join("version.txt")).unwrap();
        assert_eq!(content, "1.0.0");

        cleanup(&work_dir);
    }

    #[test]
    fn realize_synthetic_deterministic() {
        let work_dir = test_work_dir("deterministic");
        let manifest = config_filesystem("determinism", "/cfg", sample_tree());

        let r1 = realize_filesystem(&manifest, &work_dir);
        // Clean and re-realize
        cleanup(&Path::new(&r1.materialized_path));
        let r2 = realize_filesystem(&manifest, &work_dir);

        assert!(r1.success && r2.success);
        assert_eq!(r1.content_digest, r2.content_digest);
        assert_eq!(r1.entry_count, r2.entry_count);
        assert_eq!(r1.total_bytes, r2.total_bytes);

        cleanup(&work_dir);
    }

    #[test]
    fn realize_empty_tree_fails_validation() {
        let work_dir = test_work_dir("empty-tree");
        let manifest = config_filesystem("empty", "/cfg", BTreeMap::new());

        let result = realize_filesystem(&manifest, &work_dir);
        assert!(!result.success);
        assert!(result.error.as_deref().unwrap().contains("tree entry"));

        cleanup(&work_dir);
    }

    // -- Host directory realization --

    #[test]
    fn realize_host_directory_success() {
        let host_dir = std::env::temp_dir().join("v86-fs-host-test");
        let _ = std::fs::create_dir_all(&host_dir);
        std::fs::write(host_dir.join("hello.txt"), b"world").unwrap();

        let manifest = host_directory_share(
            "host-test",
            &host_dir.to_string_lossy(),
            "/mnt/host",
            FilesystemMode::ReadOnly,
        );

        let result = realize_filesystem(&manifest, &std::env::temp_dir());
        assert!(result.success);
        assert_eq!(result.materialized_path, host_dir.to_string_lossy());
        assert!(result.entry_count >= 1);

        cleanup(&host_dir);
    }

    #[test]
    fn realize_host_directory_missing_fails() {
        let manifest = host_directory_share(
            "missing",
            "/nonexistent/path/that/does/not/exist",
            "/mnt/missing",
            FilesystemMode::ReadOnly,
        );

        let result = realize_filesystem(&manifest, &std::env::temp_dir());
        assert!(!result.success);
        assert!(result.error.as_deref().unwrap().contains("not found"));
    }

    #[test]
    fn realize_host_directory_create_if_absent() {
        let host_dir = std::env::temp_dir().join("v86-fs-create-test");
        let _ = std::fs::remove_dir_all(&host_dir);

        let mut manifest = host_directory_share(
            "create-test",
            &host_dir.to_string_lossy(),
            "/mnt/new",
            FilesystemMode::ReadWrite,
        );
        manifest.create_if_absent = true;

        let result = realize_filesystem(&manifest, &std::env::temp_dir());
        assert!(result.success);
        assert!(host_dir.is_dir());

        cleanup(&host_dir);
    }

    // -- Exposure bridge --

    #[test]
    fn expose_synthetic_to_guest() {
        let work_dir = test_work_dir("expose");
        let manifest = config_filesystem("expose-test", "/mnt/config", sample_tree());

        let realization = realize_filesystem(&manifest, &work_dir);
        assert!(realization.success);

        let exposure = expose_to_guest(&manifest, &realization);
        assert!(exposure.success);
        assert!(exposure.file_count >= 3); // 3 files (directory not a "file")

        // Verify guest paths are correctly prefixed
        assert!(exposure.injected_files.contains_key("/mnt/config/app.conf"));
        assert!(exposure.injected_files.contains_key("/mnt/config/version.txt"));
        assert!(exposure.injected_files.contains_key("/mnt/config/subdir/nested.txt"));

        // Verify content
        let version = &exposure.injected_files["/mnt/config/version.txt"];
        assert_eq!(std::str::from_utf8(version).unwrap(), "1.0.0");

        cleanup(&work_dir);
    }

    #[test]
    fn expose_failed_realization_propagates() {
        let manifest = config_filesystem("fail", "/cfg", BTreeMap::new());
        let realization = RealizationResult {
            manifest_id: "fail".into(),
            success: false,
            materialized_path: String::new(),
            entry_count: 0,
            total_bytes: 0,
            error: Some("test failure".into()),
            content_digest: String::new(),
        };

        let exposure = expose_to_guest(&manifest, &realization);
        assert!(!exposure.success);
        assert!(exposure.error.as_deref().unwrap().contains("realization failed"));
    }

    #[test]
    fn paravirtual_not_yet_implemented() {
        let manifest = compute_backed_filesystem("pv", "compute.fs", "/mnt/pv", FilesystemMode::ReadOnly);
        let realization = RealizationResult {
            manifest_id: "pv".into(),
            success: true,
            materialized_path: "/tmp".into(),
            entry_count: 0,
            total_bytes: 0,
            error: None,
            content_digest: "abc".into(),
        };

        let exposure = expose_to_guest(&manifest, &realization);
        assert!(!exposure.success);
        assert!(exposure.error.as_deref().unwrap().contains("not yet implemented"));
    }

    // -- Full pipeline --

    #[test]
    fn full_pipeline_synthetic() {
        let work_dir = test_work_dir("pipeline-syn");
        let manifest = config_filesystem("pipeline", "/mnt/cfg", sample_tree());

        let explain = realize_and_expose(&manifest, &work_dir);
        assert!(explain.realization.success);
        assert!(explain.exposure.as_ref().unwrap().success);

        let report = explain.report();
        assert!(report.contains("Filesystem: fs-pipeline"));
        assert!(report.contains("synthetic"));
        assert!(report.contains("/mnt/cfg"));
        assert!(report.contains("ro"));
        assert!(report.contains("realized"));
        assert!(report.contains("exposed"));

        cleanup(&work_dir);
    }

    #[test]
    fn full_pipeline_host_directory() {
        let host_dir = std::env::temp_dir().join("v86-fs-pipeline-host");
        let _ = std::fs::create_dir_all(&host_dir);
        std::fs::write(host_dir.join("data.bin"), vec![0u8; 256]).unwrap();

        let manifest = host_directory_share(
            "host-pipe",
            &host_dir.to_string_lossy(),
            "/mnt/data",
            FilesystemMode::ReadOnly,
        );

        let explain = realize_and_expose(&manifest, &std::env::temp_dir());
        assert!(explain.realization.success);
        assert!(explain.exposure.as_ref().unwrap().success);
        assert!(explain.exposure.as_ref().unwrap().file_count >= 1);

        cleanup(&host_dir);
    }

    // -- Explain output --

    #[test]
    fn realization_explain_readable() {
        let result = RealizationResult {
            manifest_id: "test".into(),
            success: true,
            materialized_path: "/tmp/test".into(),
            entry_count: 5,
            total_bytes: 1024,
            error: None,
            content_digest: "abcdef1234567890".into(),
        };
        let explain = result.explain();
        assert!(explain.contains("test"));
        assert!(explain.contains("5 entries"));
        assert!(explain.contains("1024 bytes"));
    }

    #[test]
    fn exposure_explain_readable() {
        let result = ExposureResult {
            manifest_id: "test".into(),
            method: GuestExposureMethod::InjectedMount,
            mount_point: "/mnt/test".into(),
            injected_files: BTreeMap::new(),
            image_path: None,
            file_count: 3,
            success: true,
            error: None,
        };
        let explain = result.explain();
        assert!(explain.contains("injected-mount"));
        assert!(explain.contains("/mnt/test"));
        assert!(explain.contains("3 files"));
    }

    // -- Restore determinism --

    #[test]
    fn re_realize_matches_original() {
        let work_dir = test_work_dir("re-realize");
        let manifest = config_filesystem("restore", "/cfg", sample_tree());

        let r1 = realize_and_expose(&manifest, &work_dir);
        assert!(r1.realization.success);

        // Clean and re-realize (simulating restore with ReRealize policy)
        cleanup(&Path::new(&r1.realization.materialized_path));

        let r2 = realize_and_expose(&manifest, &work_dir);
        assert!(r2.realization.success);

        // Same digest = deterministic reproduction
        assert_eq!(r1.realization.content_digest, r2.realization.content_digest);
        assert_eq!(r1.realization.entry_count, r2.realization.entry_count);

        // Same exposed files
        let e1 = r1.exposure.unwrap();
        let e2 = r2.exposure.unwrap();
        assert_eq!(e1.file_count, e2.file_count);
        assert_eq!(
            e1.injected_files.keys().collect::<Vec<_>>(),
            e2.injected_files.keys().collect::<Vec<_>>(),
        );

        cleanup(&work_dir);
    }

    // -- Invalid mountpoint --

    #[test]
    fn invalid_mountpoint_fails_validation() {
        let work_dir = test_work_dir("bad-mount");
        let mut manifest = config_filesystem("bad-mount", "relative", sample_tree());
        manifest.mount_point = "relative".into();

        let result = realize_filesystem(&manifest, &work_dir);
        assert!(!result.success);
        assert!(result.error.as_deref().unwrap().contains("absolute"));

        cleanup(&work_dir);
    }
}
