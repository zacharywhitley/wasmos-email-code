//! Package resolution and overlay materialization.
//!
//! Pipeline: registry → resolve → verify → closure → materialize → overlay → run

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use wasmmachine_types::package::*;
use wasmmachine_types::artifact::{ArtifactRef, SourceKind};
use crate::cache::DaemonCache;

// ================================================================
// Admission: derive component shape, validate grants cover imports
// ================================================================

/// The runnable component to validate: the entrypoint's component, else the sole
/// component of a single-component bundle.
fn entrypoint_component(manifest: &BundleManifest) -> Option<&BundleComponent> {
    if let Some(ep) = manifest.entrypoints.first() {
        if let Some(c) = manifest.components.iter().find(|c| c.name == ep.component) {
            return Some(c);
        }
    }
    manifest.components.first()
}

/// Admit a package by deriving its entrypoint component's shape from the cache
/// and checking the manifest's capability grants against the component's real
/// imports/exports. Returns blocking errors (warnings are logged). Bundles with
/// no component (e.g. machine specs) pass trivially.
///
/// `strict`: an absent or undecodable component is an error at install time,
/// but skipped at load time (where materialization already tolerates missing
/// artifacts by writing placeholders).
fn admit_inner(manifest: &BundleManifest, cache: &DaemonCache, strict: bool) -> Result<(), Vec<String>> {
    use wasmmachine_types::component_admission as adm;

    let Some(comp) = entrypoint_component(manifest) else {
        return Ok(());
    };
    let Some(path) = cache.get(&comp.artifact.digest) else {
        return if strict {
            Err(vec![format!(
                "component '{}' artifact not in cache: {}",
                comp.name, comp.artifact.digest
            )])
        } else {
            Ok(())
        };
    };
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) if strict => return Err(vec![format!("read component '{}': {e}", comp.name)]),
        Err(_) => return Ok(()),
    };
    let report = match adm::admit(manifest, &bytes) {
        Ok(r) => r,
        Err(e) if strict => return Err(vec![format!("decode component '{}': {e}", comp.name)]),
        Err(e) => {
            eprintln!("[admit] {}: could not introspect component: {e}", manifest.name);
            return Ok(());
        }
    };

    for w in report.warnings() {
        eprintln!("[admit] {}: warning: {}", manifest.name, w.message);
    }
    let errors: Vec<String> = report.errors().map(|f| f.message.clone()).collect();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

/// Strict admission for install time: the component must be cached and decodable.
pub fn admit_package(manifest: &BundleManifest, cache: &DaemonCache) -> Result<(), Vec<String>> {
    admit_inner(manifest, cache, true)
}

/// Install a package from a manifest file: ingest its file-sourced artifacts into
/// the cache, admit it against the component's shape, then install. This is the
/// runtime install handler (`wasmmachine package install <manifest>`).
pub fn install_package_file(data_dir: &str, manifest_path: &Path) -> Result<String, String> {
    let json = std::fs::read_to_string(manifest_path).map_err(|e| format!("read manifest: {e}"))?;
    let manifest: BundleManifest =
        serde_json::from_str(&json).map_err(|e| format!("parse manifest: {e}"))?;

    let data = Path::new(data_dir);
    let cache = DaemonCache::new(data.join("cache"));
    let mut store = PackageStore::new(data.join("packages"));

    for comp in &manifest.components {
        ingest_artifact(&comp.artifact, &cache)?;
    }
    for entry in &manifest.filesystem {
        ingest_artifact(&entry.artifact, &cache)?;
    }

    store.install_checked(&manifest, &cache)?;
    Ok(format!("installed {}@{}", manifest.name, manifest.version))
}

/// Ensure an artifact is in the cache, fetching from its first usable file source.
fn ingest_artifact(artifact: &ArtifactRef, cache: &DaemonCache) -> Result<(), String> {
    if cache.has(&artifact.digest) {
        return Ok(());
    }
    for src in &artifact.sources {
        if matches!(src.kind, SourceKind::File) {
            if let Ok(bytes) = std::fs::read(&src.uri) {
                cache.put(&artifact.digest, &bytes)?;
                return Ok(());
            }
        }
    }
    Err(format!("no usable file source for artifact {}", artifact.digest))
}

// ================================================================
// Package store
// ================================================================

/// Local package store — tracks installed bundles.
pub struct PackageStore {
    root: PathBuf,
    index: HashMap<String, BundleManifest>,
}

impl PackageStore {
    pub fn new(root: PathBuf) -> Self {
        let _ = std::fs::create_dir_all(&root);
        let mut store = Self { root, index: HashMap::new() };
        store.load_index();
        store
    }

