//! §9-Phase-9 prefix caching — the cache layer that consumes
//! [`KvKey`](crate::KvKey) identity.
//!
//! # What this is
//!
//! A store of opaque KV blobs keyed by [`KvKey`] with
//! prefix-hit lookup. When a caller wants to start a
//! generation with prompt tokens `[t1..tN]`, the cache walks
//! its entries for the same model+tokenizer+engine+precision
//! identity and returns the longest matching prefix — the
//! caller loads that KV state via `Session::restore` and
//! resumes decoding from position N of the match, saving the
//! prefill cost for those tokens.
//!
//! # Why the split from [`KvKey`]
//!
//! `KvKey` is identity. This module is storage + lookup. Two
//! separate concerns; separate types so a caller can swap
//! stores (in-memory LRU via [`InMemoryPrefixCache`],
//! filesystem-backed via [`FsPrefixCache`], distributed cache
//! future) without touching identity semantics.
//!
//! # What this module does NOT do
//!
//! - Automatically insert on every generate() — that's an
//!   integration decision the adapter makes. Adapters that
//!   want automatic population expose their own wiring.
//! - Enforce a total-size budget across entries. In-memory
//!   entries have a caller-set max count; disk-backed impls
//!   can layer size accounting on top.
//! - Guarantee cross-process consistency for the JSON persister
//!   — concurrent writers to the same file would race. That
//!   fits the "per-user local cache" use case, not a shared
//!   multi-tenant server.
//!
//! # Wiring shape (documented, not enforced)
//!
//! ```text
//! generate(prompt):
//!   key = KvKey { model, tokenizer, engine_semver, precision,
//!                 tokens=prompt, model_options }
//!   if let Some(hit) = cache.longest_prefix(&key):
//!       session.restore(&hit.state)
//!       skip prefill for hit.matched_tokens
//!       start decoding from position hit.matched_tokens
//!   else:
//!       normal path
//! ```
//!
//! Adapters implement the "skip prefill" step in a backend-
//! specific way (llama.cpp: `kv_cache_seq_pos_max` + partial
//! prefill from position N).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::kv_key::KvKey;

/// One cached entry — a KvKey + the opaque KV state blob.
///
/// The state blob is engine-scoped; a caller MUST pair each
/// cache entry with an engine identity check before
/// restoring. The [`KvKey`]'s `engine_semver` field is what
/// that check anchors on.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PrefixEntry {
    pub key: KvKey,
    pub state: Vec<u8>,
}

/// Prefix-hit result — the entry that shares the longest
/// prefix with the query key + how many tokens matched.
#[derive(Clone, Debug, PartialEq)]
pub struct PrefixHit {
    pub entry: PrefixEntry,
    /// Number of leading tokens shared with the query key.
    pub matched_tokens: usize,
}

/// The cache trait. Object-safe — impls compose behind
/// `Arc<dyn PrefixCache>`.
pub trait PrefixCache: Send + Sync {
    /// Insert an entry. Callers typically insert AFTER a
    /// successful prefill so subsequent hits amortize the
    /// work they just did.
    fn insert(&self, entry: PrefixEntry);

    /// Find the entry sharing the longest prefix with `query`
    /// AND matching every identity axis. Returns `None` if no
    /// entry shares any prefix length AND identity.
    fn longest_prefix(&self, query: &KvKey) -> Option<PrefixHit>;

    /// Exact-match lookup — used by callers who want strict
    /// resume of a specific KV state (session save/load, not
    /// prefix reuse).
    fn exact(&self, query: &KvKey) -> Option<PrefixEntry>;

    /// Current entry count. Used for capacity policy.
    fn len(&self) -> usize;

    /// True when the cache holds zero entries.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// In-memory prefix cache with an LRU-style eviction cap.
/// Entries beyond `max_entries` push the oldest out.
///
/// Not size-aware — sized in entries, not bytes. Callers whose
/// entries vary wildly in KV blob size should layer size
/// accounting on top.
pub struct InMemoryPrefixCache {
    entries: Mutex<Vec<PrefixEntry>>,
    max_entries: usize,
}

impl std::fmt::Debug for InMemoryPrefixCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InMemoryPrefixCache")
            .field("max_entries", &self.max_entries)
            .field("len", &self.len())
            .finish()
    }
}

