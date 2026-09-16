//! F1.3 — Guest-visible filesystem proof.
//!
//! Proves the end-to-end pipeline:
//!   FilesystemManifest → realization → exposure → initramfs injection
//!
//! This module wires the F1.0 doctrine, F1.1 realization, and F1.2
//! overlay into the guest boot path, proving that filesystem attachment
//! content becomes visible inside the guest at the declared mount points.
//!
//! Doctrine:
//!   - Filesystem content flows through the same pipeline as other
//!     boot artifacts — it is not a side-channel
//!   - The cpio archive is the concrete proof: if a file appears in
//!     the archive at the correct guest path, the guest will see it
//!   - Overlay state (base + delta) is what gets injected

use std::collections::BTreeMap;
use std::path::Path;

use crate::filesystem::*;
use crate::fs_realize::*;
use crate::fs_overlay::*;
use crate::initramfs;

// ----------------------------------------------------------------
// Pipeline: manifest → overlay → initramfs content
// ----------------------------------------------------------------

/// Prepare filesystem attachment content for initramfs injection.
///
/// This is the integration function that connects the F1.x pipeline
/// to the guest boot path.
///
/// Returns the file map ready for `initramfs::build_with_filesystem()`.
pub fn prepare_for_injection(
    manifest: &FilesystemManifest,
    overlay: Option<&mut WritableOverlay>,
    work_dir: &Path,
) -> Result<InjectionResult, String> {
    // Step 1: Realize
    let realization = realize_filesystem(manifest, work_dir);
    if !realization.success {
        return Err(format!(
            "realization failed: {}",
            realization.error.as_deref().unwrap_or("unknown"),
        ));
    }

    // Step 2: Expose
    let exposure = expose_to_guest(manifest, &realization);
    if !exposure.success {
        return Err(format!(
            "exposure failed: {}",
            exposure.error.as_deref().unwrap_or("unknown"),
        ));
    }

    // Step 3: If overlay exists, merge base with delta
    let files = if let Some(ov) = overlay {
        // The overlay's effective state is the truth
        let mut effective = BTreeMap::new();
        for path in ov.list_files() {
            if let Some(content) = ov.read_file(&path) {
                effective.insert(path, content.to_vec());
            }
        }
        effective
    } else {
        // No overlay — use base exposure directly
        exposure.injected_files
    };

    Ok(InjectionResult {
        manifest_id: manifest.id.clone(),
        mount_point: manifest.mount_point.clone(),
        file_count: files.len(),
        total_bytes: files.values().map(|v| v.len() as u64).sum(),
        files,
        realization_digest: realization.content_digest,
    })
}

/// Result of preparing filesystem content for injection.
#[derive(Debug, Clone)]
pub struct InjectionResult {
    pub manifest_id: String,
    pub mount_point: String,
    pub file_count: usize,
    pub total_bytes: u64,
    pub files: BTreeMap<String, Vec<u8>>,
    pub realization_digest: String,
}

impl InjectionResult {
    pub fn explain(&self) -> String {
        format!(
            "injection: {} → {} ({} files, {} bytes)",
            self.manifest_id, self.mount_point,
            self.file_count, self.total_bytes,
        )
    }
}

/// Merge multiple filesystem attachments into a single injection map.
pub fn merge_injections(results: &[InjectionResult]) -> BTreeMap<String, Vec<u8>> {
    let mut merged = BTreeMap::new();
    for result in results {
        for (path, content) in &result.files {
            merged.insert(path.clone(), content.clone());
        }
    }
    merged
}

// ----------------------------------------------------------------
// Full explain for guest filesystem state
// ----------------------------------------------------------------

