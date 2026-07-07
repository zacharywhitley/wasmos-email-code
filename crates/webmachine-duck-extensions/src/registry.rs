// SPDX-License-Identifier: BSD-2-Clause
//
//! Registry — name → digest → bytes resolution, caller-owned
//! [`ContentStore`].
//!
//! Phase 1 does not instantiate wasm. What this module provides is the
//! *pure* resolution path Phase 2's host impl will slot into a wasmtime
//! `Store`:
//!
//! ```text
//!   guest calls LOAD name
//!            │
//!            ▼
//!   ExtensionCatalog::lookup(name) ── LoaderError::UnknownExtension ────▶
//!            │
//!            ▼
//!   ExtensionRegistry::resolve(name) ── LoaderError::BlobNotCached ─────▶
//!            │
//!            ▼
//!   (Phase 2) Component::new + verify_contract + Linker::instantiate_async
//! ```
//!
//! The [`ContentStore`] trait is deliberately narrow — one async method,
//! `get_bytes(digest) -> Result<Vec<u8>, StoreError>` — because that is the
//! only interaction the loader needs with the artifact cache. Consumers
//! (webmachine-execd's `ArtifactCache` in Phase 3) can implement the trait
//! without a reverse dep on this crate.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;

use crate::catalog::{ContentDigest, ExtensionCatalog, ExtensionEntry};
use crate::error::{LoaderError, StoreError};

/// A content-addressed byte store. Phase 2's execd host impl plugs in the
/// existing `ArtifactCache`; tests plug in an in-memory `HashMap`-backed
/// mock. The trait is `Send + Sync + 'static`-shaped so the loader can
/// hold `Arc<dyn ContentStore>` across `Send` boundaries in the async host
/// impl (Phase 2 will wire this into `HostCtx`).
#[async_trait]
pub trait ContentStore: Send + Sync {
    /// Return the wasm-component bytes for the given digest. Digests are
    /// the same `sha256:<hex>` strings used in the catalog; the store is
    /// free to reject a malformed digest with `StoreError::MalformedDigest`.
    async fn get_bytes(&self, digest: &ContentDigest) -> Result<Vec<u8>, StoreError>;
}

/// A loaded-extension descriptor. Phase 1 populates this with just
/// `(name, digest, bytes)`; Phase 2 will extend the type with the
/// resource-typed dispatchers (`register-*` callbacks harvested from the
/// component's `load()`) so the host impl can serve `dispatch(callback,
/// args)` calls.
///
/// The `bytes` field carries the resolved wasm blob eagerly. That keeps
/// the descriptor useful for Phase 2's zero-extra-io path
/// (`Component::new` off the resolved bytes) without the caller
/// re-fetching from the store; callers who want lazy resolution can
/// wrap the store in their own layer.
#[derive(Debug, Clone)]
pub struct LoadedExtension {
    /// The name the extension is registered under (the argument to
    /// `LOAD <name>` in DuckDB).
    pub name: String,
    /// The content digest of the resolved wasm blob (audit trail — Phase
    /// 2's WIT `loaded-extension::digest` returns this).
    pub digest: ContentDigest,
    /// The wasm-component bytes.
    pub bytes: Vec<u8>,
    /// The catalog entry — advisory metadata (kind, functions, proof)
    /// carried along so a diagnostic printer can render "loaded aba
    /// (scalar, registers aba_validate)".
    pub entry: ExtensionEntry,
}

/// The registry — a catalog + a `ContentStore`, together forming the
/// "name → wasm bytes" resolver used by Phase 2's host impl.
pub struct ExtensionRegistry {
    catalog: ExtensionCatalog,
    store: Arc<dyn ContentStore>,
    /// Per-registry memoized resolutions. Empty in Phase 1 (`resolve` is
    /// idempotent; callers hold the resolved bytes themselves), but the
    /// field exists so Phase 2 can turn on the memo cache without a shape
    /// change to `ExtensionRegistry`.
    memo: std::sync::Mutex<HashMap<String, LoadedExtension>>,
}

impl ExtensionRegistry {
    /// Construct a registry that resolves through the given catalog + store.
    pub fn new(catalog: ExtensionCatalog, store: Arc<dyn ContentStore>) -> Self {
        Self {
            catalog,
            store,
            memo: std::sync::Mutex::new(HashMap::new()),
        }
    }

    /// Read-only access to the catalog.
    pub fn catalog(&self) -> &ExtensionCatalog {
        &self.catalog
    }

    /// The names the registry can resolve — the extension names in the
    /// catalog. Phase 2's WIT `extension-loader::list` returns this.
    pub fn names(&self) -> Vec<String> {
        self.catalog.entries.keys().cloned().collect()
    }