impl InMemoryPrefixCache {
    pub fn new(max_entries: usize) -> Self {
        Self {
            entries: Mutex::new(Vec::with_capacity(max_entries.min(64))),
            max_entries: max_entries.max(1),
        }
    }
}

impl PrefixCache for InMemoryPrefixCache {
    fn insert(&self, entry: PrefixEntry) {
        let mut guard = self.entries.lock().expect("prefix cache poisoned");
        // If an identical entry already exists, refresh it
        // by moving to the back (recency signal for eviction).
        if let Some(idx) = guard.iter().position(|e| e.key == entry.key) {
            guard.remove(idx);
        }
        guard.push(entry);
        // LRU trim — drop from the front (oldest).
        while guard.len() > self.max_entries {
            guard.remove(0);
        }
    }

    fn longest_prefix(&self, query: &KvKey) -> Option<PrefixHit> {
        let guard = self.entries.lock().expect("prefix cache poisoned");
        let mut best: Option<PrefixHit> = None;
        for entry in guard.iter() {
            let Some(matched) = entry.key.shares_prefix_with(query) else {
                continue;
            };
            if matched == 0 {
                continue;
            }
            match &best {
                Some(current) if current.matched_tokens >= matched => {}
                _ => {
                    best = Some(PrefixHit {
                        entry: entry.clone(),
                        matched_tokens: matched,
                    });
                }
            }
        }
        best
    }

    fn exact(&self, query: &KvKey) -> Option<PrefixEntry> {
        let guard = self.entries.lock().expect("prefix cache poisoned");
        guard.iter().find(|e| &e.key == query).cloned()
    }

    fn len(&self) -> usize {
        self.entries.lock().expect("prefix cache poisoned").len()
    }
}

// ────────────────────────────────────────────────────────────────
// FsPrefixCache — filesystem-backed persistence
// ────────────────────────────────────────────────────────────────

/// Filesystem-backed prefix cache. Persists entries as pairs of
/// files under `root`:
///
/// ```text
/// <root>/<content-hash-hex>.json  — serialized [`KvKey`]
/// <root>/<content-hash-hex>.bin   — raw KV state bytes
/// ```
///
/// The separate `.bin` avoids base64/JSON inflation of the KV
/// state (typically MB-scale binary). Both files are the same
/// stem — enumerating `*.json` and pairing with the sibling
/// `.bin` recovers the entry set on reload.
///
/// # Persistence semantics
///
/// * Every `insert` writes both files synchronously before
///   returning. A caller who wants durability across a process
///   crash gets it as of `insert` return.
/// * The in-memory shadow is authoritative for lookups; disk is
///   the write-through backing. On startup [`Self::open`] scans
///   the directory once and rebuilds the shadow.
/// * Eviction (past `max_entries`) removes both files.
///
/// # Not thread-safe across processes
///
/// Two processes writing to the same root will race — the
/// content-addressed filenames prevent a same-key clobber but
/// the LRU cap can drift. Fine for a per-user local cache;
/// unsuitable for a shared multi-tenant server.
///
/// # Errors
///
/// [`Self::open`] surfaces the I/O error verbatim. `insert`
/// swallows write errors (logged in debug builds) so the caller's
/// generate() path stays alive when the cache is a soft
/// optimization — matches the "cache miss is legal" contract of
/// the [`PrefixCache`] trait.
pub struct FsPrefixCache {
    root: PathBuf,
    entries: Mutex<Vec<PrefixEntry>>,
    max_entries: usize,
}

impl std::fmt::Debug for FsPrefixCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FsPrefixCache")
            .field("root", &self.root)
            .field("max_entries", &self.max_entries)
            .field("len", &self.len())
            .finish()
    }
}

impl FsPrefixCache {
    /// Open (or create) a cache rooted at `root`. Enumerates any
    /// existing `<hex>.json` + `<hex>.bin` pairs and populates
    /// the in-memory shadow. Missing or malformed pairs are
    /// skipped so a partially-written directory reloads cleanly.
    pub fn open(root: impl AsRef<Path>, max_entries: usize) -> std::io::Result<Self> {
        let root = root.as_ref().to_path_buf();
        fs::create_dir_all(&root)?;
        let entries = Self::load_from_disk(&root);
        Ok(Self {
            root,
            entries: Mutex::new(entries),
            max_entries: max_entries.max(1),
        })
    }