/// Summary of all filesystem attachments prepared for a guest boot.
pub fn explain_guest_filesystems(results: &[InjectionResult]) -> String {
    let mut lines = Vec::new();
    lines.push(format!("=== Guest Filesystems ({}) ===", results.len()));
    for r in results {
        lines.push(format!("  {}", r.explain()));
        // Show first few files
        let mut paths: Vec<&String> = r.files.keys().collect();
        paths.sort();
        for (i, path) in paths.iter().enumerate().take(5) {
            let size = r.files[*path].len();
            lines.push(format!("    {} ({} bytes)", path, size));
        }
        if paths.len() > 5 {
            lines.push(format!("    ... and {} more", paths.len() - 5));
        }
    }
    lines.join("\n")
}

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_tree() -> BTreeMap<String, SyntheticEntry> {
        let mut tree = BTreeMap::new();
        tree.insert("app.conf".into(), SyntheticEntry::File {
            content: r#"{"port":8080}"#.into(),
        });
        tree.insert("version.txt".into(), SyntheticEntry::File {
            content: "1.0.0".into(),
        });
        tree.insert("data/records.csv".into(), SyntheticEntry::File {
            content: "id,name\n1,alice\n2,bob\n".into(),
        });
        tree
    }

    fn work_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("v86-fs-guest-{}", name));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    // -- Injection preparation --

    #[test]
    fn prepare_synthetic_for_injection() {
        let wd = work_dir("prepare-syn");
        let manifest = config_filesystem("cfg", "/mnt/config", sample_tree());

        let result = prepare_for_injection(&manifest, None, &wd).unwrap();
        assert_eq!(result.mount_point, "/mnt/config");
        assert!(result.file_count >= 3);
        assert!(result.files.contains_key("/mnt/config/app.conf"));
        assert!(result.files.contains_key("/mnt/config/version.txt"));
        assert!(result.files.contains_key("/mnt/config/data/records.csv"));

        let _ = std::fs::remove_dir_all(&wd);
    }

    #[test]
    fn prepare_with_overlay_includes_delta() {
        let wd = work_dir("prepare-overlay");
        let manifest = config_filesystem("cfg", "/mnt/config", sample_tree());

        // First realize the base
        let realization = realize_filesystem(&manifest, &wd);
        assert!(realization.success);

        let exposure = expose_to_guest(&manifest, &realization);
        assert!(exposure.success);

        // Create overlay with modifications
        let mut overlay = WritableOverlay::new(
            "cfg", "/mnt/config",
            PersistencePolicy::Persistent,
            exposure.injected_files,
        );
        overlay.write_file("/mnt/config/new_file.txt", b"added by guest".to_vec());
        overlay.write_file("/mnt/config/version.txt", b"2.0.0".to_vec());
        overlay.delete_file("/mnt/config/data/records.csv");

        let result = prepare_for_injection(&manifest, Some(&mut overlay), &wd).unwrap();

        // Verify overlay state reflected
        assert!(result.files.contains_key("/mnt/config/new_file.txt"));
        assert_eq!(result.files["/mnt/config/version.txt"], b"2.0.0");
        assert!(!result.files.contains_key("/mnt/config/data/records.csv"));

        let _ = std::fs::remove_dir_all(&wd);
    }

    // -- Initramfs integration --

    #[test]
    fn filesystem_content_appears_in_cpio() {
        let wd = work_dir("cpio-inject");
        let manifest = config_filesystem("cfg", "/mnt/config", sample_tree());

        let result = prepare_for_injection(&manifest, None, &wd).unwrap();

        // Build a cpio with a dummy busybox and the filesystem content
        let dummy_busybox = b"#!/bin/sh\necho busybox\n";
        let cpio = initramfs::build_with_filesystem(
            dummy_busybox,
            &[],
            &result.files,
        );

        // Parse and verify the cpio contains our files
        let entries = initramfs::list_cpio_entries(&cpio);
        let names: Vec<&str> = entries.iter().map(|(n, _)| n.as_str()).collect();

        // Standard entries should be present
        assert!(names.contains(&"bin/busybox"));
        assert!(names.contains(&"init"));

        // Filesystem entries should be present (without leading /)
        assert!(names.contains(&"mnt/config/app.conf"), "entries: {:?}", names);
        assert!(names.contains(&"mnt/config/version.txt"), "entries: {:?}", names);
        assert!(names.contains(&"mnt/config/data/records.csv"), "entries: {:?}", names);

        // Directories should be present
        assert!(names.contains(&"mnt"), "entries: {:?}", names);
        assert!(names.contains(&"mnt/config"), "entries: {:?}", names);
        assert!(names.contains(&"mnt/config/data"), "entries: {:?}", names);

        // Verify file sizes
        let app_conf = entries.iter().find(|(n, _)| n == "mnt/config/app.conf").unwrap();
        assert_eq!(app_conf.1, r#"{"port":8080}"#.len());

        let _ = std::fs::remove_dir_all(&wd);
    }

    #[test]
    fn overlay_modifications_appear_in_cpio() {
        let wd = work_dir("cpio-overlay");
        let manifest = config_filesystem("cfg", "/mnt/config", sample_tree());

        let realization = realize_filesystem(&manifest, &wd);
        let exposure = expose_to_guest(&manifest, &realization);

        let mut overlay = WritableOverlay::new(
            "cfg", "/mnt/config",
            PersistencePolicy::Persistent,
            exposure.injected_files,
        );
        overlay.write_file("/mnt/config/version.txt", b"2.0.0".to_vec());
        overlay.write_file("/mnt/config/extra.txt", b"extra data".to_vec());

        let result = prepare_for_injection(&manifest, Some(&mut overlay), &wd).unwrap();
        let cpio = initramfs::build_with_filesystem(b"busybox", &[], &result.files);
        let entries = initramfs::list_cpio_entries(&cpio);
        let names: Vec<&str> = entries.iter().map(|(n, _)| n.as_str()).collect();

        assert!(names.contains(&"mnt/config/version.txt"));
        assert!(names.contains(&"mnt/config/extra.txt"));

        // Check overwritten version file has new size
        let version = entries.iter().find(|(n, _)| n == "mnt/config/version.txt").unwrap();
        assert_eq!(version.1, 5); // "2.0.0"

        let _ = std::fs::remove_dir_all(&wd);
    }

    // -- Multiple filesystem attachments --

    #[test]
    fn multiple_filesystems_merged() {
        let wd = work_dir("multi-fs");

        let mut tree1 = BTreeMap::new();
        tree1.insert("config.json".into(), SyntheticEntry::File { content: "{}".into() });
        let manifest1 = config_filesystem("config", "/mnt/config", tree1);

        let mut tree2 = BTreeMap::new();
        tree2.insert("tool.sh".into(), SyntheticEntry::File { content: "#!/bin/sh".into() });
        let manifest2 = config_filesystem("tools", "/mnt/tools", tree2);

        let r1 = prepare_for_injection(&manifest1, None, &wd).unwrap();
        let r2 = prepare_for_injection(&manifest2, None, &wd).unwrap();

        let merged = merge_injections(&[r1.clone(), r2.clone()]);
        assert!(merged.contains_key("/mnt/config/config.json"));
        assert!(merged.contains_key("/mnt/tools/tool.sh"));

        // Build combined cpio
        let cpio = initramfs::build_with_filesystem(b"busybox", &[], &merged);
        let entries = initramfs::list_cpio_entries(&cpio);
        let names: Vec<&str> = entries.iter().map(|(n, _)| n.as_str()).collect();

        assert!(names.contains(&"mnt/config/config.json"));
        assert!(names.contains(&"mnt/tools/tool.sh"));

        let _ = std::fs::remove_dir_all(&wd);
    }

    // -- Restore behavior --

    #[test]
    fn ephemeral_restore_produces_base_only_cpio() {
        let wd = work_dir("restore-eph");
        let manifest = config_filesystem("cfg", "/mnt/config", sample_tree());

        let realization = realize_filesystem(&manifest, &wd);
        let exposure = expose_to_guest(&manifest, &realization);

        let mut overlay = WritableOverlay::new(
            "cfg", "/mnt/config",
            PersistencePolicy::Ephemeral,
            exposure.injected_files.clone(),
        );
        overlay.write_file("/mnt/config/temp.txt", b"temporary".to_vec());

        // Simulate restore: discard delta
        let restored = overlay.restore();
        let mut fresh_overlay = WritableOverlay::new(
            "cfg", "/mnt/config",
            PersistencePolicy::Ephemeral,
            exposure.injected_files,
        );
        fresh_overlay.apply_restored_delta(&restored);

        let result = prepare_for_injection(&manifest, Some(&mut fresh_overlay), &wd).unwrap();
        // temp.txt should NOT be present (ephemeral discards)
        assert!(!result.files.contains_key("/mnt/config/temp.txt"));
        // Base files should still be present
        assert!(result.files.contains_key("/mnt/config/app.conf"));

        let _ = std::fs::remove_dir_all(&wd);
    }

    #[test]
    fn persistent_restore_includes_delta_in_cpio() {
        let wd = work_dir("restore-persist");
        let manifest = config_filesystem("cfg", "/mnt/config", sample_tree());

        let realization = realize_filesystem(&manifest, &wd);
        let exposure = expose_to_guest(&manifest, &realization);

        let mut overlay = WritableOverlay::new(
            "cfg", "/mnt/config",
            PersistencePolicy::Persistent,
            exposure.injected_files.clone(),
        );
        overlay.write_file("/mnt/config/persist.txt", b"kept across restore".to_vec());

        // Simulate restore: preserve delta
        let restored = overlay.restore();
        let mut fresh_overlay = WritableOverlay::new(
            "cfg", "/mnt/config",
            PersistencePolicy::Persistent,
            exposure.injected_files,
        );
        fresh_overlay.apply_restored_delta(&restored);

        let result = prepare_for_injection(&manifest, Some(&mut fresh_overlay), &wd).unwrap();
        // persist.txt SHOULD be present
        assert!(result.files.contains_key("/mnt/config/persist.txt"));
        assert_eq!(result.files["/mnt/config/persist.txt"], b"kept across restore");

        let _ = std::fs::remove_dir_all(&wd);
    }

    // -- Explain --

    #[test]
    fn explain_shows_all_filesystems() {
        let wd = work_dir("explain");
        let mut tree = BTreeMap::new();
        tree.insert("f.txt".into(), SyntheticEntry::File { content: "x".into() });
        let manifest = config_filesystem("cfg", "/mnt/cfg", tree);

        let r = prepare_for_injection(&manifest, None, &wd).unwrap();
        let explain = explain_guest_filesystems(&[r]);

        assert!(explain.contains("Guest Filesystems (1)"));
        assert!(explain.contains("/mnt/cfg"));
        assert!(explain.contains("f.txt"));

        let _ = std::fs::remove_dir_all(&wd);
    }

    // -- Error paths --

    #[test]
    fn invalid_manifest_fails_injection() {
        let wd = work_dir("invalid");
        let manifest = config_filesystem("bad", "", BTreeMap::new());

        let result = prepare_for_injection(&manifest, None, &wd);
        assert!(result.is_err());
    }
}
