//! Rust structs mirroring `tegmentum:manifest/types` records, with
//! serde derives.
//!
//! The composition description is described by
//! `wit/deps/tegmentum-manifest/types.wit`. This module is one
//! **source** of that description — a baked-in JSON file reader —
//! in the sense of `tegmentum:manifest/source.wit`. YAML, XML, a
//! database query, or a wasm component that computes the manifest
//! at call time are all equally valid sources; the runner accepts
//! a `deployment-manifest` record and doesn't care where it came
//! from.
//!
//! Follows the schema in `types.wit` verbatim — field names,
//! optionality, defaults. If the WIT changes, this file changes;
//! keep them in sync.
//!
//! Design principle: every non-required field has a serde default so
//! JSON authors can omit it. Absent field → default → runner treats it
//! as "unopinionated / safe."

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

// -----------------------------------------------------------------------------
// Record types
// -----------------------------------------------------------------------------

/// A content-addressed component artifact. See
/// `tegmentum:manifest/types.component-ref`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComponentRef {
    /// Content digest — `"<algo>:<hex>"`. Verified against the
    /// referenced bytes at runner startup.
    pub digest: String,

    /// Optional human-readable label. Never dispatched on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,

    /// Optional informational note about what interface this
    /// component satisfies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub satisfies: Option<String>,

    /// Where to find the bytes on disk. Not part of the WIT record —
    /// the WIT is storage-agnostic — but a JSON manifest on disk
    /// needs to point at the actual file. Alternative: a separate
    /// artifact-resolver interface. For MVP the manifest carries a
    /// path directly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
}

/// A workload artifact.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkloadRef {
    pub digest: String,

    /// Name the runtime layer uses to fetch this via
    /// `host:bootstrap.get-artifact(name)`.
    #[serde(rename = "artifact-name")]
    pub artifact_name: String,

    /// Caps this workload requests. Absent → `[]`.
    #[serde(default, rename = "requested-caps")]
    pub requested_caps: Vec<Capability>,

    /// Path to the workload file on disk. See note on
    /// `ComponentRef::path`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
}

/// A capability grant — mirrors `tegmentum:runtime/types.capability`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Capability {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
}

/// One composition step. Mirrors `plug-step`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlugStep {
    #[serde(rename = "plug-digest")]
    pub plug_digest: String,
    #[serde(rename = "socket-digest")]
    pub socket_digest: String,
    #[serde(rename = "output-digest")]
    pub output_digest: String,
}

/// A wasi:filesystem preopen — see `tegmentum:manifest/types.preopen`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Preopen {
    #[serde(rename = "host-path")]
    pub host_path: PathBuf,
    #[serde(rename = "guest-path")]
    pub guest_path: String,
}

/// Composition step variant. `plug` is the only shape today.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CompositionStep {
    Plug(PlugStep),
}

/// The full manifest — mirrors `tegmentum:manifest/types.deployment-manifest`.
///
/// Three required fields (control-plane, controller, target).
/// Everything else defaults to a safe empty/absent value.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeploymentManifest {
    /// The component that runs the target. Exports
    /// `tegmentum:runtime/control`. Required.
    #[serde(rename = "control-plane")]
    pub control_plane: ComponentRef,

    /// The admission gate. Exports `tegmentum:admission/control`.
    /// A trivial allow-all controller is a valid choice — policy
    /// is never absent, just sometimes permissive. Required.
    pub controller: ComponentRef,

    /// The component to run. Required.
    pub target: ComponentRef,

    // --- Optional ---
    /// Human-readable label. Absent → runner falls back to
    /// `target.digest` in logs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none", rename = "schema-version")]
    pub schema_version: Option<String>,

    /// Additional components referenced by `composition` steps —
    /// intermediate composers, plug/socket inputs. Each entry maps
    /// a content digest to a filesystem path. Not tied to a
    /// specific role.
    #[serde(default)]
    pub components: Vec<ComponentRef>,

    #[serde(default)]
    pub composition: Vec<CompositionStep>,

    #[serde(default)]
    pub workloads: Vec<WorkloadRef>,

    #[serde(default, rename = "caps-granted")]
    pub caps_granted: Vec<Capability>,

    /// wasi:filesystem preopens. Runner MUST establish these before
    /// instantiating the target. Absent → `[]` → no preopens.
    #[serde(default)]
    pub preopens: Vec<Preopen>,

    /// Backend features required for this manifest to run. Runner
    /// consults `tegmentum:runtime/info.get-info` after loading the
    /// control-plane and refuses to proceed if any listed feature
    /// is missing. Absent → `[]` → runs against any backend.
    #[serde(default, rename = "required-features")]
    pub required_features: Vec<String>,

    #[serde(default)]
    pub metadata: Vec<(String, String)>,

    #[serde(default, skip_serializing_if = "Option::is_none", rename = "manifest-digest")]
    pub manifest_digest: Option<String>,
}

impl DeploymentManifest {
    /// Best-effort human-readable label — the manifest's `name` if
    /// present, else the target's digest.
    pub fn label(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.target.digest)
    }
}

// -----------------------------------------------------------------------------
// Loader
// -----------------------------------------------------------------------------

impl DeploymentManifest {
    /// Read a manifest from a JSON file. Paths inside the manifest are
    /// resolved relative to the JSON file's directory so a manifest
    /// can be moved around without breaking its references.
    pub fn from_json_file(path: &Path) -> anyhow::Result<Self> {
        let bytes = std::fs::read(path).map_err(|e| {
            anyhow::anyhow!("reading manifest {}: {e}", path.display())
        })?;
        let mut manifest: DeploymentManifest = serde_json::from_slice(&bytes)
            .map_err(|e| anyhow::anyhow!("parsing manifest {}: {e}", path.display()))?;

        // Resolve relative paths against the manifest's parent dir.
        let base = path
            .parent()
            .ok_or_else(|| anyhow::anyhow!("manifest path has no parent: {}", path.display()))?
            .to_path_buf();
        resolve_paths(&mut manifest, &base);
        Ok(manifest)
    }

