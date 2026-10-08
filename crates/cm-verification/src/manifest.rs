//! Verification-manifest loading and validation.
//!
//! A manifest lives at
//! `verification/component-model/manifests/<id>.yaml` and declares a
//! contract's TLA+ specification, configurations, properties,
//! assumptions, implementation adapter, and verification policy. See
//! ADR-0037 and the YAML schema at
//! `verification/component-model/manifests/schema.json`.
//!
//! The loader resolves every property name against the referenced
//! TLA+ specification by scanning the module source for the
//! top-level operator definitions. Typos in property names surface
//! here, before TLC is ever invoked.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Errors returned by manifest loading or validation.
#[derive(Debug, Error)]
pub enum ManifestError {
    /// IO failure reading the manifest or a referenced file.
    #[error("io error on {path}: {source}")]
    Io {
        /// The file we were trying to read.
        path: PathBuf,
        /// Underlying IO error.
        #[source]
        source: std::io::Error,
    },

    /// YAML parse failure.
    #[error("yaml parse error in {path}: {source}")]
    Yaml {
        /// The manifest path.
        path: PathBuf,
        /// Underlying serde_yaml error.
        #[source]
        source: serde_yaml::Error,
    },

    /// Manifest declared a schema_version this build doesn't understand.
    #[error("unknown manifest schema_version {found} in {path} (this build accepts: 1)")]
    UnknownSchemaVersion {
        /// The version we found.
        found: u32,
        /// Manifest path.
        path: PathBuf,
    },

    /// The manifest's `specification` points to a file that doesn't
    /// exist or doesn't look like a TLA+ module.
    #[error("specification not found or not a .tla file: {spec}")]
    MissingSpec {
        /// The declared spec path (relative to the verification root).
        spec: PathBuf,
    },

    /// A named configuration points to a non-existent file.
    #[error("configuration '{name}' not found: {path}")]
    MissingConfig {
        /// Config name as declared.
        name: String,
        /// Resolved path we failed to find.
        path: PathBuf,
    },

    /// A property name doesn't resolve to a top-level operator in the
    /// referenced TLA+ module. This catches typos and renamed
    /// invariants before TLC does.
    #[error(
        "property '{property}' is not defined at the top level of {spec:?} \
         (define it in the module or remove it from the manifest)"
    )]
    UnknownProperty {
        /// The missing property.
        property: String,
        /// The spec we scanned.
        spec: PathBuf,
    },
}

/// Loaded, validated verification manifest.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    /// Schema version (currently always 1 after validation).
    pub schema_version: u32,
    /// Dotted contract identifier, e.g. `cm.resource-lifecycle`.
    pub id: String,
    /// Monotonic contract version.
    pub version: u32,
    /// Path to the TLA+ specification, relative to the verification root.
    pub specification: PathBuf,
    /// Named configuration files. Keys are tier names (`small`, `medium`, …).
    pub configurations: BTreeMap<String, PathBuf>,
    /// Declared properties.
    pub properties: Properties,
    /// Assumption names (resolved against the human contract docs).
    #[serde(default)]
    pub assumptions: Vec<String>,
    /// The implementation this contract maps to.
    pub implementation: Implementation,
    /// Verification policy per backend.
    pub verification: Verification,
    /// Canonical traces to replay as part of trace-replay verification.
    #[serde(default)]
    pub fixtures: Vec<PathBuf>,
}

/// Safety + liveness property names.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Properties {
    /// Safety property names (must correspond to module operators).
    pub safety: Vec<String>,
    /// Liveness property names.
    #[serde(default)]
    pub liveness: Vec<String>,
}

/// Where in the Rust tree this manifest's contract applies.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Implementation {
    /// Cargo package name. Spelled `crate` in YAML.
    #[serde(rename = "crate")]
    pub crate_name: String,
    /// Path to the crate's Cargo.toml, relative to the repo root.
    pub manifest: PathBuf,
    /// Adapter identifier recognized by `cm_verification::replay`.
    pub adapter: String,
}

/// Verification policy per backend.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Verification {
    /// Whether TLC must run.
    pub tlc: Policy,
    /// Whether Apalache must run.
    #[serde(default = "default_optional")]
    pub apalache: Policy,
    /// Whether the Rust replay step must run.
    pub trace_replay: Policy,
}

const fn default_optional() -> Policy {
    Policy::Optional
}

/// Per-backend policy knob.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Policy {
    /// Backend MUST run and MUST pass.
    Required,
    /// Backend runs if available; absence is not a failure.
    Optional,
    /// Backend MUST NOT run for this contract.
    Disabled,
}

