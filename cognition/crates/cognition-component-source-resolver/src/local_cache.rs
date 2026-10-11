//! Local-filesystem-backed [`SourceStore`].
//!
//! Component bytes live in a caller-supplied directory as
//! `.wasm` files.  The store's `id_to_filename` closure maps a
//! component id (e.g. `cognition:vision/palm-detect`) to a
//! filename inside the root (e.g. `palm-detect.wasm`).  The
//! default maps by taking the substring after the last `/` and
//! appending `.wasm` — customizable when a caller wants a
//! digest-based layout.
//!
//! Optional `expected_digests` map lets the store verify
//! SHA-256 of the fetched bytes against a caller-known digest;
//! a mismatch surfaces as an error rather than silently
//! shipping wrong bytes.

use crate::store::SourceStore;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use wasmos_runtime_api::ComponentSource;

/// Local-filesystem store.  Reads `component_id` → file path,
/// optionally verifies SHA-256 against a caller-known digest.
pub struct LocalCacheStore {
    root: PathBuf,
    /// Optional per-id digest verification map.  When present,
    /// the fetched bytes MUST hash to the corresponding entry;
    /// missing entries skip the check (permissive default).
    expected_digests: HashMap<String, String>,
    /// Optional id → filename mapper.  Falls back to the
    /// default `id → substring-after-last-/ + ".wasm"` when
    /// unset.
    id_to_filename: Option<Box<dyn Fn(&str) -> String + Send + Sync>>,
}

impl std::fmt::Debug for LocalCacheStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalCacheStore")
            .field("root", &self.root)
            .field("expected_digests", &self.expected_digests.len())
            .field("id_to_filename", &self.id_to_filename.is_some())
            .finish()
    }
}

impl LocalCacheStore {
    /// Construct with a root directory.  No digest verification
    /// by default.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            expected_digests: HashMap::new(),
            id_to_filename: None,
        }
    }

    /// Attach a set of expected SHA-256 digests keyed by
    /// component id.  Any component fetched whose id is a key
    /// in the map has its bytes verified; missing keys skip.
    pub fn with_expected_digests(mut self, digests: HashMap<String, String>) -> Self {
        self.expected_digests = digests;
        self
    }

    /// Attach a custom id → filename mapper.  When unset, the
    /// default maps by taking the substring after the last `/`
    /// and appending `.wasm`.
    pub fn with_id_to_filename<F>(mut self, mapper: F) -> Self
    where
        F: Fn(&str) -> String + Send + Sync + 'static,
    {
        self.id_to_filename = Some(Box::new(mapper));
        self
    }

    fn map_filename(&self, component_id: &str) -> String {
        if let Some(mapper) = &self.id_to_filename {
            mapper(component_id)
        } else {
            // Default leaf-extraction: split on `/` and `:`
            // so ids like `cognition:decode` and
            // `cognition:vision/palm-detect` both map to
            // sensible filenames (`decode.wasm` and
            // `palm-detect.wasm` respectively).
            let leaf = component_id
                .rsplit(|c: char| c == '/' || c == ':')
                .next()
                .unwrap_or(component_id);
            format!("{leaf}.wasm")
        }
    }

    fn verify_digest(&self, component_id: &str, bytes: &[u8]) -> Result<(), String> {
        let Some(expected) = self.expected_digests.get(component_id) else {
            return Ok(());
        };
        let mut hasher = Sha256::new();
        hasher.update(bytes);
        let actual: [u8; 32] = hasher.finalize().into();
        let actual_hex = hex(&actual);
        // Accept both bare hex and "sha256:HEX" forms.
        let expected_hex = expected
            .strip_prefix("sha256:")
            .unwrap_or(expected)
            .to_lowercase();
        if actual_hex == expected_hex {
            Ok(())
        } else {
            Err(format!(
                "digest mismatch for {component_id}: expected {expected}, got sha256:{actual_hex}",
            ))
        }
    }

    /// Resolve a component id to its on-disk `.wasm` path.
    /// Exposed for callers wanting to inspect the mapping
    /// without triggering a read.
    pub fn path_for(&self, component_id: &str) -> PathBuf {
        self.root.join(self.map_filename(component_id))
    }
}