    fn load_from_disk(root: &Path) -> Vec<PrefixEntry> {
        let mut out = Vec::new();
        let Ok(read) = fs::read_dir(root) else { return out };
        for dirent in read.flatten() {
            let path = dirent.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else { continue };
            let bin = root.join(format!("{stem}.bin"));
            let (Ok(json), Ok(state)) = (fs::read(&path), fs::read(&bin)) else {
                continue;
            };
            let Ok(key) = serde_json::from_slice::<KvKey>(&json) else { continue };
            out.push(PrefixEntry { key, state });
        }
        out
    }

    fn entry_paths(&self, key: &KvKey) -> (PathBuf, PathBuf) {
        let hex = key.content_hash_hex();
        (self.root.join(format!("{hex}.json")), self.root.join(format!("{hex}.bin")))
    }

    fn write_entry(&self, entry: &PrefixEntry) -> std::io::Result<()> {
        let (json_path, bin_path) = self.entry_paths(&entry.key);
        // Write the .bin FIRST so a mid-write crash leaves a
        // .json orphan (loader skips), not a .bin orphan (would
        // dangle without identity). Loader tolerates both.
        fs::write(&bin_path, &entry.state)?;
        let json = serde_json::to_vec(&entry.key)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        fs::write(&json_path, json)?;
        Ok(())
    }

    fn remove_entry(&self, key: &KvKey) {
        let (json_path, bin_path) = self.entry_paths(key);
        let _ = fs::remove_file(&json_path);
        let _ = fs::remove_file(&bin_path);
    }

    /// Directory this cache is rooted at.
    pub fn root(&self) -> &Path { &self.root }
}

impl PrefixCache for FsPrefixCache {
    fn insert(&self, entry: PrefixEntry) {
        // Persist first — if disk fails we don't want the in-
        // memory shadow diverging from the on-disk state.
        if let Err(e) = self.write_entry(&entry) {
            #[cfg(debug_assertions)]
            eprintln!("FsPrefixCache: write failed for {}: {e}", entry.key.content_hash_hex());
            let _ = e;
            return;
        }
        let mut guard = self.entries.lock().expect("prefix cache poisoned");
        if let Some(idx) = guard.iter().position(|e| e.key == entry.key) {
            guard.remove(idx);
        }
        guard.push(entry);
        while guard.len() > self.max_entries {
            let evicted = guard.remove(0);
            drop(guard);
            self.remove_entry(&evicted.key);
            guard = self.entries.lock().expect("prefix cache poisoned");
        }
    }

    fn longest_prefix(&self, query: &KvKey) -> Option<PrefixHit> {
        let guard = self.entries.lock().expect("prefix cache poisoned");
        let mut best: Option<PrefixHit> = None;
        for entry in guard.iter() {
            let Some(matched) = entry.key.shares_prefix_with(query) else { continue };
            if matched == 0 { continue }
            match &best {
                Some(current) if current.matched_tokens >= matched => {}
                _ => {
                    best = Some(PrefixHit {
                        entry: entry.clone(),
                        matched_tokens: matched,
                    });
                }
            }
        }
        best
    }

    fn exact(&self, query: &KvKey) -> Option<PrefixEntry> {
        let guard = self.entries.lock().expect("prefix cache poisoned");
        guard.iter().find(|e| &e.key == query).cloned()
    }

