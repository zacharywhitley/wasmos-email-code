//! Workspace file index for cross-file operations (D-017 Phase-5).
//!
//! The LSP tracks a set of workspace root directories (from the
//! `initialize` request's `workspaceFolders`, else the parent
//! directory of the first opened document) and lets analyses reach for
//! sibling `.policy` files without duplicating the disk-walk logic in
//! every handler. Today the sole consumer is workspace-wide rename,
//! which needs to rewrite the same alias binding across every peer
//! file that imports the same library.
//!
//! # Scope
//!
//! - **Bounded.** Never walks above a registered root. Never crosses
//!   symlinks that leave the root. Files outside the roots that happen
//!   to be open in the editor still participate through the open-doc
//!   fallback path.
//! - **Extension-scoped.** Only `.policy` files. Any other extension is
//!   ignored on disk-walk.
//! - **Depth-limited.** Walks up to a documented recursion cap (16
//!   nesting levels) so a symlink cycle or a pathological tree can't
//!   wedge the server.
//! - **Cached.** Source text is cached per URI in an in-memory
//!   `DashMap`; a `refresh` call re-walks the roots to pick up new
//!   files. `didOpen` / `didChange` / `didClose` /
//!   `didChangeWatchedFiles` handlers on the backend call `insert` /
//!   `remove` to keep the cache fresh between full walks.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use dashmap::DashMap;
use tower_lsp::lsp_types::{Url, WorkspaceFolder};

/// Maximum directory nesting depth the recursive walk descends. A
/// depth of 16 covers any realistic policy-tree layout while keeping
/// a broken symlink from spinning.
const MAX_WALK_DEPTH: usize = 16;

/// The workspace index. Cheap to clone (holds `Arc`s over its inner
/// state).
#[derive(Debug, Clone, Default)]
pub struct WorkspaceIndex {
    inner: Arc<Inner>,
}

#[derive(Debug, Default)]
struct Inner {
    /// Directory roots the walker considers. Ordered per the LSP client's
    /// `workspaceFolders`.
    roots: parking_lot_style_mutex::RwLock<Vec<PathBuf>>,
    /// Cached source text for every `.policy` file discovered by the
    /// walk. Keyed by canonicalised file URI.
    cache: DashMap<Url, Arc<str>>,
}

// A tiny re-implementation of RwLock over `std::sync` — we don't want
// to pull `parking_lot` in for one lock, and `tokio::sync::RwLock` is
// async-only.
mod parking_lot_style_mutex {
    use std::sync::{RwLock as StdRwLock, RwLockReadGuard, RwLockWriteGuard};

    #[derive(Debug, Default)]
    pub struct RwLock<T> {
        inner: StdRwLock<T>,
    }

    impl<T> RwLock<T> {
        pub fn read(&self) -> RwLockReadGuard<'_, T> {
            self.inner.read().expect("workspace RwLock poisoned")
        }

        pub fn write(&self) -> RwLockWriteGuard<'_, T> {
            self.inner.write().expect("workspace RwLock poisoned")
        }
    }
}

impl WorkspaceIndex {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Snapshot the currently registered root directories.
    #[must_use]
    pub fn roots(&self) -> Vec<PathBuf> {
        self.inner.roots.read().clone()
    }

    /// Replace the registered roots.
    pub fn set_roots(&self, roots: Vec<PathBuf>) {
        *self.inner.roots.write() = roots;
    }

    /// Add a single root; deduplicates if already present.
    pub fn add_root(&self, root: PathBuf) {
        let mut roots = self.inner.roots.write();
        if !roots.iter().any(|r| r == &root) {
            roots.push(root);
        }
    }

    /// Register roots from an LSP `initialize` request. Empty
    /// `workspace_folders` means the client didn't advertise any; in
    /// that case fall back to `default_root` (typically the parent
    /// directory of the request's origin file) — the caller decides
    /// which shape to pass.
    pub fn seed_from_lsp(
        &self,
        workspace_folders: Option<&[WorkspaceFolder]>,
        default_root: Option<PathBuf>,
    ) {
        let mut roots: Vec<PathBuf> = Vec::new();
        if let Some(folders) = workspace_folders {
            for f in folders {
                if let Ok(p) = f.uri.to_file_path() {
                    roots.push(p);
                }
            }
        }
        if roots.is_empty() {
            if let Some(dr) = default_root {
                roots.push(dr);
            }
        }
        self.set_roots(roots);
    }

    /// Insert (or replace) the cached source for `uri`. Called from
    /// `didOpen` / `didChange` / `didChangeWatchedFiles` handlers.
    pub fn insert(&self, uri: Url, text: impl Into<Arc<str>>) {
        self.inner.cache.insert(uri, text.into());
    }

    /// Drop the cached entry for `uri`. Called from `didClose` /
    /// deletion events. If the file still exists on disk under a
    /// registered root, the next `refresh` (or `all_entries` call
    /// path) will re-populate it from disk.
    pub fn remove(&self, uri: &Url) {
        self.inner.cache.remove(uri);
    }

