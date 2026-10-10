//! Stage A dependency preparation (follow-up track H, design brief §11).
//!
//! The MXC sandbox runs with `--offline` + no network; dependencies
//! must be prepared ahead of time by a separate stage with its own
//! controlled network access. This crate owns:
//!
//! - Parsing a `Cargo.lock` into a `(name, version, checksum)` list
//! - Verifying checksums against the registry (future: fetch to a
//!   staging dir)
//! - Computing a `DependencySnapshot` digest the sandbox cites in
//!   its `BuildProvenance`
//!
//! The fetch + registry mirroring is explicitly out of this scope
//! (needs an HTTP client + registry credentials). This MVP crate
//! ships the parser + snapshot digest; the fetch service follows
//! in a later arc.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LockedPackage {
    pub name: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checksum: Option<String>,
    /// Source URL / registry identifier. `None` for path-dep crates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

/// Immutable snapshot the sandbox mounts read-only. The digest covers
/// every (name, version, checksum) triple in sorted order so two
/// snapshots of the same lockfile hash to the same value.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DependencySnapshot {
    pub packages: Vec<LockedPackage>,
    pub digest: String,
}

#[derive(Debug, thiserror::Error)]
pub enum DepsError {
    #[error("io reading {path}: {source}")]
    Io {
        path: std::path::PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("toml parse: {0}")]
    Toml(String),
    #[error("Cargo.lock version {0} is not supported; this crate reads v3")]
    UnsupportedLockVersion(u32),
    #[error("lockfile missing `[[package]]` entries")]
    EmptyLockfile,
}

/// Parse a `Cargo.lock` (v3+ format) from disk.
pub fn parse_lockfile(path: &Path) -> Result<Vec<LockedPackage>, DepsError> {
    let bytes = std::fs::read(path).map_err(|e| DepsError::Io {
        path: path.to_path_buf(),
        source: e,
    })?;
    let text = String::from_utf8_lossy(&bytes);
    let value: toml::Value = toml::from_str(&text).map_err(|e| DepsError::Toml(e.to_string()))?;
    let version = value
        .get("version")
        .and_then(|v| v.as_integer())
        .unwrap_or(3) as u32;
    if version < 3 {
        return Err(DepsError::UnsupportedLockVersion(version));
    }
    let packages = value
        .get("package")
        .and_then(|p| p.as_array())
        .ok_or(DepsError::EmptyLockfile)?;
    if packages.is_empty() {
        return Err(DepsError::EmptyLockfile);
    }
    let mut out = Vec::with_capacity(packages.len());
    for p in packages {
        let name = p.get("name").and_then(|v| v.as_str()).unwrap_or_default().to_string();
        let version = p.get("version").and_then(|v| v.as_str()).unwrap_or_default().to_string();
        let checksum = p.get("checksum").and_then(|v| v.as_str()).map(|s| s.to_string());
        let source = p.get("source").and_then(|v| v.as_str()).map(|s| s.to_string());
        if name.is_empty() || version.is_empty() {
            continue;
        }
        out.push(LockedPackage {
            name,
            version,
            checksum,
            source,
        });
    }
    out.sort_by(|a, b| (a.name.as_str(), a.version.as_str()).cmp(&(b.name.as_str(), b.version.as_str())));
    Ok(out)
}

/// Build a snapshot from a parsed package list. Digest is sha256
/// over the sorted (name, version, checksum.unwrap_or("")) triples
/// joined with `\0`.
pub fn make_snapshot(packages: Vec<LockedPackage>) -> DependencySnapshot {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    for p in &packages {
        hasher.update(p.name.as_bytes());
        hasher.update(b"\0");
        hasher.update(p.version.as_bytes());
        hasher.update(b"\0");
        hasher.update(p.checksum.as_deref().unwrap_or("").as_bytes());
        hasher.update(b"\n");
    }
    let digest = format!("sha256:{:x}", hasher.finalize());
    DependencySnapshot { packages, digest }
}

