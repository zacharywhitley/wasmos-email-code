//! Application Component Bundle — the WasmMachine package format.
//!
//! Three granularities:
//!   component package — one reusable wasm component/library/tool
//!   application package — runnable app with entrypoints and policy
//!   machine package — complete WasmMachine composition/profile
//!
//! The application package is the smallest independently runnable,
//! policy-declarative unit. It must answer:
//!   What runs? What files appear? What interfaces are required?
//!   What authority is requested? What dependencies are fixed?
//!   What identity is sealed?
//!
//! Pipeline: AppPackage → verified closure → materialized overlay → run

use crate::artifact::ArtifactRef;
use crate::capability::CapabilityManifest;

// ================================================================
// Package kind
// ================================================================

/// Package granularity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PackageKind {
    /// One reusable wasm component/library/tool.
    Component,
    /// Runnable app with entrypoints, policy, filesystem payload.
    Application,
    /// Complete WasmMachine composition/profile.
    Machine,
}

// ================================================================
// Bundle manifest
// ================================================================

/// Application Component Bundle manifest (.wmpkg).
///
/// The root manifest for a WasmMachine package — component, application,
/// or machine. Content-addressed and signable.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct BundleManifest {
    /// Package name (e.g., "ssh-client", "claude-code", "git-component").
    pub name: String,
    /// Semantic version.
    pub version: String,
    /// Package kind.
    pub kind: PackageKind,
    /// Human-readable description.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,

    /// WASM components in this bundle.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub components: Vec<BundleComponent>,

    /// Named entrypoints (only meaningful for Application and Machine kinds).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entrypoints: Vec<Entrypoint>,

    /// WIT interfaces this package requires.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires: Vec<String>,
    /// WIT interfaces this package provides.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub provides: Vec<String>,

    /// Filesystem payload — files installed into the overlay.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub filesystem: Vec<FileEntry>,

    /// Default capability/policy requests.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_capabilities: Option<CapabilityManifest>,

    /// Dependencies on other packages.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<PackageDep>,

    /// Identity metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<PackageIdentity>,
}

/// A WASM component within a bundle.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct BundleComponent {
    /// Component name (e.g., "ssh-client", "command-service").
    pub name: String,
    /// Content-addressed reference to the .wasm file.
    pub artifact: ArtifactRef,
    /// WIT world this component targets.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub wit_world: String,
}

/// A named entrypoint.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Entrypoint {
    /// Command name (e.g., "ssh", "claude").
    pub name: String,
    /// Component that implements this entrypoint.
    pub component: String,
    /// Path in the overlay filesystem (e.g., "/bin/ssh").
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    /// Default arguments.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
}

/// A file in the bundle's filesystem payload.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct FileEntry {
    /// Install path in the overlay (e.g., "/etc/ssh/ssh_config").
    pub path: String,
    /// Content-addressed reference.
    pub artifact: ArtifactRef,
    /// File mode (permissions). 0o755 for executables.
    #[serde(default = "default_mode")]
    pub mode: u32,
}

fn default_mode() -> u32 { 0o644 }

/// A dependency on another package.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PackageDep {
    /// Package name.
    pub name: String,
    /// Version constraint (semver range).
    pub version: String,
    /// Required package kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<PackageKind>,
}

/// Package identity metadata — for signing and verification.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PackageIdentity {
    /// Content digest of the manifest (computed, not user-supplied).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub digest: String,
    /// Author/publisher.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub author: String,
    /// Signature (detached, over the manifest digest).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    /// Signing key identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signing_key: Option<String>,
}

impl BundleManifest {
    /// Compute the content digest of this manifest.
    pub fn compute_digest(&self) -> String {
        let json = serde_json::to_string(self).unwrap_or_default();
        format!("blake3:{}", blake3::hash(json.as_bytes()).to_hex())
    }

    /// Seal the manifest — set the identity digest.
    pub fn seal(&mut self) {
        let digest = self.compute_digest();
        if self.identity.is_none() {
            self.identity = Some(PackageIdentity {
                digest: String::new(),
                author: String::new(),
                signature: None,
                signing_key: None,
            });
        }
        if let Some(ref mut id) = self.identity {
            id.digest = digest;
        }
    }

    /// All content-addressed refs in this bundle (for cache/transport).
    pub fn all_refs(&self) -> Vec<&ArtifactRef> {
        let mut refs: Vec<&ArtifactRef> = self.components.iter()
            .map(|c| &c.artifact)
            .collect();
        refs.extend(self.filesystem.iter().map(|f| &f.artifact));
        refs
    }