    /// Number of cached entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.inner.cache.len()
    }

    /// Whether the cache is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.inner.cache.is_empty()
    }

    /// Force a fresh walk of every registered root. Populates the
    /// cache with any `.policy` file not already present; does NOT
    /// evict entries.
    pub fn refresh(&self) {
        let roots = self.roots();
        for root in roots {
            walk_policy_files(&root, 0, &mut |path| {
                if let Ok(url) = Url::from_file_path(path) {
                    if !self.inner.cache.contains_key(&url) {
                        if let Ok(text) = std::fs::read_to_string(path) {
                            self.inner.cache.insert(url, Arc::from(text));
                        }
                    }
                }
            });
        }
    }

    /// Snapshot every cached entry. If `include_disk` is `true`, also
    /// discovers `.policy` files under the registered roots that
    /// haven't been cached yet (a lazy walk that populates the cache
    /// as it goes) — the shape a workspace-wide rename wants.
    #[must_use]
    pub fn all_entries(&self, include_disk: bool) -> Vec<(Url, Arc<str>)> {
        if include_disk {
            self.refresh();
        }
        self.inner
            .cache
            .iter()
            .map(|e| (e.key().clone(), Arc::clone(e.value())))
            .collect()
    }

    /// Fetch the cached source for `uri` without triggering a walk.
    #[must_use]
    pub fn get(&self, uri: &Url) -> Option<Arc<str>> {
        self.inner.cache.get(uri).map(|s| Arc::clone(&*s))
    }

    /// Drop every cached entry (used by tests + `didChangeWorkspaceFolders`
    /// when the root set is replaced wholesale).
    pub fn clear_cache(&self) {
        self.inner.cache.clear();
    }
}

/// Walk `dir` recursively for `.policy` files, invoking `visit` for
/// each match. Bounded by [`MAX_WALK_DEPTH`]; silently skips
/// unreadable entries so a permission error on one branch doesn't
/// abort the whole scan.
fn walk_policy_files<F: FnMut(&Path)>(dir: &Path, depth: usize, visit: &mut F) {
    if depth > MAX_WALK_DEPTH {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            // Skip hidden dirs + common ignore targets to keep the
            // walk snappy on real projects.
            if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
                if name.starts_with('.') || matches!(name, "target" | "node_modules") {
                    continue;
                }
            }
            walk_policy_files(&path, depth + 1, visit);
        } else if file_type.is_file()
            && path.extension().and_then(|e| e.to_str()) == Some("policy")
        {
            visit(&path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn tempdir() -> PathBuf {
        let base = std::env::temp_dir().join(format!("wasmos-policy-lsp-workspace-{}", uuid_ish()));
        std::fs::create_dir_all(&base).unwrap();
        base
    }

    fn uuid_ish() -> String {
        use std::time::{SystemTime, UNIX_EPOCH};
        format!(
            "{}-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            std::process::id()
        )
    }

    fn write_file(path: &Path, contents: &str) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let mut f = std::fs::File::create(path).unwrap();
        f.write_all(contents.as_bytes()).unwrap();
    }

    #[test]
    fn refresh_populates_cache_from_disk() {
        let dir = tempdir();
        write_file(
            &dir.join("a.policy"),
            "policy \"a\" { allow document.read(id) }",
        );
        write_file(
            &dir.join("nested/b.policy"),
            "policy \"b\" { allow document.write(id) }",
        );
        write_file(&dir.join("skip.txt"), "not a policy file");
        let index = WorkspaceIndex::new();
        index.add_root(dir.clone());
        index.refresh();
        assert_eq!(index.len(), 2);
        let all = index.all_entries(false);
        assert!(all
            .iter()
            .any(|(u, _)| u.to_file_path().unwrap() == dir.join("a.policy")));
        assert!(all
            .iter()
            .any(|(u, _)| u.to_file_path().unwrap() == dir.join("nested/b.policy")));
    }

    #[test]
    fn insert_and_remove_cache() {
        let index = WorkspaceIndex::new();
        let uri = Url::parse("file:///tmp/x.policy").unwrap();
        index.insert(uri.clone(), "policy \"x\" { }");
        assert_eq!(index.len(), 1);
        assert!(index.get(&uri).is_some());
        index.remove(&uri);
        assert!(index.is_empty());
    }

    #[test]
    fn skips_hidden_and_target_dirs() {
        let dir = tempdir();
        write_file(&dir.join("keep.policy"), "policy \"k\" { allow d.r(id) }");
        write_file(
            &dir.join(".hidden/hide.policy"),
            "policy \"h\" { allow d.r(id) }",
        );
        write_file(&dir.join("target/skip.policy"), "policy \"s\" { }");
        let index = WorkspaceIndex::new();
        index.add_root(dir);
        index.refresh();
        // Only the top-level `keep.policy` should be indexed.
        assert_eq!(index.len(), 1);
    }
}