/// Convenience: parse `Cargo.lock` + build a snapshot in one call.
pub fn snapshot_from_lockfile(path: &Path) -> Result<DependencySnapshot, DepsError> {
    let packages = parse_lockfile(path)?;
    Ok(make_snapshot(packages))
}

/// Group packages by source for a future fetch service — the fetch
/// stage walks this map to pull each (source, name, version) tuple.
pub fn group_by_source(packages: &[LockedPackage]) -> BTreeMap<String, Vec<&LockedPackage>> {
    let mut out: BTreeMap<String, Vec<&LockedPackage>> = BTreeMap::new();
    for p in packages {
        let key = p.source.clone().unwrap_or_else(|| "<path>".to_string());
        out.entry(key).or_default().push(p);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const V3_LOCK: &str = r#"version = 3

[[package]]
name = "foo"
version = "1.2.3"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "aaaa"

[[package]]
name = "bar"
version = "0.1.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "bbbb"

[[package]]
name = "my-local"
version = "0.0.1"
"#;

    fn write_lock(contents: &str) -> tempfile::NamedTempFile {
        let mut f = tempfile::NamedTempFile::new().unwrap();
        f.write_all(contents.as_bytes()).unwrap();
        f
    }

    #[test]
    fn parse_v3_lockfile_sorts_and_includes_all() {
        let f = write_lock(V3_LOCK);
        let pkgs = parse_lockfile(f.path()).unwrap();
        assert_eq!(pkgs.len(), 3);
        // Sorted by (name, version).
        assert_eq!(pkgs[0].name, "bar");
        assert_eq!(pkgs[1].name, "foo");
        assert_eq!(pkgs[2].name, "my-local");
        assert_eq!(pkgs[0].checksum.as_deref(), Some("bbbb"));
        assert!(pkgs[2].checksum.is_none(), "path dep has no checksum");
    }

    #[test]
    fn snapshot_is_deterministic() {
        let f = write_lock(V3_LOCK);
        let a = snapshot_from_lockfile(f.path()).unwrap();
        let b = snapshot_from_lockfile(f.path()).unwrap();
        assert_eq!(a.digest, b.digest);
        assert!(a.digest.starts_with("sha256:"));
    }

    #[test]
    fn snapshot_digest_changes_with_package_set() {
        let a = make_snapshot(vec![LockedPackage {
            name: "a".into(),
            version: "1".into(),
            checksum: Some("x".into()),
            source: None,
        }]);
        let b = make_snapshot(vec![LockedPackage {
            name: "a".into(),
            version: "2".into(),
            checksum: Some("x".into()),
            source: None,
        }]);
        assert_ne!(a.digest, b.digest);
    }

    #[test]
    fn group_by_source_separates_registry_and_path() {
        let f = write_lock(V3_LOCK);
        let pkgs = parse_lockfile(f.path()).unwrap();
        let g = group_by_source(&pkgs);
        assert!(g.contains_key("registry+https://github.com/rust-lang/crates.io-index"));
        assert!(g.contains_key("<path>"));
        assert_eq!(g["<path>"].len(), 1);
    }

    #[test]
    fn parse_v2_lockfile_rejected() {
        let f = write_lock("version = 2\n[[package]]\nname = \"x\"\nversion = \"1\"\n");
        let err = parse_lockfile(f.path()).unwrap_err();
        assert!(matches!(err, DepsError::UnsupportedLockVersion(2)));
    }

    #[test]
    fn parse_empty_lockfile_errors() {
        let f = write_lock("version = 3\n");
        let err = parse_lockfile(f.path()).unwrap_err();
        assert!(matches!(err, DepsError::EmptyLockfile));
    }

    #[test]
    fn io_error_on_missing_file() {
        let err = parse_lockfile(Path::new("/nonexistent/Cargo.lock")).unwrap_err();
        assert!(matches!(err, DepsError::Io { .. }));
    }
}