    /// Verify a `ComponentRef`'s declared digest against the bytes on
    /// disk. Returns Ok(()) if the digest matches OR the ref has no
    /// path (which means the component is expected to be materialized
    /// by a composition step — the composition machinery does its own
    /// output-digest verification). Errors if the file is present but
    /// hashes to a different value.
    pub fn verify_digest(component: &ComponentRef) -> anyhow::Result<()> {
        let Some(path) = component.path.as_ref() else {
            return Ok(());
        };
        let bytes = std::fs::read(path).map_err(|e| {
            anyhow::anyhow!("reading {} for digest verification: {e}", path.display())
        })?;
        let observed = blake3_of(&bytes);
        if observed == component.digest {
            Ok(())
        } else {
            Err(anyhow::anyhow!(
                "digest mismatch for {}: manifest declares {}, bytes hash to {}",
                path.display(),
                component.digest,
                observed
            ))
        }
    }
}

fn resolve_paths(manifest: &mut DeploymentManifest, base: &Path) {
    resolve_component(&mut manifest.control_plane, base);
    resolve_component(&mut manifest.controller, base);
    resolve_component(&mut manifest.target, base);
    for c in &mut manifest.components {
        resolve_component(c, base);
    }
    for w in &mut manifest.workloads {
        if let Some(p) = &w.path {
            if p.is_relative() {
                w.path = Some(base.join(p));
            }
        }
    }
    for p in &mut manifest.preopens {
        if p.host_path.is_relative() {
            p.host_path = base.join(&p.host_path);
        }
    }
}

fn resolve_component(c: &mut ComponentRef, base: &Path) {
    if let Some(p) = &c.path {
        if p.is_relative() {
            c.path = Some(base.join(p));
        }
    }
}

/// Compute `"blake3:<hex>"` for a byte slice. Convention used by
/// digest strings throughout tegmentum.
pub fn blake3_of(bytes: &[u8]) -> String {
    format!("blake3:{}", blake3::hash(bytes).to_hex())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minimal_manifest_parses() {
        let json = r#"{
            "control-plane": { "digest": "blake3:cp" },
            "controller":    { "digest": "blake3:ac" },
            "target":        { "digest": "blake3:t" }
        }"#;
        let m: DeploymentManifest = serde_json::from_str(json).unwrap();
        assert_eq!(m.control_plane.digest, "blake3:cp");
        assert_eq!(m.controller.digest, "blake3:ac");
        assert_eq!(m.target.digest, "blake3:t");
        assert!(m.name.is_none());
        assert!(m.composition.is_empty());
        assert!(m.workloads.is_empty());
        assert!(m.caps_granted.is_empty());
    }

    #[test]
    fn minimal_missing_control_plane_fails() {
        let json = r#"{ "controller": {"digest":"blake3:ac"}, "target": {"digest":"blake3:t"} }"#;
        assert!(serde_json::from_str::<DeploymentManifest>(json).is_err());
    }

    #[test]
    fn minimal_missing_controller_fails() {
        let json = r#"{ "control-plane": {"digest":"blake3:cp"}, "target": {"digest":"blake3:t"} }"#;
        assert!(serde_json::from_str::<DeploymentManifest>(json).is_err());
    }

    #[test]
    fn minimal_missing_target_fails() {
        let json = r#"{ "control-plane": {"digest":"blake3:cp"}, "controller": {"digest":"blake3:ac"} }"#;
        assert!(serde_json::from_str::<DeploymentManifest>(json).is_err());
    }

    #[test]
    fn label_falls_back_to_target_digest() {
        let json = r#"{
            "control-plane": {"digest":"blake3:cp"},
            "controller":    {"digest":"blake3:ac"},
            "target":        {"digest":"blake3:t"}
        }"#;
        let m: DeploymentManifest = serde_json::from_str(json).unwrap();
        assert_eq!(m.label(), "blake3:t");
    }

    #[test]
    fn full_manifest_parses() {
        let json = r#"{
            "control-plane": { "digest": "blake3:cp" },
            "controller":    { "digest": "blake3:ac" },
            "target":        { "digest": "blake3:t", "name": "target" },
            "name": "full",
            "schema-version": "0.1.0",
            "composition": [
                { "plug": { "plug-digest": "blake3:p", "socket-digest": "blake3:s", "output-digest": "blake3:o" } }
            ],
            "workloads": [
                { "digest": "blake3:w", "artifact-name": "workload", "requested-caps": [{"name": "wasi-p2"}] }
            ],
            "caps-granted": [{"name": "component"}, {"name": "wasi:filesystem", "scope": "/data"}],
            "metadata": [["tenant", "acme"], ["env", "prod"]]
        }"#;
        let m: DeploymentManifest = serde_json::from_str(json).unwrap();
        assert_eq!(m.name.as_deref(), Some("full"));
        assert_eq!(m.composition.len(), 1);
        assert_eq!(m.workloads.len(), 1);
        assert_eq!(m.workloads[0].requested_caps.len(), 1);
        assert_eq!(m.caps_granted.len(), 2);
        assert_eq!(m.caps_granted[1].scope.as_deref(), Some("/data"));
        assert_eq!(m.metadata.len(), 2);
        assert_eq!(m.label(), "full");
    }
}