    /// Total size of all artifacts.
    pub fn total_size(&self) -> u64 {
        self.all_refs().iter().map(|r| r.size).sum()
    }
}

// ================================================================
// Package closure — resolved dependency graph
// ================================================================

/// A resolved package closure — all packages needed to run.
///
/// `closure_id = blake3(sorted manifest digests)`
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PackageClosure {
    pub closure_id: String,
    pub packages: Vec<ResolvedPackage>,
    pub total_components: u32,
    pub total_files: u32,
    pub total_bytes: u64,
}

/// A package within a resolved closure.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ResolvedPackage {
    pub manifest: BundleManifest,
    pub manifest_digest: String,
    pub verified: bool,
}

impl PackageClosure {
    pub fn compute_id(packages: &[ResolvedPackage]) -> String {
        let mut digests: Vec<&str> = packages.iter()
            .map(|p| p.manifest_digest.as_str())
            .collect();
        digests.sort();
        let combined = digests.join("\n");
        format!("blake3:{}", blake3::hash(combined.as_bytes()).to_hex())
    }

    /// All required WIT interfaces across all packages.
    pub fn all_required_interfaces(&self) -> Vec<String> {
        let mut interfaces: Vec<String> = self.packages.iter()
            .flat_map(|p| p.manifest.requires.iter().cloned())
            .collect();
        interfaces.sort();
        interfaces.dedup();
        interfaces
    }

    /// Aggregate default capabilities.
    pub fn aggregate_capabilities(&self) -> CapabilityManifest {
        let mut merged = CapabilityManifest::default();
        for pkg in &self.packages {
            if let Some(ref caps) = pkg.manifest.default_capabilities {
                merged.filesystem.extend(caps.filesystem.iter().cloned());
                merged.commands.extend(caps.commands.iter().cloned());
                merged.network.extend(caps.network.iter().cloned());
                merged.repository.extend(caps.repository.iter().cloned());
                merged.model.extend(caps.model.iter().cloned());
                merged.deny.extend(caps.deny.iter().cloned());
            }
        }
        merged.deny.sort();
        merged.deny.dedup();
        merged
    }
}

// ================================================================
// Overlay — materialized filesystem (derived from closure)
// ================================================================

/// A materialized overlay. `overlay_id = closure_id`.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct OverlayManifest {
    pub overlay_id: String,
    pub closure_id: String,
    pub files: Vec<OverlayFile>,
    pub root_path: String,
    pub total_bytes: u64,
    pub materialized_at: u64,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct OverlayFile {
    pub path: String,
    pub digest: String,
    pub size: u64,
    pub mode: u32,
}

// ================================================================
// Collection — a named set of packages (e.g., "openclaw")
// ================================================================

/// A package collection — named set of packages at pinned versions.
/// Resolves to a closure via the package store.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CollectionManifest {
    /// Collection name (e.g., "openclaw", "hermitcrab-devbox").
    pub name: String,
    /// Collection version.
    pub version: String,
    /// Packages in this collection.
    pub packages: Vec<CollectionEntry>,
    /// Description.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
}

