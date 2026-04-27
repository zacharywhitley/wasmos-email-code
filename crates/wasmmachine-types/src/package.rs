//! WasmMachine package format — semantic object for app identity.
//!
//! Packages declare what an app is, what it needs, and what it provides.
//! Overlays are the derived execution form. Users install packages;
//! WasmMachine resolves, verifies, seals, and materializes overlays.

use crate::artifact::ArtifactRef;

// ================================================================
// Package manifest
// ================================================================

/// A WasmMachine package — the authoring/distribution/trust unit.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PackageManifest {
    /// Package name (e.g., "ssh-client", "claude-code").
    pub name: String,
    /// Semantic version.
    pub version: String,
    /// Human-readable description.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,

    /// Artifacts this package provides.
    pub artifacts: Vec<PackageArtifact>,

    /// Interfaces this package requires from the machine.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires: Vec<String>,
    /// Interfaces this package provides.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub provides: Vec<String>,

    /// Named entrypoints (command name → path).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entrypoints: Vec<Entrypoint>,

    /// Default capability policy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<PackagePolicy>,

    /// Dependencies on other packages.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<PackageDep>,
}

/// An artifact within a package.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PackageArtifact {
    /// Artifact role: "component", "binary", "config", "data".
    pub role: String,
    /// Install path in the overlay filesystem.
    pub install_path: String,
    /// Content-addressed reference.
    pub artifact_ref: ArtifactRef,
}

/// A named entrypoint.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Entrypoint {
    /// Command name (e.g., "ssh").
    pub name: String,
    /// Path in the overlay (e.g., "/bin/ssh").
    pub path: String,
    /// Arguments to pass.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
}

/// Default capability policy for this package.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PackagePolicy {
    /// Capabilities this package requests by default.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub default_capabilities: Vec<String>,
    /// Whether network access is needed.
    #[serde(default)]
    pub network: bool,
    /// Whether terminal access is needed.
    #[serde(default)]
    pub terminal: bool,
    /// Whether filesystem write access is needed.
    #[serde(default)]
    pub filesystem_write: bool,
}

/// A dependency on another package.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PackageDep {
    /// Package name.
    pub name: String,
    /// Version constraint (semver range).
    pub version: String,
}

// ================================================================
// Package closure — resolved dependency graph
// ================================================================

/// A resolved package closure — the complete set of packages needed
/// to run an app, with all dependencies resolved and verified.
///
/// `closure_id = blake3(sorted package digests)`
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PackageClosure {
    /// Closure identity — hash of all resolved package digests.
    pub closure_id: String,
    /// Resolved packages (topologically sorted, deps before dependents).
    pub packages: Vec<ResolvedPackage>,
    /// Total artifact count.
    pub total_artifacts: u32,
    /// Total size in bytes.
    pub total_bytes: u64,
}

/// A package within a resolved closure.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ResolvedPackage {
    /// Package manifest.
    pub manifest: PackageManifest,
    /// Content digest of the manifest.
    pub manifest_digest: String,
    /// Whether all artifacts are verified.
    pub verified: bool,
}

impl PackageClosure {
    /// Compute the closure ID from the resolved packages.
    pub fn compute_id(packages: &[ResolvedPackage]) -> String {
        let mut digests: Vec<&str> = packages.iter()
            .map(|p| p.manifest_digest.as_str())
            .collect();
        digests.sort();
        let combined = digests.join("\n");
        format!("blake3:{}", blake3::hash(combined.as_bytes()).to_hex())
    }

    /// All artifact refs in the closure (for cache negotiation).
    pub fn all_artifact_refs(&self) -> Vec<&ArtifactRef> {
        self.packages.iter()
            .flat_map(|p| p.manifest.artifacts.iter().map(|a| &a.artifact_ref))
            .collect()
    }

    /// All required interfaces across all packages.
    pub fn all_required_interfaces(&self) -> Vec<String> {
        let mut interfaces: Vec<String> = self.packages.iter()
            .flat_map(|p| p.manifest.requires.iter().cloned())
            .collect();
        interfaces.sort();
        interfaces.dedup();
        interfaces
    }

    /// Aggregate capability policy.
    pub fn aggregate_policy(&self) -> PackagePolicy {
        let mut caps = Vec::new();
        let mut network = false;
        let mut terminal = false;
        let mut fs_write = false;

        for pkg in &self.packages {
            if let Some(ref policy) = pkg.manifest.policy {
                caps.extend(policy.default_capabilities.iter().cloned());
                network |= policy.network;
                terminal |= policy.terminal;
                fs_write |= policy.filesystem_write;
            }
        }
        caps.sort();
        caps.dedup();

        PackagePolicy {
            default_capabilities: caps,
            network,
            terminal,
            filesystem_write: fs_write,
        }
    }
}