    pub fn install(&mut self, manifest: &BundleManifest) -> Result<(), String> {
        let key = format!("{}@{}", manifest.name, manifest.version);
        let path = self.root.join(format!("{}.json", key.replace('/', "_")));
        let json = serde_json::to_string_pretty(manifest).map_err(|e| e.to_string())?;
        std::fs::write(&path, json).map_err(|e| e.to_string())?;
        self.index.insert(key, manifest.clone());
        Ok(())
    }

    /// Loader entry point: admit the package against its components' real shapes
    /// (grants must cover imports; a declared entrypoint must be runnable), then
    /// install. `install` remains for already-admitted manifests.
    pub fn install_checked(
        &mut self,
        manifest: &BundleManifest,
        cache: &DaemonCache,
    ) -> Result<(), String> {
        if let Err(errors) = admit_package(manifest, cache) {
            return Err(format!("admission denied: {}", errors.join("; ")));
        }
        self.install(manifest)
    }

    pub fn get(&self, name: &str, version: &str) -> Option<&BundleManifest> {
        self.index.get(&format!("{}@{}", name, version))
    }

    pub fn get_latest(&self, name: &str) -> Option<&BundleManifest> {
        self.index.iter()
            .filter(|(k, _)| k.starts_with(&format!("{}@", name)))
            .max_by_key(|(k, _)| k.clone())
            .map(|(_, v)| v)
    }

    pub fn list(&self) -> Vec<&BundleManifest> {
        self.index.values().collect()
    }

    fn load_index(&mut self) {
        let Ok(entries) = std::fs::read_dir(&self.root) else { return };
        for entry in entries.flatten() {
            if entry.path().extension().map(|e| e == "json").unwrap_or(false) {
                if let Ok(content) = std::fs::read_to_string(entry.path()) {
                    if let Ok(manifest) = serde_json::from_str::<BundleManifest>(&content) {
                        let key = format!("{}@{}", manifest.name, manifest.version);
                        self.index.insert(key, manifest);
                    }
                }
            }
        }
    }
}

// ================================================================
// Resolver
// ================================================================

pub fn resolve_closure(
    store: &PackageStore,
    package_names: &[&str],
) -> Result<PackageClosure, String> {
    let mut resolved = Vec::new();
    let mut seen = std::collections::HashSet::new();

    for name in package_names {
        resolve_recursive(store, name, &mut resolved, &mut seen)?;
    }

    let total_components: u32 = resolved.iter()
        .map(|r: &ResolvedPackage| r.manifest.components.len() as u32)
        .sum();
    let total_files: u32 = resolved.iter()
        .map(|r: &ResolvedPackage| r.manifest.filesystem.len() as u32)
        .sum();
    let total_bytes: u64 = resolved.iter()
        .flat_map(|r| r.manifest.all_refs().into_iter().map(|a| a.size))
        .sum();

    let closure_id = PackageClosure::compute_id(&resolved);

    Ok(PackageClosure { closure_id, packages: resolved, total_components, total_files, total_bytes })
}

fn resolve_recursive(
    store: &PackageStore,
    name: &str,
    resolved: &mut Vec<ResolvedPackage>,
    seen: &mut std::collections::HashSet<String>,
) -> Result<(), String> {
    if seen.contains(name) { return Ok(()); }
    seen.insert(name.into());

    let manifest = store.get_latest(name)
        .ok_or_else(|| format!("package not found: {}", name))?;

    for dep in &manifest.dependencies {
        resolve_recursive(store, &dep.name, resolved, seen)?;
    }

    let manifest_json = serde_json::to_string(manifest).unwrap_or_default();
    let manifest_digest = format!("blake3:{}", blake3::hash(manifest_json.as_bytes()).to_hex());

    resolved.push(ResolvedPackage { manifest: manifest.clone(), manifest_digest, verified: true });
    Ok(())
}

// ================================================================
// Materializer
// ================================================================

