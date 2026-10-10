//! Stage A dependency preparation (follow-up track H, design brief §11).
//!
//! Feature flags:
//! - default: parser + snapshot + vendor-dir helpers (no network).
//! - `fetch`: adds the [`fetch::CrateFetcher`] crates.io client
//!   (reqwest + tokio).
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

#[cfg(feature = "fetch")]
pub mod fetch;

#[cfg(feature = "serve")]
pub mod serve;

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
    parse_lockfile_bytes(&bytes)
}

/// Parse a `Cargo.lock` (v3+ format) from an in-memory byte buffer.
/// Used by the HTTP service to accept a lockfile from a request body
/// without a disk round-trip.
pub fn parse_lockfile_bytes(bytes: &[u8]) -> Result<Vec<LockedPackage>, DepsError> {
    let text = String::from_utf8_lossy(bytes);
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

/// Alias for [`make_snapshot`] — reads naturally in HTTP service
/// code (`snapshot_from_packages(parsed)`), matching the
/// `snapshot_from_lockfile` + `snapshot_from_vendor_dir` naming
/// pattern.
pub fn snapshot_from_packages(packages: Vec<LockedPackage>) -> DependencySnapshot {
    make_snapshot(packages)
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

/// H-full-slice-1 — adapt the output of `cargo vendor` into a
/// DependencySnapshot without touching the network.
///
/// `cargo vendor` writes a `vendor/` tree where each immediate
/// subdirectory is a crate's extracted source + a
/// `.cargo-checksum.json` recording the registry's sha256 of the
/// original `.crate` tarball. We walk that tree, read the
/// `(name, version, package)` triple from each crate's `Cargo.toml`
/// + the "package" sha256 from `.cargo-checksum.json`, and build a
/// `DependencySnapshot`. The resulting digest matches
/// `snapshot_from_lockfile` on the same lockfile iff the vendor dir
/// was produced from that same lockfile.
///
/// Operators run `cargo vendor` on the host network, then pass the
/// resulting dir into the sandbox read-only — this function is how
/// the sandbox-side cargo-service verifies and records what it saw.
pub fn snapshot_from_vendor_dir(vendor_dir: &Path) -> Result<DependencySnapshot, DepsError> {
    if !vendor_dir.is_dir() {
        return Err(DepsError::Io {
            path: vendor_dir.to_path_buf(),
            source: std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "vendor dir does not exist or is not a directory",
            ),
        });
    }
    let mut packages = Vec::new();
    let entries = std::fs::read_dir(vendor_dir).map_err(|e| DepsError::Io {
        path: vendor_dir.to_path_buf(),
        source: e,
    })?;
    for entry in entries {
        let entry = entry.map_err(|e| DepsError::Io {
            path: vendor_dir.to_path_buf(),
            source: e,
        })?;
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let cargo_toml = dir.join("Cargo.toml");
        let checksum_json = dir.join(".cargo-checksum.json");
        if !cargo_toml.is_file() || !checksum_json.is_file() {
            // Not a crate dir — skip.
            continue;
        }
        let cargo_bytes =
            std::fs::read_to_string(&cargo_toml).map_err(|e| DepsError::Io {
                path: cargo_toml.clone(),
                source: e,
            })?;
        let cargo: toml::Value =
            toml::from_str(&cargo_bytes).map_err(|e| DepsError::Toml(e.to_string()))?;
        let name = cargo
            .get("package")
            .and_then(|p| p.get("name"))
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let version = cargo
            .get("package")
            .and_then(|p| p.get("version"))
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        if name.is_empty() || version.is_empty() {
            continue;
        }
        // `.cargo-checksum.json` has shape {"files": {...}, "package": "<sha256>"}.
        let checksum_bytes =
            std::fs::read_to_string(&checksum_json).map_err(|e| DepsError::Io {
                path: checksum_json.clone(),
                source: e,
            })?;
        let checksum_val: serde_json::Value = serde_json::from_str(&checksum_bytes)
            .map_err(|e| DepsError::Toml(format!("{}: {e}", checksum_json.display())))?;
        let checksum = checksum_val
            .get("package")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        packages.push(LockedPackage {
            name,
            version,
            checksum,
            // Vendored crates lose their source URL. Record a
            // sentinel so group_by_source can bucket them.
            source: Some("vendor".to_string()),
        });
    }
    packages.sort_by(|a, b| {
        (a.name.as_str(), a.version.as_str()).cmp(&(b.name.as_str(), b.version.as_str()))
    });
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

    // ---- H-full-slice-1: snapshot_from_vendor_dir ----

    fn seed_vendored_crate(
        vendor: &Path,
        name: &str,
        version: &str,
        checksum: &str,
    ) {
        let crate_dir = vendor.join(name);
        std::fs::create_dir_all(&crate_dir).unwrap();
        std::fs::write(
            crate_dir.join("Cargo.toml"),
            format!(
                r#"[package]
name = "{name}"
version = "{version}"
edition = "2021"
"#
            ),
        )
        .unwrap();
        std::fs::write(
            crate_dir.join(".cargo-checksum.json"),
            format!(
                r#"{{"files": {{}}, "package": "{checksum}"}}"#
            ),
        )
        .unwrap();
    }

    #[test]
    fn snapshot_from_vendor_dir_reads_crates_and_sorts() {
        let dir = tempfile::tempdir().unwrap();
        seed_vendored_crate(dir.path(), "serde", "1.0.0", "aaaa");
        seed_vendored_crate(dir.path(), "aho-corasick", "1.1.0", "bbbb");
        let snap = snapshot_from_vendor_dir(dir.path()).unwrap();
        assert_eq!(snap.packages.len(), 2);
        assert_eq!(snap.packages[0].name, "aho-corasick");
        assert_eq!(snap.packages[1].name, "serde");
        assert_eq!(snap.packages[0].checksum.as_deref(), Some("bbbb"));
        assert_eq!(snap.packages[1].source.as_deref(), Some("vendor"));
        assert!(snap.digest.starts_with("sha256:"));
    }

    #[test]
    fn snapshot_from_vendor_dir_skips_non_crate_subdirs() {
        let dir = tempfile::tempdir().unwrap();
        seed_vendored_crate(dir.path(), "real-crate", "0.1.0", "aaaa");
        // Non-crate subdir — no Cargo.toml.
        std::fs::create_dir_all(dir.path().join("not-a-crate")).unwrap();
        std::fs::write(dir.path().join("not-a-crate/README.md"), "nothing").unwrap();
        let snap = snapshot_from_vendor_dir(dir.path()).unwrap();
        assert_eq!(snap.packages.len(), 1);
        assert_eq!(snap.packages[0].name, "real-crate");
    }

    #[test]
    fn snapshot_from_vendor_dir_errors_when_missing() {
        let err =
            snapshot_from_vendor_dir(Path::new("/nonexistent/vendor/dir")).unwrap_err();
        assert!(matches!(err, DepsError::Io { .. }));
    }

    #[test]
    fn snapshot_from_vendor_dir_omits_crate_without_checksum() {
        let dir = tempfile::tempdir().unwrap();
        // Full crate.
        seed_vendored_crate(dir.path(), "good", "1.0.0", "aaaa");
        // Half-vendored crate (Cargo.toml but no .cargo-checksum.json).
        let bad = dir.path().join("bad");
        std::fs::create_dir_all(&bad).unwrap();
        std::fs::write(
            bad.join("Cargo.toml"),
            "[package]\nname=\"bad\"\nversion=\"0.1.0\"\nedition=\"2021\"\n",
        )
        .unwrap();
        let snap = snapshot_from_vendor_dir(dir.path()).unwrap();
        // "bad" is skipped because it has no .cargo-checksum.json.
        assert_eq!(snap.packages.len(), 1);
        assert_eq!(snap.packages[0].name, "good");
    }
}
