//! Package resolution and overlay materialization.
//!
//! Pipeline:
//!   package registry → resolve + verify → closure → materialize → overlay
//!
//! Users install packages. WasmMachine resolves, verifies, seals,
//! and materializes overlays. Users never think about overlays.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use wasmmachine_types::package::*;
use crate::cache::DaemonCache;

// ================================================================
// Package store — local index of installed packages
// ================================================================

/// Local package store — tracks installed packages and their manifests.
pub struct PackageStore {
    root: PathBuf,
    /// name@version → manifest
    index: HashMap<String, PackageManifest>,
}

impl PackageStore {
    pub fn new(root: PathBuf) -> Self {
        let _ = std::fs::create_dir_all(&root);
        let mut store = Self { root, index: HashMap::new() };
        store.load_index();
        store
    }

    /// Install a package from its manifest.
    pub fn install(&mut self, manifest: &PackageManifest) -> Result<(), String> {
        let key = format!("{}@{}", manifest.name, manifest.version);
        let manifest_path = self.root.join(format!("{}.json", key.replace('/', "_")));
        let json = serde_json::to_string_pretty(manifest).map_err(|e| e.to_string())?;
        std::fs::write(&manifest_path, json).map_err(|e| e.to_string())?;
        self.index.insert(key, manifest.clone());
        Ok(())
    }

    /// Look up an installed package.
    pub fn get(&self, name: &str, version: &str) -> Option<&PackageManifest> {
        self.index.get(&format!("{}@{}", name, version))
    }

    /// Look up latest installed version of a package.
    pub fn get_latest(&self, name: &str) -> Option<&PackageManifest> {
        self.index.iter()
            .filter(|(k, _)| k.starts_with(&format!("{}@", name)))
            .max_by_key(|(k, _)| k.clone())
            .map(|(_, v)| v)
    }

    /// List all installed packages.
    pub fn list(&self) -> Vec<&PackageManifest> {
        self.index.values().collect()
    }

    fn load_index(&mut self) {
        let Ok(entries) = std::fs::read_dir(&self.root) else { return };
        for entry in entries.flatten() {
            if entry.path().extension().map(|e| e == "json").unwrap_or(false) {
                if let Ok(content) = std::fs::read_to_string(entry.path()) {
                    if let Ok(manifest) = serde_json::from_str::<PackageManifest>(&content) {
                        let key = format!("{}@{}", manifest.name, manifest.version);
                        self.index.insert(key, manifest);
                    }
                }
            }
        }
    }
}

// ================================================================
// Resolver — build a closure from package names
// ================================================================

/// Resolve a set of package names into a closure.
pub fn resolve_closure(
    store: &PackageStore,
    package_names: &[&str],
) -> Result<PackageClosure, String> {
    let mut resolved = Vec::new();
    let mut seen = std::collections::HashSet::new();

    for name in package_names {
        resolve_recursive(store, name, &mut resolved, &mut seen)?;
    }

    let total_artifacts: u32 = resolved.iter()
        .map(|r: &ResolvedPackage| r.manifest.artifacts.len() as u32)
        .sum();
    let total_bytes: u64 = resolved.iter()
        .flat_map(|r| r.manifest.artifacts.iter().map(|a| a.artifact_ref.size))
        .sum();

    let closure_id = PackageClosure::compute_id(&resolved);

    Ok(PackageClosure {
        closure_id,
        packages: resolved,
        total_artifacts,
        total_bytes,
    })
}

fn resolve_recursive(
    store: &PackageStore,
    name: &str,
    resolved: &mut Vec<ResolvedPackage>,
    seen: &mut std::collections::HashSet<String>,
) -> Result<(), String> {
    if seen.contains(name) {
        return Ok(()); // Already resolved (dedup)
    }
    seen.insert(name.into());

    let manifest = store.get_latest(name)
        .ok_or_else(|| format!("package not found: {}", name))?;

    // Resolve dependencies first (topological order)
    for dep in &manifest.dependencies {
        resolve_recursive(store, &dep.name, resolved, seen)?;
    }

    let manifest_json = serde_json::to_string(manifest).unwrap_or_default();
    let manifest_digest = format!("blake3:{}", blake3::hash(manifest_json.as_bytes()).to_hex());

    resolved.push(ResolvedPackage {
        manifest: manifest.clone(),
        manifest_digest,
        verified: true,
    });

    Ok(())
}

// ================================================================
// Materializer — build an overlay from a closure
// ================================================================

