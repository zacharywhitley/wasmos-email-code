// SPDX-License-Identifier: BSD-2-Clause
//
//! Integration test — resolve the four scalar extensions
//! (aba, ascii85, atbash, base45) from `examples/tools/duckdb-extensions.catalog.json`
//! through a temp-dir-backed mock ContentStore.
//!
//! Phase 1 explicitly does NOT instantiate the wasm — that is Phase 2. This
//! test only pins the pure-Rust contract-verification and resolution layers
//! so a future Phase 2 refactor that changes the WIT surface cannot silently
//! break the catalog parse / registry resolution path.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use tempfile::TempDir;
use webmachine_duck_extensions::{
    check_component_version, ContentDigest, ContentStore, ExtensionCatalog, ExtensionRegistry,
    LoaderError, StoreError, DUCKDB_EXTENSION_MAJOR, DUCKDB_EXTENSION_PACKAGE,
};

/// Filesystem-backed ContentStore that shadows the `~/.webmachine/cache`
/// layout: `<root>/sha256/<2>/<hex>` — same shape execd's ArtifactCache
/// will surface, so Phase 3's swap is a drop-in.
struct FsStore {
    root: PathBuf,
}

#[async_trait]
impl ContentStore for FsStore {
    async fn get_bytes(&self, digest: &ContentDigest) -> Result<Vec<u8>, StoreError> {
        let Some(hex) = digest.hex() else {
            return Err(StoreError::MalformedDigest {
                digest: digest.as_str().to_string(),
            });
        };
        if hex.len() < 2 {
            return Err(StoreError::MalformedDigest {
                digest: digest.as_str().to_string(),
            });
        }
        let (prefix, _) = hex.split_at(2);
        let path = self.root.join("sha256").join(prefix).join(hex);
        tokio::fs::read(&path)
            .await
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound => StoreError::NotFound {
                    digest: digest.as_str().to_string(),
                },
                _ => StoreError::Backend(format!("{}: {e}", path.display())),
            })
    }
}

/// Locate the real `examples/tools/duckdb-extensions.catalog.json` file at
/// the workspace root. The integration test lives at
/// `crates/webmachine-duck-extensions/tests/scalars.rs`, so up two levels
/// from `CARGO_MANIFEST_DIR` reaches the workspace root.
fn workspace_catalog_path() -> PathBuf {
    let manifest = env!("CARGO_MANIFEST_DIR"); // .../crates/webmachine-duck-extensions
    PathBuf::from(manifest)
        .parent() // .../crates
        .and_then(|p| p.parent()) // .../workspace root
        .expect("workspace root exists two levels above CARGO_MANIFEST_DIR")
        .join("examples/tools/duckdb-extensions.catalog.json")
}

/// Materialize an in-tempdir mirror of the extensions' `.wasm` blobs so
/// the FsStore has something to serve for each catalog digest. The bytes
/// are dummy sentinels — Phase 1 does not instantiate, only resolves.
fn materialize_blobs(store_root: &std::path::Path, catalog: &ExtensionCatalog) -> Vec<String> {
    let mut written = Vec::new();
    for (name, entry) in catalog.iter() {
        let hex = entry
            .digest
            .hex()
            .expect("catalog digests are sha256:<hex>");
        let (prefix, _) = hex.split_at(2);
        let dir = store_root.join("sha256").join(prefix);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(hex);
        // Sentinel payload: not a real component, but unique per name so a
        // Phase 2 read that expects distinct blobs would spot a collision.
        std::fs::write(&path, format!("dummy-wasm-{name}").as_bytes()).unwrap();
        written.push(name.clone());
    }
    written.sort();
    written
}

// ---------------------------------------------------------------------------
// Test cases
// ---------------------------------------------------------------------------

#[tokio::test]
async fn workspace_catalog_parses_and_names_all_four_scalars() {
    let json = std::fs::read(workspace_catalog_path())
        .expect("examples/tools/duckdb-extensions.catalog.json is expected to be checked in");
    let catalog = ExtensionCatalog::from_json(&json).expect("catalog parses");

    // Contract declaration matches the Phase 2 constants.
    assert_eq!(
        catalog.contract.package.as_deref(),
        Some(DUCKDB_EXTENSION_PACKAGE)
    );
    assert_eq!(catalog.contract.major, Some(DUCKDB_EXTENSION_MAJOR));

    // The four scalar extensions the design document names.
    let mut names: Vec<&String> = catalog.entries.keys().collect();
    names.sort();
    let names: Vec<&str> = names.iter().map(|s| s.as_str()).collect();
    assert_eq!(names, vec!["aba", "ascii85", "atbash", "base45"]);

    // Every entry has a well-formed sha256:<hex> digest.
    for (name, entry) in catalog.iter() {
        assert!(
            entry.digest.is_well_formed(),
            "entry '{name}' has malformed digest: {}",
            entry.digest.as_str()
        );
        assert_eq!(entry.contract_major, Some(DUCKDB_EXTENSION_MAJOR));
    }
}

#[tokio::test]
async fn registry_resolves_every_catalog_entry_via_fs_store() {
    let json = std::fs::read(workspace_catalog_path()).unwrap();
    let catalog = ExtensionCatalog::from_json(&json).unwrap();

    let tmp = TempDir::new().unwrap();
    let store_root = tmp.path().to_path_buf();
    let names = materialize_blobs(&store_root, &catalog);

    let registry = ExtensionRegistry::new(
        catalog,
        Arc::new(FsStore {
            root: store_root.clone(),
        }),
    );

    let mut listed = registry.names();
    listed.sort();
    assert_eq!(listed, names);

    for name in &names {
        let loaded = registry
            .resolve(name)
            .await
            .unwrap_or_else(|e| panic!("resolve('{name}') failed: {e}"));
        assert_eq!(&loaded.name, name);
        assert_eq!(loaded.bytes, format!("dummy-wasm-{name}").as_bytes());
        assert!(loaded.digest.is_well_formed());
    }
}

