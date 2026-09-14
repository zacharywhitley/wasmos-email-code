//! Document store — thin wrapper around a URI-keyed
//! [`dashmap::DashMap`] of buffer text.
//!
//! The server keeps the raw source of every open document; the parser
//! and compiler are re-run from source on every change (the DSL is
//! small and hand-rolled — full reparse costs a handful of
//! microseconds, well under an interactive frame budget).
//!
//! # Cross-file resolution
//!
//! Go-to-definition on an `import "peer.policy"` line resolves the
//! path against the URI of the current document. When the resolved
//! sibling isn't open in the editor, the store falls back to reading
//! from disk. See [`Documents::resolve_import`].

use std::path::{Path, PathBuf};
use std::sync::Arc;

use dashmap::DashMap;
use tower_lsp::lsp_types::Url;

/// A document store keyed by LSP `Url`. Cheap to clone (holds an
/// `Arc<DashMap>` internally).
#[derive(Debug, Clone, Default)]
pub struct Documents {
    inner: Arc<DashMap<Url, Arc<str>>>,
}

impl Documents {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert or replace the text for a URI.
    pub fn insert(&self, uri: Url, text: impl Into<Arc<str>>) {
        self.inner.insert(uri, text.into());
    }

    /// Drop the entry for a URI (fired on `didClose`).
    pub fn remove(&self, uri: &Url) {
        self.inner.remove(uri);
    }

    /// Fetch the current text for a URI, cloning the `Arc<str>`.
    #[must_use]
    pub fn get(&self, uri: &Url) -> Option<Arc<str>> {
        self.inner.get(uri).map(|s| Arc::clone(s.value()))
    }

    /// Number of documents currently tracked.
    #[must_use]
    pub fn len(&self) -> usize {
        self.inner.len()
    }

    /// Snapshot every (URI, text) pair currently open. Used by the
    /// backend to merge in-flight edits into the workspace index for
    /// cross-file rename (open documents win over disk state).
    #[must_use]
    pub fn iter_snapshot(&self) -> Vec<(Url, Arc<str>)> {
        self.inner
            .iter()
            .map(|e| (e.key().clone(), Arc::clone(e.value())))
            .collect()
    }

    /// Whether the store is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    /// Resolve an `import "…"` path against the URI of the importing
    /// document. Returns the resolved sibling URI plus the text if it's
    /// open in the editor, or the text read from disk when the file
    /// exists but isn't tracked. Returns `None` for network URIs,
    /// abstract paths, or when the sibling can't be found on disk.
    ///
    /// The path resolution rules are deliberately conservative:
    ///
    /// - Absolute filesystem paths resolve directly.
    /// - Relative paths resolve against the importing file's directory.
    /// - A trailing `.policy` extension is added when absent, so
    ///   `import "std/roles"` resolves to `<sibling-dir>/std/roles.policy`
    ///   (the same convention the tree-sitter grammar assumes).
    #[must_use]
    pub fn resolve_import(&self, importer: &Url, import_path: &str) -> Option<(Url, Arc<str>)> {
        let importer_path = importer.to_file_path().ok()?;
        let importer_dir = importer_path.parent()?;
        let candidate = resolve_import_path(importer_dir, import_path);
        let resolved = Url::from_file_path(&candidate).ok()?;
        if let Some(text) = self.get(&resolved) {
            return Some((resolved, text));
        }
        // Fall back to a filesystem read — an unopened sibling still
        // has to be walkable for go-to-definition to feel useful.
        let text = std::fs::read_to_string(&candidate).ok()?;
        Some((resolved, Arc::from(text)))
    }
}

/// Compute the on-disk path an import string resolves to, given the
/// directory of the importing file. Public for tests + reuse by the
/// analysis module.
#[must_use]
pub fn resolve_import_path(importer_dir: &Path, import_path: &str) -> PathBuf {
    let base = if Path::new(import_path).is_absolute() {
        PathBuf::from(import_path)
    } else {
        importer_dir.join(import_path)
    };
    if base.extension().is_some() {
        base
    } else {
        base.with_extension("policy")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_relative_import_adds_policy_extension() {
        let dir = Path::new("/workspace/policies");
        let out = resolve_import_path(dir, "shared/roles");
        assert_eq!(
            out,
            PathBuf::from("/workspace/policies/shared/roles.policy")
        );
    }

    #[test]
    fn resolve_relative_import_keeps_extension_if_present() {
        let dir = Path::new("/workspace/policies");
        let out = resolve_import_path(dir, "shared/roles.policy");
        assert_eq!(
            out,
            PathBuf::from("/workspace/policies/shared/roles.policy")
        );
    }

    #[test]
    fn resolve_absolute_import_ignores_importer_dir() {
        let dir = Path::new("/workspace/policies");
        let out = resolve_import_path(dir, "/etc/roles");
        assert_eq!(out, PathBuf::from("/etc/roles.policy"));
    }

    #[test]
    fn insert_and_get_roundtrip() {
        let docs = Documents::new();
        let uri = Url::parse("file:///tmp/x.policy").unwrap();
        docs.insert(uri.clone(), "policy \"x\" {}");
        assert_eq!(docs.get(&uri).unwrap().as_ref(), "policy \"x\" {}");
        assert_eq!(docs.len(), 1);
        docs.remove(&uri);
        assert!(docs.is_empty());
    }
}