pub fn materialize_overlay(
    closure: &PackageClosure,
    cache: &DaemonCache,
    overlay_root: &Path,
) -> Result<OverlayManifest, String> {
    std::fs::create_dir_all(overlay_root).map_err(|e| e.to_string())?;

    // Admission in the loader: validate each package against its component's real
    // shape before loading it into the runnable overlay. Lenient — packages whose
    // components aren't cached are skipped (materialization tolerates that below).
    for pkg in &closure.packages {
        admit_inner(&pkg.manifest, cache, false)
            .map_err(|errs| format!("admission denied for {}: {}", pkg.manifest.name, errs.join("; ")))?;
    }

    let mut files = Vec::new();
    let mut total_bytes: u64 = 0;

    for pkg in &closure.packages {
        // Materialize filesystem entries
        for entry in &pkg.manifest.filesystem {
            let target = overlay_root.join(entry.path.trim_start_matches('/'));
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            if let Some(cached) = cache.get(&entry.artifact.digest) {
                std::fs::copy(&cached, &target).map_err(|e| e.to_string())?;
            } else {
                std::fs::write(&target, b"").map_err(|e| e.to_string())?;
            }
            #[cfg(unix)]
            if entry.mode & 0o111 != 0 {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&target, std::fs::Permissions::from_mode(entry.mode));
            }
            let size = std::fs::metadata(&target).map(|m| m.len()).unwrap_or(0);
            total_bytes += size;
            files.push(OverlayFile { path: entry.path.clone(), digest: entry.artifact.digest.clone(), size, mode: entry.mode });
        }

        // Materialize component binaries at their entrypoint paths
        for ep in &pkg.manifest.entrypoints {
            if !ep.path.is_empty() {
                let target = overlay_root.join(ep.path.trim_start_matches('/'));
                if let Some(parent) = target.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                // Find the component artifact
                if let Some(comp) = pkg.manifest.components.iter().find(|c| c.name == ep.component) {
                    if let Some(cached) = cache.get(&comp.artifact.digest) {
                        std::fs::copy(&cached, &target).map_err(|e| e.to_string())?;
                    } else {
                        std::fs::write(&target, b"").map_err(|e| e.to_string())?;
                    }
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        let _ = std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755));
                    }
                    let size = std::fs::metadata(&target).map(|m| m.len()).unwrap_or(0);
                    total_bytes += size;
                    files.push(OverlayFile { path: ep.path.clone(), digest: comp.artifact.digest.clone(), size, mode: 0o755 });
                }
            }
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

    fn test_bundle(name: &str, kind: PackageKind) -> BundleManifest {
        BundleManifest {
            name: name.into(),
            version: "1.0.0".into(),
            kind,
            description: String::new(),
            components: vec![BundleComponent {
                name: name.into(),
                artifact: ArtifactRef {
                    digest: format!("blake3:{}", blake3::hash(name.as_bytes()).to_hex()),
                    size: 100,
                    media_type: "application/wasm".into(),
                    sources: Vec::new(),
                },
                wit_world: String::new(),
            }],
            entrypoints: vec![Entrypoint {
                name: name.into(),
                component: name.into(),
                path: format!("/bin/{}", name),
                args: Vec::new(),
            }],
            requires: vec!["wasi:filesystem".into()],
            provides: Vec::new(),
            filesystem: Vec::new(),
            default_capabilities: None,
            dependencies: Vec::new(),
            identity: None,
        }
    }

    #[test]
    fn install_and_resolve() {
        let dir = std::env::temp_dir().join("wm-bundle-test");
        let _ = std::fs::remove_dir_all(&dir);
        let mut store = PackageStore::new(dir.clone());

        store.install(&test_bundle("ssh-client", PackageKind::Application)).unwrap();
        let closure = resolve_closure(&store, &["ssh-client"]).unwrap();
        assert_eq!(closure.packages.len(), 1);
        assert_eq!(closure.total_components, 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_with_deps() {
        let dir = std::env::temp_dir().join("wm-bundle-deps");
        let _ = std::fs::remove_dir_all(&dir);
        let mut store = PackageStore::new(dir.clone());

        store.install(&test_bundle("git-component", PackageKind::Component)).unwrap();
        let mut app = test_bundle("claude-code", PackageKind::Application);
        app.dependencies.push(PackageDep { name: "git-component".into(), version: ">=1.0.0".into(), kind: None });
        store.install(&app).unwrap();

        let closure = resolve_closure(&store, &["claude-code"]).unwrap();
        assert_eq!(closure.packages.len(), 2);
        assert_eq!(closure.packages[0].manifest.name, "git-component"); // dep first
        assert_eq!(closure.packages[1].manifest.name, "claude-code");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn materialize_creates_entrypoints() {
        let pkg_dir = std::env::temp_dir().join("wm-bundle-mat-store");
        let overlay_dir = std::env::temp_dir().join("wm-bundle-mat-overlay");
        let cache_dir = std::env::temp_dir().join("wm-bundle-mat-cache");
        for d in [&pkg_dir, &overlay_dir, &cache_dir] { let _ = std::fs::remove_dir_all(d); }

        let mut store = PackageStore::new(pkg_dir.clone());
        store.install(&test_bundle("hello", PackageKind::Application)).unwrap();
        let closure = resolve_closure(&store, &["hello"]).unwrap();
        let cache = DaemonCache::new(cache_dir.clone());

        let overlay = materialize_overlay(&closure, &cache, &overlay_dir).unwrap();
        assert_eq!(overlay.overlay_id, closure.closure_id);
        assert!(overlay_dir.join("bin/hello").exists());

        for d in [&pkg_dir, &overlay_dir, &cache_dir] { let _ = std::fs::remove_dir_all(d); }
    }
}