    fn len(&self) -> usize {
        self.entries.lock().expect("prefix cache poisoned").len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(model: &str, tokens: &[u32]) -> KvKey {
        KvKey {
            model_digest: model.into(),
            tokenizer_digest: "sha256:tok".into(),
            engine_semver: "llama-cpp/0.1".into(),
            precision: "fp16".into(),
            token_sequence: tokens.to_vec(),
            model_options: Vec::new(),
        }
    }

    fn entry(model: &str, tokens: &[u32], state: &[u8]) -> PrefixEntry {
        PrefixEntry {
            key: key(model, tokens),
            state: state.to_vec(),
        }
    }

    #[test]
    fn exact_lookup_hits_when_key_matches() {
        let cache = InMemoryPrefixCache::new(16);
        cache.insert(entry("m", &[1, 2, 3], b"state-A"));
        let hit = cache.exact(&key("m", &[1, 2, 3])).unwrap();
        assert_eq!(hit.state, b"state-A");
    }

    #[test]
    fn exact_lookup_misses_when_tokens_differ() {
        let cache = InMemoryPrefixCache::new(16);
        cache.insert(entry("m", &[1, 2, 3], b"state-A"));
        assert!(cache.exact(&key("m", &[1, 2, 4])).is_none());
    }

    #[test]
    fn longest_prefix_returns_longest_matching_entry() {
        let cache = InMemoryPrefixCache::new(16);
        cache.insert(entry("m", &[1, 2], b"len2"));
        cache.insert(entry("m", &[1, 2, 3, 4], b"len4"));
        cache.insert(entry("m", &[1, 2, 3, 4, 5], b"len5"));
        // Query for a 4-token prefix — the "len4" entry
        // matches fully; "len5" matches only 4 (query is
        // shorter than the stored entry, so prefix length is
        // capped by query).
        let hit = cache.longest_prefix(&key("m", &[1, 2, 3, 4])).unwrap();
        assert_eq!(hit.matched_tokens, 4);
    }

    #[test]
    fn longest_prefix_ignores_entries_with_mismatched_identity() {
        let cache = InMemoryPrefixCache::new(16);
        // Same tokens but a DIFFERENT model — must be ignored.
        cache.insert(entry("other-model", &[1, 2, 3, 4, 5, 6], b"wrong"));
        cache.insert(entry("m", &[1, 2], b"right"));
        let hit = cache.longest_prefix(&key("m", &[1, 2, 3, 4])).unwrap();
        assert_eq!(hit.entry.state, b"right");
        assert_eq!(hit.matched_tokens, 2);
    }

    #[test]
    fn longest_prefix_returns_none_when_no_entry_shares_any_prefix() {
        let cache = InMemoryPrefixCache::new(16);
        cache.insert(entry("m", &[9, 9, 9], b"noshare"));
        assert!(cache.longest_prefix(&key("m", &[1, 2, 3])).is_none());
    }

    #[test]
    fn longest_prefix_returns_none_on_empty_cache() {
        let cache = InMemoryPrefixCache::new(16);
        assert!(cache.longest_prefix(&key("m", &[1, 2, 3])).is_none());
    }

    #[test]
    fn insert_of_existing_key_refreshes_recency() {
        // The refreshed entry should NOT get evicted first
        // even if it was inserted before newer entries.
        let cache = InMemoryPrefixCache::new(2);
        cache.insert(entry("m", &[1], b"A"));
        cache.insert(entry("m", &[2], b"B"));
        // Refresh A — B is now the oldest.
        cache.insert(entry("m", &[1], b"A2"));
        // Trigger eviction — B should go.
        cache.insert(entry("m", &[3], b"C"));
        assert!(cache.exact(&key("m", &[1])).is_some());
        assert!(cache.exact(&key("m", &[3])).is_some());
        assert!(cache.exact(&key("m", &[2])).is_none(), "B was oldest, must have been evicted");
    }

    #[test]
    fn insert_beyond_capacity_evicts_oldest() {
        let cache = InMemoryPrefixCache::new(2);
        cache.insert(entry("m", &[1], b"A"));
        cache.insert(entry("m", &[2], b"B"));
        cache.insert(entry("m", &[3], b"C"));
        assert_eq!(cache.len(), 2);
        // A was oldest — must be gone.
        assert!(cache.exact(&key("m", &[1])).is_none());
        assert!(cache.exact(&key("m", &[2])).is_some());
        assert!(cache.exact(&key("m", &[3])).is_some());
    }

    #[test]
    fn is_empty_reports_correctly() {
        let cache = InMemoryPrefixCache::new(4);
        assert!(cache.is_empty());
        cache.insert(entry("m", &[1], b"x"));
        assert!(!cache.is_empty());
    }

    // ── FsPrefixCache ────────────────────────────────────────

    use tempfile::TempDir;

    #[test]
    fn fs_cache_roundtrips_across_reopen() {
        let dir = TempDir::new().unwrap();
        {
            let cache = FsPrefixCache::open(dir.path(), 8).unwrap();
            cache.insert(entry("m", &[1, 2, 3], b"state-A"));
            cache.insert(entry("m", &[1, 2, 3, 4, 5], b"state-longer"));
        }
        // Reopen — the in-memory shadow rebuilds from disk.
        let cache = FsPrefixCache::open(dir.path(), 8).unwrap();
        assert_eq!(cache.len(), 2);
        let hit = cache.longest_prefix(&key("m", &[1, 2, 3, 4])).unwrap();
        assert_eq!(hit.matched_tokens, 4);
        assert_eq!(hit.entry.state, b"state-longer");
        let exact = cache.exact(&key("m", &[1, 2, 3])).unwrap();
        assert_eq!(exact.state, b"state-A");
    }

    #[test]
    fn fs_cache_persists_bytes_verbatim_not_base64() {
        // State bytes must land as raw binary in the .bin file
        // — no base64/JSON encoding tax on the KV blob.
        let dir = TempDir::new().unwrap();
        let cache = FsPrefixCache::open(dir.path(), 4).unwrap();
        let raw = vec![0xFFu8, 0x00, 0x7F, 0x80, 0xAB];
        cache.insert(entry("m", &[7], &raw));
        let mut hit_bin = None;
        for f in std::fs::read_dir(dir.path()).unwrap() {
            let p = f.unwrap().path();
            if p.extension().and_then(|s| s.to_str()) == Some("bin") {
                hit_bin = Some(p);
            }
        }
        let bin_path = hit_bin.expect("no .bin file written");
        assert_eq!(std::fs::read(bin_path).unwrap(), raw);
    }

    #[test]
    fn fs_cache_evicts_and_removes_files() {
        let dir = TempDir::new().unwrap();
        let cache = FsPrefixCache::open(dir.path(), 2).unwrap();
        cache.insert(entry("m", &[1], b"A"));
        cache.insert(entry("m", &[2], b"B"));
        cache.insert(entry("m", &[3], b"C"));  // evicts A
        assert_eq!(cache.len(), 2);
        // Reopen — evicted A must not resurrect.
        let reopened = FsPrefixCache::open(dir.path(), 2).unwrap();
        assert_eq!(reopened.len(), 2);
        assert!(reopened.exact(&key("m", &[1])).is_none(), "evicted entry resurrected");
        assert!(reopened.exact(&key("m", &[2])).is_some());
        assert!(reopened.exact(&key("m", &[3])).is_some());
    }

    #[test]
    fn fs_cache_tolerates_orphan_json_missing_bin() {
        // A partial write (json written, bin missing) must be
        // skipped rather than surface a poisoned entry.
        let dir = TempDir::new().unwrap();
        let orphan_key = key("m", &[42]);
        let hex = orphan_key.content_hash_hex();
        std::fs::write(
            dir.path().join(format!("{hex}.json")),
            serde_json::to_vec(&orphan_key).unwrap(),
        ).unwrap();
        // No .bin file.
        let cache = FsPrefixCache::open(dir.path(), 8).unwrap();
        assert_eq!(cache.len(), 0, "orphan .json without .bin must be skipped");
    }

    #[test]
    fn fs_cache_tolerates_malformed_json() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("garbage.json"), b"{not valid json").unwrap();
        std::fs::write(dir.path().join("garbage.bin"), b"whatever").unwrap();
        let cache = FsPrefixCache::open(dir.path(), 8).unwrap();
        assert_eq!(cache.len(), 0, "malformed .json must be skipped");
    }

    #[test]
    fn fs_cache_reinsert_refreshes_recency_on_disk_too() {
        let dir = TempDir::new().unwrap();
        {
            let cache = FsPrefixCache::open(dir.path(), 2).unwrap();
            cache.insert(entry("m", &[1], b"A"));
            cache.insert(entry("m", &[2], b"B"));
            cache.insert(entry("m", &[1], b"A2"));  // refresh A
            cache.insert(entry("m", &[3], b"C"));   // evicts B
        }
        let reopened = FsPrefixCache::open(dir.path(), 2).unwrap();
        assert!(reopened.exact(&key("m", &[1])).is_some());
        assert!(reopened.exact(&key("m", &[3])).is_some());
        assert!(reopened.exact(&key("m", &[2])).is_none(), "B was oldest, must have been evicted");
    }
}