/// An entry in a collection.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CollectionEntry {
    /// Package name.
    pub name: String,
    /// Pinned version.
    pub version: String,
    /// Package kind.
    pub kind: PackageKind,
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn test_artifact(name: &str) -> ArtifactRef {
        ArtifactRef {
            digest: format!("blake3:{}", blake3::hash(name.as_bytes()).to_hex()),
            size: 1024,
            media_type: "application/wasm".into(),
            sources: Vec::new(),
        }
    }

    #[test]
    fn ssh_client_bundle() {
        let bundle = BundleManifest {
            name: "ssh-client".into(),
            version: "1.0.0".into(),
            kind: PackageKind::Application,
            description: "SSH client for WasmMachine".into(),
            components: vec![BundleComponent {
                name: "ssh-client".into(),
                artifact: test_artifact("ssh-client.wasm"),
                wit_world: "wasi:cli/command".into(),
            }],
            entrypoints: vec![Entrypoint {
                name: "ssh".into(),
                component: "ssh-client".into(),
                path: "/bin/ssh".into(),
                args: Vec::new(),
            }],
            requires: vec![
                "wasi:cli".into(),
                "wasi:filesystem".into(),
                "wasi:sockets/tcp".into(),
                "wasmmachine:terminal".into(),
            ],
            provides: Vec::new(),
            filesystem: vec![FileEntry {
                path: "/etc/ssh/ssh_config".into(),
                artifact: test_artifact("ssh_config"),
                mode: 0o644,
            }],
            default_capabilities: None,
            dependencies: Vec::new(),
            identity: None,
        };

        let json = serde_json::to_string_pretty(&bundle).unwrap();
        let parsed: BundleManifest = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.name, "ssh-client");
        assert_eq!(parsed.kind, PackageKind::Application);
        assert_eq!(parsed.entrypoints.len(), 1);
        assert_eq!(parsed.requires.len(), 4);
        assert_eq!(parsed.all_refs().len(), 2); // wasm + config file
    }

    #[test]
    fn claude_code_bundle() {
        let bundle = BundleManifest {
            name: "claude-code".into(),
            version: "1.0.0".into(),
            kind: PackageKind::Application,
            description: "Claude Code agent".into(),
            components: vec![
                BundleComponent { name: "claude-code".into(), artifact: test_artifact("claude-code.wasm"), wit_world: String::new() },
                BundleComponent { name: "command-service".into(), artifact: test_artifact("command-service.wasm"), wit_world: String::new() },
                BundleComponent { name: "git-component".into(), artifact: test_artifact("git-component.wasm"), wit_world: String::new() },
            ],
            entrypoints: vec![Entrypoint {
                name: "claude".into(),
                component: "claude-code".into(),
                path: "/bin/claude".into(),
                args: Vec::new(),
            }],
            requires: vec![
                "filesystem.read".into(),
                "filesystem.write".into(),
                "network.fetch".into(),
                "repository.sync".into(),
                "command.exec".into(),
                "wasmmachine:ai/model-broker".into(),
                "wasmmachine:terminal".into(),
            ],
            provides: Vec::new(),
            filesystem: Vec::new(),
            default_capabilities: None,
            dependencies: vec![PackageDep {
                name: "git-component".into(),
                version: ">=1.0.0".into(),
                kind: Some(PackageKind::Component),
            }],
            identity: None,
        };

        assert_eq!(bundle.components.len(), 3);
        assert_eq!(bundle.requires.len(), 7);
        assert_eq!(bundle.total_size(), 3 * 1024); // 3 components
    }

    #[test]
    fn bundle_seal() {
        let mut bundle = BundleManifest {
            name: "test".into(),
            version: "0.1.0".into(),
            kind: PackageKind::Component,
            description: String::new(),
            components: Vec::new(),
            entrypoints: Vec::new(),
            requires: Vec::new(),
            provides: Vec::new(),
            filesystem: Vec::new(),
            default_capabilities: None,
            dependencies: Vec::new(),
            identity: None,
        };

        bundle.seal();
        assert!(bundle.identity.is_some());
        assert!(bundle.identity.as_ref().unwrap().digest.starts_with("blake3:"));
    }

    #[test]
    fn closure_deterministic() {
        let pkg = ResolvedPackage {
            manifest: BundleManifest {
                name: "a".into(),
                version: "1.0.0".into(),
                kind: PackageKind::Component,
                description: String::new(),
                components: Vec::new(),
                entrypoints: Vec::new(),
                requires: Vec::new(),
                provides: Vec::new(),
                filesystem: Vec::new(),
                default_capabilities: None,
                dependencies: Vec::new(),
                identity: None,
            },
            manifest_digest: "blake3:abc".into(),
            verified: true,
        };
        let id1 = PackageClosure::compute_id(&[pkg.clone()]);
        let id2 = PackageClosure::compute_id(&[pkg]);
        assert_eq!(id1, id2);
    }

    #[test]
    fn collection_manifest() {
        let collection = CollectionManifest {
            name: "openclaw".into(),
            version: "1.0.0".into(),
            description: "OpenClaw agent platform".into(),
            packages: vec![
                CollectionEntry { name: "openclaw.gateway".into(), version: "1.0.0".into(), kind: PackageKind::Application },
                CollectionEntry { name: "openclaw.skill.github".into(), version: "1.0.0".into(), kind: PackageKind::Component },
                CollectionEntry { name: "openclaw.skill.browser".into(), version: "1.0.0".into(), kind: PackageKind::Component },
            ],
        };

        let json = serde_json::to_string(&collection).unwrap();
        let parsed: CollectionManifest = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.packages.len(), 3);
    }

    #[test]
    fn three_granularities() {
        // Component: reusable library
        let _component = PackageKind::Component;
        // Application: runnable with entrypoints
        let _app = PackageKind::Application;
        // Machine: complete composition
        let _machine = PackageKind::Machine;
    }
}