#[tokio::test]
async fn unknown_extension_error_fires_for_absent_names() {
    let json = std::fs::read(workspace_catalog_path()).unwrap();
    let catalog = ExtensionCatalog::from_json(&json).unwrap();
    let tmp = TempDir::new().unwrap();
    materialize_blobs(tmp.path(), &catalog);
    let registry = ExtensionRegistry::new(
        catalog,
        Arc::new(FsStore {
            root: tmp.path().to_path_buf(),
        }),
    );

    let err = registry.resolve("nonexistent").await.unwrap_err();
    assert!(
        matches!(err, LoaderError::UnknownExtension { name } if name == "nonexistent"),
        "unexpected error variant"
    );
}

#[tokio::test]
async fn blob_not_cached_error_fires_when_store_is_empty() {
    let json = std::fs::read(workspace_catalog_path()).unwrap();
    let catalog = ExtensionCatalog::from_json(&json).unwrap();

    // Deliberately DO NOT materialize any blobs — the catalog references
    // digests the store has never seen.
    let tmp = TempDir::new().unwrap();
    let registry = ExtensionRegistry::new(
        catalog,
        Arc::new(FsStore {
            root: tmp.path().to_path_buf(),
        }),
    );

    let err = registry.resolve("aba").await.unwrap_err();
    match err {
        LoaderError::BlobNotCached { name, digest } => {
            assert_eq!(name, "aba");
            assert!(
                digest.starts_with("sha256:"),
                "digest surfaced as '{digest}'"
            );
        }
        other => panic!("expected BlobNotCached, got {other:?}"),
    }
}

#[tokio::test]
async fn contract_check_matches_host_major() {
    // The pure-Rust contract check — no wasmtime needed here. This pins
    // the semantics Phase 2 will call from the host impl BEFORE it hits
    // `Component::new`.
    assert!(check_component_version(
        Some((DUCKDB_EXTENSION_MAJOR, 0)),
        DUCKDB_EXTENSION_MAJOR,
        0,
        DUCKDB_EXTENSION_PACKAGE,
        "aba"
    )
    .is_ok());

    // Mismatched major — actionable error.
    let err = check_component_version(
        Some((99, 0)),
        DUCKDB_EXTENSION_MAJOR,
        0,
        DUCKDB_EXTENSION_PACKAGE,
        "future_ext",
    )
    .unwrap_err();
    assert!(err.message.contains("future_ext"));
    assert!(err.message.contains("99.x"));
}

#[tokio::test]
async fn malformed_digest_maps_to_blob_not_cached() {
    // A hand-rolled catalog entry with a bogus digest exercises the
    // StoreError::MalformedDigest → LoaderError::BlobNotCached path.
    let mut catalog = ExtensionCatalog::default();
    catalog.entries.insert(
        "broken".to_string(),
        webmachine_duck_extensions::ExtensionEntry {
            digest: ContentDigest("md5:not-really-a-hash".to_string()),
            contract_major: Some(2),
            kind: None,
            functions: vec![],
            proof: None,
        },
    );
    let tmp = TempDir::new().unwrap();
    let registry = ExtensionRegistry::new(
        catalog,
        Arc::new(FsStore {
            root: tmp.path().to_path_buf(),
        }),
    );
    let err = registry.resolve("broken").await.unwrap_err();
    assert!(matches!(err, LoaderError::BlobNotCached { .. }));
}

#[tokio::test]
async fn resolve_is_stable_under_repeat_calls() {
    // Not a memoization test per se — just proof that repeated resolves
    // return byte-equal bytes so the Phase 2 loader can call resolve()
    // once per LOAD statement without worrying about state churn.
    let json = std::fs::read(workspace_catalog_path()).unwrap();
    let catalog = ExtensionCatalog::from_json(&json).unwrap();
    let tmp = TempDir::new().unwrap();
    materialize_blobs(tmp.path(), &catalog);
    let registry = ExtensionRegistry::new(
        catalog,
        Arc::new(FsStore {
            root: tmp.path().to_path_buf(),
        }),
    );

    let first = registry.resolve("aba").await.unwrap();
    let second = registry.resolve("aba").await.unwrap();
    let third = registry.resolve("aba").await.unwrap();
    assert_eq!(first.bytes, second.bytes);
    assert_eq!(second.bytes, third.bytes);
    assert_eq!(first.digest, third.digest);
}

// ---------------------------------------------------------------------------
// Regression: keep our catalog names in lock-step with the checked-in
// catalog JSON so a future edit to the JSON breaks the test loudly rather
// than silently making the resolver drop entries.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn catalog_functions_are_all_present() {
    let json = std::fs::read(workspace_catalog_path()).unwrap();
    let catalog = ExtensionCatalog::from_json(&json).unwrap();

    let functions_by_name: HashMap<&str, &[String]> = catalog
        .entries
        .iter()
        .map(|(k, v)| (k.as_str(), v.functions.as_slice()))
        .collect();

    assert_eq!(functions_by_name["aba"], &["aba_validate".to_string()]);
    assert_eq!(
        functions_by_name["ascii85"],
        &["ascii85_encode".to_string(), "ascii85_decode".to_string()]
    );
    assert_eq!(functions_by_name["atbash"], &["atbash".to_string()]);
    assert_eq!(
        functions_by_name["base45"],
        &["base45_encode".to_string(), "base45_decode".to_string()]
    );
}