fn hex(bytes: &[u8; 32]) -> String {
    let mut s = String::with_capacity(64);
    for b in bytes {
        use core::fmt::Write;
        let _ = write!(s, "{b:02x}");
    }
    s
}

impl SourceStore for LocalCacheStore {
    fn fetch(&self, component_id: &str) -> Result<ComponentSource, String> {
        let path = self.path_for(component_id);
        if !Path::new(&path).exists() {
            return Err(format!(
                "component `{component_id}` not found at {}",
                path.display(),
            ));
        }
        let bytes = std::fs::read(&path)
            .map_err(|e| format!("read {}: {e}", path.display()))?;
        self.verify_digest(component_id, &bytes)?;
        Ok(ComponentSource::Bytes {
            bytes: bytes.into(),
            name: Some(component_id.to_string()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn write_component(dir: &Path, name: &str, contents: &[u8]) -> PathBuf {
        let path = dir.join(format!("{name}.wasm"));
        std::fs::write(&path, contents).unwrap();
        path
    }

    #[test]
    fn fetch_reads_bytes_from_disk() {
        let dir = tempdir().unwrap();
        write_component(dir.path(), "palm-detect", b"fake wasm");
        let store = LocalCacheStore::new(dir.path());
        let src = store.fetch("cognition:vision/palm-detect").unwrap();
        match src {
            ComponentSource::Bytes { bytes, name } => {
                assert_eq!(&bytes[..], b"fake wasm");
                assert_eq!(name.as_deref(), Some("cognition:vision/palm-detect"));
            }
            other => panic!("expected Bytes, got {other:?}"),
        }
    }

    #[test]
    fn missing_file_surfaces_helpful_error() {
        let dir = tempdir().unwrap();
        let store = LocalCacheStore::new(dir.path());
        let err = store.fetch("cognition:vision/ghost").unwrap_err();
        assert!(err.contains("not found"));
    }

    #[test]
    fn digest_verification_passes_on_match() {
        let dir = tempdir().unwrap();
        write_component(dir.path(), "cat", b"cat bytes");
        // SHA-256 of "cat bytes"
        let mut hasher = Sha256::new();
        hasher.update(b"cat bytes");
        let expected: [u8; 32] = hasher.finalize().into();
        let mut digests = HashMap::new();
        digests.insert(
            "cognition:vision/cat".into(),
            format!("sha256:{}", hex(&expected)),
        );
        let store = LocalCacheStore::new(dir.path()).with_expected_digests(digests);
        assert!(store.fetch("cognition:vision/cat").is_ok());
    }

    #[test]
    fn digest_verification_fails_on_mismatch() {
        let dir = tempdir().unwrap();
        write_component(dir.path(), "cat", b"cat bytes");
        let mut digests = HashMap::new();
        digests.insert(
            "cognition:vision/cat".into(),
            "sha256:0000000000000000000000000000000000000000000000000000000000000000".into(),
        );
        let store = LocalCacheStore::new(dir.path()).with_expected_digests(digests);
        let err = store.fetch("cognition:vision/cat").unwrap_err();
        assert!(err.contains("digest mismatch"));
    }

    #[test]
    fn custom_filename_mapper_is_honored() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("weird_name.bin"), b"x").unwrap();
        let store = LocalCacheStore::new(dir.path())
            .with_id_to_filename(|_id| "weird_name.bin".to_string());
        assert!(store.fetch("any-id").is_ok());
    }

    #[test]
    fn default_mapper_strips_prefix() {
        let dir = tempdir().unwrap();
        let store = LocalCacheStore::new(dir.path());
        let path = store.path_for("cognition:vision/palm-detect");
        assert!(path.ends_with("palm-detect.wasm"));
    }
}