    /// Resolve `name` to a [`LoadedExtension`]. Fails with:
    ///   - [`LoaderError::UnknownExtension`] if the name is not in the
    ///     catalog;
    ///   - [`LoaderError::BlobNotCached`] if the store does not have the
    ///     blob (or reports a malformed digest — both map to "we can't
    ///     produce these bytes").
    ///
    /// Successful resolutions are memoized so a repeated `LOAD` on the
    /// same name is a `HashMap` lookup. Phase 2's host impl can call this
    /// during the guest's `load()` and hand the resulting `bytes` to
    /// `Component::new` without re-hitting the store.
    pub async fn resolve(&self, name: &str) -> Result<LoadedExtension, LoaderError> {
        // Fast path: return a memoized clone if we've already fetched it.
        // We hold the lock only for the lookup — the store call below is
        // outside the critical section so a slow store doesn't stall a
        // concurrent `resolve` for a different name.
        if let Some(hit) = self.memo.lock().unwrap().get(name).cloned() {
            return Ok(hit);
        }

        let entry = self.catalog.lookup(name)?.clone();
        let bytes =
            self.store
                .get_bytes(&entry.digest)
                .await
                .map_err(|e| match e {
                    StoreError::NotFound { .. } | StoreError::MalformedDigest { .. } => {
                        LoaderError::BlobNotCached {
                            name: name.to_owned(),
                            digest: entry.digest.as_str().to_owned(),
                        }
                    }
                    StoreError::Backend(msg) => LoaderError::PolicyDenied {
                        name: name.to_owned(),
                        reason: format!("content store backend error: {msg}"),
                    },
                })?;

        let loaded = LoadedExtension {
            name: name.to_owned(),
            digest: entry.digest.clone(),
            bytes,
            entry,
        };

        // Insert into the memo. Two concurrent resolves for the same
        // name may both fetch (accepted — the store is idempotent); the
        // second insert wins but the values are byte-equal.
        self.memo
            .lock()
            .unwrap()
            .insert(name.to_owned(), loaded.clone());
        Ok(loaded)
    }

    /// Drop all memoized entries. Phase 2's host impl calls this when a
    /// cell is torn down so a subsequent cell for the same machine does
    /// not silently reuse a stale wasm blob after an operator flushed
    /// the artifact cache.
    pub fn clear_memo(&self) {
        self.memo.lock().unwrap().clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// In-memory `ContentStore` for tests.
    #[derive(Default, Clone)]
    struct MockStore(Arc<std::sync::Mutex<HashMap<String, Vec<u8>>>>);

    impl MockStore {
        fn insert(&self, digest: &str, bytes: Vec<u8>) {
            self.0.lock().unwrap().insert(digest.to_string(), bytes);
        }
    }

    #[async_trait]
    impl ContentStore for MockStore {
        async fn get_bytes(&self, digest: &ContentDigest) -> Result<Vec<u8>, StoreError> {
            self.0
                .lock()
                .unwrap()
                .get(digest.as_str())
                .cloned()
                .ok_or_else(|| StoreError::NotFound {
                    digest: digest.as_str().to_owned(),
                })
        }
    }

    fn catalog_with(entries: &[(&str, &str)]) -> ExtensionCatalog {
        let mut cat = ExtensionCatalog::default();
        for (name, digest) in entries {
            cat.entries.insert(
                (*name).to_string(),
                ExtensionEntry {
                    digest: ContentDigest((*digest).to_string()),
                    contract_major: Some(2),
                    kind: Some("scalar".to_string()),
                    functions: vec![],
                    proof: None,
                },
            );
        }
        cat
    }

    #[tokio::test]
    async fn resolve_returns_bytes_from_store() {
        let cat = catalog_with(&[("aba", "sha256:aaaa")]);
        let store = Arc::new(MockStore::default());
        store.insert("sha256:aaaa", b"WASM_BLOB".to_vec());
        let reg = ExtensionRegistry::new(cat, store.clone());
        let loaded = reg.resolve("aba").await.unwrap();
        assert_eq!(loaded.name, "aba");
        assert_eq!(loaded.digest.as_str(), "sha256:aaaa");
        assert_eq!(loaded.bytes, b"WASM_BLOB");
    }

    #[tokio::test]
    async fn unknown_name_maps_to_unknown_extension() {
        let cat = catalog_with(&[("aba", "sha256:aaaa")]);
        let store = Arc::new(MockStore::default());
        let reg = ExtensionRegistry::new(cat, store);
        let err = reg.resolve("nope").await.unwrap_err();
        assert!(matches!(err, LoaderError::UnknownExtension { .. }));
    }

    #[tokio::test]
    async fn missing_blob_maps_to_blob_not_cached() {
        let cat = catalog_with(&[("aba", "sha256:aaaa")]);
        let store = Arc::new(MockStore::default()); // no bytes inserted
        let reg = ExtensionRegistry::new(cat, store);
        let err = reg.resolve("aba").await.unwrap_err();
        match err {
            LoaderError::BlobNotCached { name, digest } => {
                assert_eq!(name, "aba");
                assert_eq!(digest, "sha256:aaaa");
            }
            other => panic!("expected BlobNotCached, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn resolve_is_memoized_across_calls() {
        // The mock decrements a counter each fetch; we prove resolve()
        // fetches only once per name.
        struct Counted {
            hits: Arc<std::sync::Mutex<u32>>,
            bytes: Vec<u8>,
        }
        #[async_trait]
        impl ContentStore for Counted {
            async fn get_bytes(&self, _d: &ContentDigest) -> Result<Vec<u8>, StoreError> {
                *self.hits.lock().unwrap() += 1;
                Ok(self.bytes.clone())
            }
        }
        let hits = Arc::new(std::sync::Mutex::new(0));
        let cat = catalog_with(&[("aba", "sha256:aaaa")]);
        let store = Arc::new(Counted {
            hits: hits.clone(),
            bytes: b"WASM".to_vec(),
        });
        let reg = ExtensionRegistry::new(cat, store);
        reg.resolve("aba").await.unwrap();
        reg.resolve("aba").await.unwrap();
        reg.resolve("aba").await.unwrap();
        assert_eq!(*hits.lock().unwrap(), 1);
        reg.clear_memo();
        reg.resolve("aba").await.unwrap();
        assert_eq!(*hits.lock().unwrap(), 2);
    }
}