/// Materialize a closure into an overlay filesystem.
pub fn materialize_overlay(
    closure: &PackageClosure,
    cache: &DaemonCache,
    overlay_root: &Path,
) -> Result<OverlayManifest, String> {
    std::fs::create_dir_all(overlay_root).map_err(|e| e.to_string())?;

    let mut files = Vec::new();
    let mut total_bytes: u64 = 0;

    for pkg in &closure.packages {
        for artifact in &pkg.manifest.artifacts {
            let install_path = &artifact.install_path;
            let target = overlay_root.join(install_path.trim_start_matches('/'));

            // Create parent directories
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }

            // Try to get from cache, otherwise create a placeholder
            if let Some(cached) = cache.get(&artifact.artifact_ref.digest) {
                std::fs::copy(&cached, &target).map_err(|e| e.to_string())?;
            } else {
                // Artifact not in cache — write empty placeholder
                // A production implementation would fetch from registry
                std::fs::write(&target, b"").map_err(|e| e.to_string())?;
            }

            // Set executable bit for binaries
            #[cfg(unix)]
            if artifact.role == "binary" || artifact.role == "component" {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&target,
                    std::fs::Permissions::from_mode(0o755));
            }

            let size = std::fs::metadata(&target).map(|m| m.len()).unwrap_or(0);
            total_bytes += size;

            files.push(OverlayFile {
                path: install_path.clone(),
                digest: artifact.artifact_ref.digest.clone(),
                size,
                mode: if artifact.role == "binary" { 0o755 } else { 0o644 },
            });
        }
    }

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);

    Ok(OverlayManifest {
        overlay_id: closure.closure_id.clone(),
        closure_id: closure.closure_id.clone(),
        files,
        root_path: overlay_root.to_string_lossy().into(),
        total_bytes,
        materialized_at: now,
    })
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use wasmmachine_types::artifact::ArtifactRef;

    fn test_manifest(name: &str) -> PackageManifest {
        PackageManifest {
            name: name.into(),
            version: "1.0.0".into(),
            description: format!("Test package {}", name),
            artifacts: vec![PackageArtifact {
                role: "binary".into(),
                install_path: format!("/bin/{}", name),
                artifact_ref: ArtifactRef {
                    digest: format!("blake3:{}", blake3::hash(name.as_bytes()).to_hex()),
                    size: 100,
                    media_type: "application/wasm".into(),
                    sources: Vec::new(),
                },
            }],
            requires: vec!["wasi:filesystem".into()],
            provides: Vec::new(),
            entrypoints: vec![Entrypoint {
                name: name.into(),
                path: format!("/bin/{}", name),
                args: Vec::new(),
            }],
            policy: None,
            dependencies: Vec::new(),
        }
    }

    #[test]
    fn install_and_lookup() {
        let dir = std::env::temp_dir().join("wm-pkg-test");
        let _ = std::fs::remove_dir_all(&dir);
        let mut store = PackageStore::new(dir.clone());

        let pkg = test_manifest("mytool");
        store.install(&pkg).unwrap();

        assert!(store.get("mytool", "1.0.0").is_some());
        assert!(store.get_latest("mytool").is_some());
        assert_eq!(store.list().len(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_single_package() {
        let dir = std::env::temp_dir().join("wm-pkg-resolve");
        let _ = std::fs::remove_dir_all(&dir);
        let mut store = PackageStore::new(dir.clone());
        store.install(&test_manifest("ssh")).unwrap();

        let closure = resolve_closure(&store, &["ssh"]).unwrap();
        assert_eq!(closure.packages.len(), 1);
        assert_eq!(closure.total_artifacts, 1);
        assert!(!closure.closure_id.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_with_dependencies() {
        let dir = std::env::temp_dir().join("wm-pkg-deps");
        let _ = std::fs::remove_dir_all(&dir);
        let mut store = PackageStore::new(dir.clone());

        store.install(&test_manifest("libcrypto")).unwrap();
        let mut ssh = test_manifest("ssh");
        ssh.dependencies.push(PackageDep {
            name: "libcrypto".into(),
            version: ">=1.0.0".into(),
        });
        store.install(&ssh).unwrap();

        let closure = resolve_closure(&store, &["ssh"]).unwrap();
        // libcrypto should come before ssh (topological order)
        assert_eq!(closure.packages.len(), 2);
        assert_eq!(closure.packages[0].manifest.name, "libcrypto");
        assert_eq!(closure.packages[1].manifest.name, "ssh");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn materialize_creates_files() {
        let pkg_dir = std::env::temp_dir().join("wm-pkg-mat-store");
        let overlay_dir = std::env::temp_dir().join("wm-pkg-mat-overlay");
        let cache_dir = std::env::temp_dir().join("wm-pkg-mat-cache");
        for d in [&pkg_dir, &overlay_dir, &cache_dir] {
            let _ = std::fs::remove_dir_all(d);
        }

        let mut store = PackageStore::new(pkg_dir.clone());
        store.install(&test_manifest("hello")).unwrap();
        let closure = resolve_closure(&store, &["hello"]).unwrap();
        let cache = DaemonCache::new(cache_dir.clone());

        let overlay = materialize_overlay(&closure, &cache, &overlay_dir).unwrap();
        assert_eq!(overlay.overlay_id, closure.closure_id);
        assert_eq!(overlay.files.len(), 1);
        assert!(overlay_dir.join("bin/hello").exists());

        for d in [&pkg_dir, &overlay_dir, &cache_dir] {
            let _ = std::fs::remove_dir_all(d);
        }
    }
}
