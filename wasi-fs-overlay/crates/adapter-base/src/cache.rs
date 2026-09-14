//! Small path→descriptor cache to avoid re-opening the same
//! `wasi:filesystem` descriptor on every backing call.
//!
//! Motivation: the overlay's copy-up loop reads a base file in 64 KiB
//! chunks, calling `backing.read(path, offset, len)` once per chunk.
//! Without caching, each chunk re-opens the descriptor. This cache
//! keeps a small MRU set of open descriptors so repeated reads (or
//! writes) on the same path reuse a single wasi handle.
//!
//! # Design
//!
//! * Bounded by `capacity` — a wide directory walk mustn't hold every
//!   file open. Eviction drops the descriptor which closes the wasi
//!   handle, giving us free GC.
//! * `Vec`-backed LRU. At the default capacity (32) the O(n) scan and
//!   `insert(0, …)` shuffle are negligible and avoid a dependency on
//!   `linked-hash-map`.
//! * Generic over the descriptor type `D` so unit tests can drive it
//!   with plain values (String, u32) without needing a live
//!   wasi:filesystem host.
//! * Wrapped in a `thread_local!` in the adapters — wasm components
//!   are single-threaded and `wt::Descriptor` isn't `Sync`, matching
//!   the existing `ROOT` cell's shape.
//!
//! # Correctness rules
//!
//! * Never insert a poison entry: if `open` fails, propagate the
//!   error and leave the cache untouched.
//! * Never cache directory descriptors used for `read-directory` —
//!   those are drained at read time and the parent open buys us
//!   nothing after that.
//! * Mutating backing methods (`unlink`, `remove_dir`, `rename`,
//!   `create_dir`) must invalidate any cached entry at (or under) the
//!   affected path so a stale descriptor never survives a
//!   filesystem-level change.

use std::cell::RefCell;

/// Path-keyed LRU cache of open descriptors.
///
/// Generic on `D` so the cache logic can be unit-tested without a
/// wasm host. Adapters instantiate it as
/// `DescriptorCache<wt::Descriptor>`.
pub struct DescriptorCache<D> {
    /// Front (index 0) = most recently used. `Vec` rather than a
    /// linked-list is fine at capacity ~32 — the shuffle cost is
    /// dwarfed by the wasi call it's saving.
    entries: RefCell<Vec<(String, D)>>,
    capacity: usize,
}

impl<D> DescriptorCache<D> {
    /// Create an empty cache bounded at `capacity` entries.
    pub fn new(capacity: usize) -> Self {
        Self {
            entries: RefCell::new(Vec::new()),
            capacity,
        }
    }

    /// Fetch or open the descriptor for `path`, then invoke `use_it`
    /// on it. On cache hit, promote the entry to MRU position. On
    /// cache miss, call `open` — if it fails, propagate the error
    /// and leave the cache untouched (no poison entry). If it
    /// succeeds, insert at MRU, evict the LRU tail if over capacity,
    /// then invoke `use_it`.
    ///
    /// `use_it` is invoked while the internal `RefCell` is borrowed,
    /// so it must not re-enter the cache (call `with`, `invalidate`
    /// etc.). The adapters' `use_it` closures are simple wasi calls
    /// like `fh.read(…)` — no reentrance.
    pub fn with<R, E>(
        &self,
        path: &str,
        open: impl FnOnce() -> Result<D, E>,
        use_it: impl FnOnce(&D) -> R,
    ) -> Result<R, E> {
        // Fast path: cache hit → promote to MRU and use.
        {
            let mut entries = self.entries.borrow_mut();
            if let Some(pos) = entries.iter().position(|(p, _)| p == path) {
                if pos != 0 {
                    // Move-to-front: O(n) `remove` + `insert`, but n
                    // is small (`capacity` = 32 in practice).
                    let entry = entries.remove(pos);
                    entries.insert(0, entry);
                }
                return Ok(use_it(&entries[0].1));
            }
        }

        // Cache miss. Open outside the borrow so a re-entrant open
        // (should one ever happen) can't deadlock the RefCell.
        // Propagating an open error WITHOUT touching the cache is
        // deliberate — a poisoned entry would turn a transient
        // permission error into a permanent one.
        let desc = open()?;

        let mut entries = self.entries.borrow_mut();
        entries.insert(0, (path.to_string(), desc));
        // Evict LRU tail. Dropping the descriptor closes the wasi
        // handle — that's the intended GC.
        if entries.len() > self.capacity {
            entries.pop();
        }
        Ok(use_it(&entries[0].1))
    }