// ================================================================
// Overlay — materialized filesystem (derived from closure)
// ================================================================

/// A materialized overlay — the cached execution form of a closure.
///
/// `overlay_id = closure_id` (deterministic derivation).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct OverlayManifest {
    /// Overlay identity (same as closure_id — derived, not independent).
    pub overlay_id: String,
    /// The closure this overlay was materialized from.
    pub closure_id: String,
    /// Files in the overlay.
    pub files: Vec<OverlayFile>,
    /// Root path on the host filesystem.
    pub root_path: String,
    /// Total materialized size.
    pub total_bytes: u64,
    /// When this overlay was materialized.
    pub materialized_at: u64,
}

/// A file in a materialized overlay.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct OverlayFile {
    /// Path in the overlay (e.g., "/bin/ssh").
    pub path: String,
    /// Content digest.
    pub digest: String,
    /// Size in bytes.
    pub size: u64,
    /// File mode (permissions).
    pub mode: u32,
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn test_package(name: &str, version: &str) -> PackageManifest {
        PackageManifest {
            name: name.into(),
            version: version.into(),
            description: String::new(),
            artifacts: vec![PackageArtifact {
                role: "binary".into(),
                install_path: format!("/bin/{}", name),
                artifact_ref: ArtifactRef {
                    digest: format!("blake3:{}", blake3::hash(name.as_bytes()).to_hex()),
                    size: 1024,
                    media_type: "application/wasm".into(),
                    sources: Vec::new(),
                },
            }],
            requires: vec!["wasi:filesystem".into()],
            provides: vec![],
            entrypoints: vec![Entrypoint {
                name: name.into(),
                path: format!("/bin/{}", name),
                args: Vec::new(),
            }],
            policy: Some(PackagePolicy {
                default_capabilities: vec!["filesystem.read".into()],
                network: false,
                terminal: true,
                filesystem_write: false,
            }),
            dependencies: Vec::new(),
        }
    }

    #[test]
    fn package_manifest_serializable() {
        let pkg = test_package("ssh-client", "1.0.0");
        let json = serde_json::to_string_pretty(&pkg).unwrap();
        let parsed: PackageManifest = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.name, "ssh-client");
        assert_eq!(parsed.version, "1.0.0");
        assert_eq!(parsed.entrypoints.len(), 1);
    }

    #[test]
    fn closure_id_deterministic() {
        let pkg = test_package("tool", "1.0.0");
        let resolved = ResolvedPackage {
            manifest_digest: format!("blake3:{}", blake3::hash(b"tool-manifest").to_hex()),
            manifest: pkg,
            verified: true,
        };
        let id1 = PackageClosure::compute_id(&[resolved.clone()]);
        let id2 = PackageClosure::compute_id(&[resolved]);
        assert_eq!(id1, id2);
    }

    #[test]
    fn closure_aggregates_policy() {
        let mut ssh = test_package("ssh", "1.0.0");
        ssh.policy = Some(PackagePolicy {
            default_capabilities: vec!["network.connect".into()],
            network: true,
            terminal: true,
            filesystem_write: false,
        });
        let mut editor = test_package("editor", "2.0.0");
        editor.policy = Some(PackagePolicy {
            default_capabilities: vec!["filesystem.write".into()],
            network: false,
            terminal: true,
            filesystem_write: true,
        });

        let closure = PackageClosure {
            closure_id: "test".into(),
            packages: vec![
                ResolvedPackage { manifest: ssh, manifest_digest: "a".into(), verified: true },
                ResolvedPackage { manifest: editor, manifest_digest: "b".into(), verified: true },
            ],
            total_artifacts: 2,
            total_bytes: 2048,
        };

        let policy = closure.aggregate_policy();
        assert!(policy.network);
        assert!(policy.terminal);
        assert!(policy.filesystem_write);
        assert!(policy.default_capabilities.contains(&"network.connect".into()));
        assert!(policy.default_capabilities.contains(&"filesystem.write".into()));
    }

    #[test]
    fn overlay_id_equals_closure_id() {
        let overlay = OverlayManifest {
            overlay_id: "blake3:abc".into(),
            closure_id: "blake3:abc".into(),
            files: Vec::new(),
            root_path: "/tmp/overlay".into(),
            total_bytes: 0,
            materialized_at: 0,
        };
        assert_eq!(overlay.overlay_id, overlay.closure_id);
    }
}