/// Load and validate a manifest from a YAML file. The `root` is the
/// `verification/component-model/` directory; every path inside the
/// manifest is resolved against it.
///
/// # Errors
///
/// Returns [`ManifestError`] on any of: IO failure, YAML parse
/// failure, schema version mismatch, missing spec or configuration
/// file, or an invariant/property name that does not appear at the
/// top level of the referenced TLA+ module.
pub fn load(root: &Path, manifest_path: &Path) -> Result<Manifest, ManifestError> {
    let text = fs::read_to_string(manifest_path).map_err(|e| ManifestError::Io {
        path: manifest_path.to_path_buf(),
        source: e,
    })?;
    let manifest: Manifest = serde_yaml::from_str(&text).map_err(|e| ManifestError::Yaml {
        path: manifest_path.to_path_buf(),
        source: e,
    })?;
    if manifest.schema_version != 1 {
        return Err(ManifestError::UnknownSchemaVersion {
            found: manifest.schema_version,
            path: manifest_path.to_path_buf(),
        });
    }
    let spec_abs = root.join(&manifest.specification);
    let looks_like_tla = manifest
        .specification
        .extension()
        .map(|ext| ext == "tla")
        .unwrap_or(false);
    if !spec_abs.exists() || !looks_like_tla {
        return Err(ManifestError::MissingSpec {
            spec: manifest.specification.clone(),
        });
    }
    for (name, cfg) in &manifest.configurations {
        let cfg_abs = root.join(cfg);
        if !cfg_abs.exists() {
            return Err(ManifestError::MissingConfig {
                name: name.clone(),
                path: cfg_abs,
            });
        }
    }

    // Resolve property names against the TLA+ module. We scan for
    // top-level operator definitions ("Name ==" at column 0) rather
    // than parsing TLA+ grammar; a miss here is caught by TLC itself
    // at run time anyway, this is a fail-fast convenience.
    let spec_text = fs::read_to_string(&spec_abs).map_err(|e| ManifestError::Io {
        path: spec_abs.clone(),
        source: e,
    })?;
    let defined = defined_operators(&spec_text);
    for prop in manifest
        .properties
        .safety
        .iter()
        .chain(manifest.properties.liveness.iter())
    {
        if !defined.contains(prop) {
            return Err(ManifestError::UnknownProperty {
                property: prop.clone(),
                spec: manifest.specification.clone(),
            });
        }
    }

    Ok(manifest)
}

/// Extract the set of top-level operator names from a TLA+ module.
/// Only names defined at column zero with the `Name ==` or
/// `Name(args) ==` shape count. Not a complete parser; the only
/// consumer is manifest validation.
fn defined_operators(spec_text: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for line in spec_text.lines() {
        if !line.starts_with(|c: char| c.is_ascii_alphabetic()) {
            continue;
        }
        if !line.contains("==") {
            continue;
        }
        let head = line.split("==").next().unwrap_or(line);
        let name = head
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .next()
            .unwrap_or("");
        if !name.is_empty() {
            out.insert(name.to_string());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defined_operators_picks_up_top_level_names() {
        // Column zero gets picked up; indented definitions are skipped.
        let src = "Init == x = 0\nNext == x' = x + 1\n   Indented == TRUE\nSpec == Init /\\ [][Next]_<<x>>\n";
        let ops = defined_operators(src);
        assert!(ops.contains("Init"), "ops: {ops:?}");
        assert!(ops.contains("Next"));
        assert!(ops.contains("Spec"));
        assert!(!ops.contains("Indented"), "ops: {ops:?}");
    }

    #[test]
    fn load_rejects_unknown_schema_version() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let tla_dir = root.join("tla");
        std::fs::create_dir_all(&tla_dir).unwrap();
        std::fs::write(tla_dir.join("Dummy.tla"), "TypeOK == TRUE\n").unwrap();
        std::fs::write(tla_dir.join("Dummy.cfg"), "").unwrap();
        let manifest_path = root.join("m.yaml");
        std::fs::write(
            &manifest_path,
            "schema_version: 2\n\
             id: cm.x\n\
             version: 1\n\
             specification: tla/Dummy.tla\n\
             configurations:\n  small: tla/Dummy.cfg\n\
             properties:\n  safety: [TypeOK]\n\
             implementation:\n  crate: x\n  manifest: Cargo.toml\n  adapter: a\n\
             verification:\n  tlc: required\n  trace_replay: required\n",
        )
        .unwrap();
        let err = load(root, &manifest_path).unwrap_err();
        assert!(
            matches!(err, ManifestError::UnknownSchemaVersion { found: 2, .. }),
            "err: {err:?}"
        );
    }

    #[test]
    fn load_rejects_unknown_property() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let tla_dir = root.join("tla");
        std::fs::create_dir_all(&tla_dir).unwrap();
        std::fs::write(tla_dir.join("Dummy.tla"), "TypeOK == TRUE\n").unwrap();
        std::fs::write(tla_dir.join("Dummy.cfg"), "").unwrap();
        let manifest_path = root.join("m.yaml");
        std::fs::write(
            &manifest_path,
            "schema_version: 1\n\
             id: cm.x\n\
             version: 1\n\
             specification: tla/Dummy.tla\n\
             configurations:\n  small: tla/Dummy.cfg\n\
             properties:\n  safety: [NotDefined]\n\
             implementation:\n  crate: x\n  manifest: Cargo.toml\n  adapter: a\n\
             verification:\n  tlc: required\n  trace_replay: required\n",
        )
        .unwrap();
        let err = load(root, &manifest_path).unwrap_err();
        assert!(
            matches!(err, ManifestError::UnknownProperty { ref property, .. } if property == "NotDefined"),
            "err: {err:?}"
        );
    }

    #[test]
    fn load_accepts_valid_manifest() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let tla_dir = root.join("tla");
        std::fs::create_dir_all(&tla_dir).unwrap();
        std::fs::write(
            tla_dir.join("Dummy.tla"),
            "TypeOK == TRUE\nUniqueOwnership == TRUE\n",
        )
        .unwrap();
        std::fs::write(tla_dir.join("Dummy.cfg"), "").unwrap();
        let manifest_path = root.join("m.yaml");
        std::fs::write(
            &manifest_path,
            "schema_version: 1\n\
             id: cm.x\n\
             version: 1\n\
             specification: tla/Dummy.tla\n\
             configurations:\n  small: tla/Dummy.cfg\n\
             properties:\n  safety: [TypeOK, UniqueOwnership]\n\
             implementation:\n  crate: x\n  manifest: Cargo.toml\n  adapter: a\n\
             verification:\n  tlc: required\n  trace_replay: required\n",
        )
        .unwrap();
        let m = load(root, &manifest_path).expect("manifest loads");
        assert_eq!(m.id, "cm.x");
        assert_eq!(m.implementation.crate_name, "x");
        assert_eq!(m.verification.tlc, Policy::Required);
    }
}