    /// Drop the cached descriptor for `path` (if any). Called from
    /// mutating backing methods that would otherwise leave a stale
    /// handle behind (`unlink`, `create_dir` collision, etc.).
    ///
    /// adapter-base's read-only surface never invokes this; it's
    /// kept on the shared API so both crates can use the same
    /// cache module verbatim.
    #[allow(dead_code)]
    pub fn invalidate(&self, path: &str) {
        let mut entries = self.entries.borrow_mut();
        entries.retain(|(p, _)| p != path);
    }

    /// Drop every cached descriptor whose path starts with `prefix`.
    /// The caller supplies the trailing separator when they want
    /// directory semantics — `invalidate_prefix("a/")` won't touch
    /// `"ab"`. This is deliberate: it lets the caller decide whether
    /// to strip exactly one entry or a whole subtree.
    ///
    /// adapter-base's read-only surface never invokes this; kept
    /// on the shared API so both crates can use the same cache
    /// module verbatim.
    #[allow(dead_code)]
    pub fn invalidate_prefix(&self, prefix: &str) {
        let mut entries = self.entries.borrow_mut();
        entries.retain(|(p, _)| !p.starts_with(prefix));
    }

    /// Number of currently-cached entries. Test-only helper.
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.borrow().len()
    }

    /// Snapshot of currently-cached paths, MRU first. Test-only.
    #[cfg(test)]
    pub fn paths(&self) -> Vec<String> {
        self.entries
            .borrow()
            .iter()
            .map(|(p, _)| p.clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// Count how many times `open` was invoked. Lets us assert that
    /// a cache hit skips the open callback.
    fn opens_counter() -> Cell<u32> {
        Cell::new(0)
    }

    #[test]
    fn hit_skips_open() {
        let cache: DescriptorCache<u32> = DescriptorCache::new(4);
        let opens = opens_counter();

        // Miss → open called.
        let r = cache
            .with(
                "a",
                || {
                    opens.set(opens.get() + 1);
                    Ok::<u32, ()>(1)
                },
                |d| *d,
            )
            .unwrap();
        assert_eq!(r, 1);
        assert_eq!(opens.get(), 1);

        // Hit → open NOT called; cached value returned.
        let r = cache
            .with(
                "a",
                || {
                    opens.set(opens.get() + 1);
                    Ok::<u32, ()>(99)
                },
                |d| *d,
            )
            .unwrap();
        assert_eq!(r, 1);
        assert_eq!(opens.get(), 1);
    }

    #[test]
    fn lru_eviction_drops_oldest() {
        let cache: DescriptorCache<u32> = DescriptorCache::new(2);

        cache.with("a", || Ok::<u32, ()>(1), |_| ()).unwrap();
        cache.with("b", || Ok::<u32, ()>(2), |_| ()).unwrap();
        // At capacity. Now insert "c" → "a" (LRU) evicted.
        cache.with("c", || Ok::<u32, ()>(3), |_| ()).unwrap();

        // MRU-first: c, b — a is gone.
        assert_eq!(cache.paths(), vec!["c".to_string(), "b".to_string()]);
        assert_eq!(cache.len(), 2);
    }

    #[test]
    fn hit_promotes_to_mru() {
        let cache: DescriptorCache<u32> = DescriptorCache::new(3);

        cache.with("a", || Ok::<u32, ()>(1), |_| ()).unwrap();
        cache.with("b", || Ok::<u32, ()>(2), |_| ()).unwrap();
        cache.with("c", || Ok::<u32, ()>(3), |_| ()).unwrap();
        // Order MRU→LRU: c, b, a.
        // Touch "a" → it becomes MRU.
        cache
            .with::<(), ()>("a", || panic!("should be cache hit"), |_| ())
            .unwrap();
        assert_eq!(
            cache.paths(),
            vec!["a".to_string(), "c".to_string(), "b".to_string()]
        );

        // Insert "d" → LRU ("b") evicted, not "a".
        cache.with("d", || Ok::<u32, ()>(4), |_| ()).unwrap();
        assert_eq!(
            cache.paths(),
            vec!["d".to_string(), "a".to_string(), "c".to_string()]
        );
    }

    #[test]
    fn open_failure_does_not_poison() {
        let cache: DescriptorCache<u32> = DescriptorCache::new(4);

        // First attempt fails — cache stays empty.
        let err = cache
            .with("a", || Err::<u32, &'static str>("nope"), |d| *d)
            .unwrap_err();
        assert_eq!(err, "nope");
        assert_eq!(cache.len(), 0);

        // Second attempt succeeds — normal insert.
        cache
            .with("a", || Ok::<u32, &'static str>(7), |d| *d)
            .unwrap();
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.paths(), vec!["a".to_string()]);
    }

    #[test]
    fn invalidate_removes_single() {
        let cache: DescriptorCache<u32> = DescriptorCache::new(4);
        cache.with("a", || Ok::<u32, ()>(1), |_| ()).unwrap();
        cache.with("b", || Ok::<u32, ()>(2), |_| ()).unwrap();

        cache.invalidate("a");
        assert_eq!(cache.paths(), vec!["b".to_string()]);

        // Idempotent — invalidating a missing key is a no-op.
        cache.invalidate("a");
        assert_eq!(cache.paths(), vec!["b".to_string()]);
    }

    #[test]
    fn invalidate_prefix_removes_subtree() {
        let cache: DescriptorCache<u32> = DescriptorCache::new(8);
        cache.with("dir/a", || Ok::<u32, ()>(1), |_| ()).unwrap();
        cache.with("dir/b", || Ok::<u32, ()>(2), |_| ()).unwrap();
        cache.with("dir/sub/c", || Ok::<u32, ()>(3), |_| ()).unwrap();
        cache.with("other", || Ok::<u32, ()>(4), |_| ()).unwrap();
        cache.with("dirt", || Ok::<u32, ()>(5), |_| ()).unwrap();

        // Caller adds trailing "/" to get subtree semantics; without
        // it "dirt" would also be swept, which we want to avoid.
        cache.invalidate_prefix("dir/");
        let remaining: Vec<String> = {
            let mut ps = cache.paths();
            ps.sort();
            ps
        };
        assert_eq!(remaining, vec!["dirt".to_string(), "other".to_string()]);
    }

    #[test]
    fn eviction_drops_descriptor() {
        // A stand-in "descriptor" that increments a drop counter,
        // proving that eviction actually runs `Drop` — which for the
        // real `wt::Descriptor` is what closes the wasi handle.
        struct DropCounter<'a>(&'a Cell<u32>);
        impl Drop for DropCounter<'_> {
            fn drop(&mut self) {
                self.0.set(self.0.get() + 1);
            }
        }

        let drops = Cell::new(0);
        let cache: DescriptorCache<DropCounter> = DescriptorCache::new(1);

        cache
            .with("a", || Ok::<_, ()>(DropCounter(&drops)), |_| ())
            .unwrap();
        assert_eq!(drops.get(), 0);

        // Insert "b" → "a"'s DropCounter is evicted → Drop runs.
        cache
            .with("b", || Ok::<_, ()>(DropCounter(&drops)), |_| ())
            .unwrap();
        assert_eq!(drops.get(), 1);

        // Explicit invalidate → drop for "b".
        cache.invalidate("b");
        assert_eq!(drops.get(), 2);
    }
}
