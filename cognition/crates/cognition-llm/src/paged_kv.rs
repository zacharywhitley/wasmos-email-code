//! §35 Paged KV allocator — engine-generic page manager.
//!
//! LLM KV caches grow linearly with sequence length and can
//! easily exceed the raw model weight footprint. Allocating them
//! as one contiguous tensor per session is wasteful when
//! sessions have divergent lengths — vLLM's paged-attention
//! approach breaks the cache into fixed-size pages and shares
//! the page pool across sessions.
//!
//! This module ships the pool + allocation policy above the
//! engine SPI. Real backends that want a paged KV plug their
//! per-page tensor into [`PagedKvBlock`] and route their
//! attention kernel through the block table. The allocator
//! itself is engine-agnostic — pages are opaque byte
//! containers that the backend reinterprets.
//!
//! # What's here
//!
//! * [`PageId`] — 32-bit page identifier. Wrapping arithmetic-
//!   safe (never reused within a session).
//! * [`PagedKvAllocator`] — a fixed-capacity pool. Sessions
//!   allocate blocks on demand; freed pages return to the pool.
//! * [`SessionPageTable`] — one per active session. Ordered
//!   list of pages the session is currently using, with the
//!   token count filled in each page.
//! * LRU-ish eviction: when the pool is empty and a new session
//!   wants a page, the caller can ask for a global victim
//!   (`PagedKvAllocator::evict_least_recently_used`) — which
//!   returns the coldest allocated page + which session owns
//!   it. The session gets a chance to persist that page's KV
//!   before releasing.
//!
//! # What's not here
//!
//! * The KV tensor layout inside a page (backend-specific).
//! * Copy-on-write across sessions (§35 planned).
//! * Priority weighting — first-fit LRU only.

use std::collections::{HashMap, VecDeque};

/// Opaque page identifier. Assigned sequentially by
/// [`PagedKvAllocator`]; never reused (a freed page returns
/// its slot but keeps its id-slot semantics).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct PageId(pub u32);

/// One session's page table — the ordered list of pages the
/// session is currently occupying. The last entry is the
/// "hot" page (mutated on the next decode step); every earlier
/// entry is full.
#[derive(Clone, Debug, Default)]
pub struct SessionPageTable {
    pub session_id: u64,
    pub pages: Vec<PageId>,
    /// Number of tokens the last (hot) page currently holds.
    pub tail_tokens: u32,
}

impl SessionPageTable {
    /// Total token count across every page in this table.
    /// Assumes every full page is `page_size` tokens.
    pub fn token_count(&self, page_size: u32) -> u64 {
        if self.pages.is_empty() {
            return 0;
        }
        let full_pages = (self.pages.len() - 1) as u64;
        full_pages * page_size as u64 + self.tail_tokens as u64
    }
}

/// Fixed-capacity paged KV allocator.
///
/// `total_pages` is the pool size. `page_size` is how many
/// tokens a full page holds — passed here for accounting only,
/// not for the tensor layout.
#[derive(Debug)]
pub struct PagedKvAllocator {
    /// Total pool size. Set at construction.
    total_pages: u32,
    /// Page size in tokens.
    page_size: u32,
    /// Next PageId to hand out.
    next_id: u32,
    /// Free page slots ready to reuse. Filled with newly-
    /// released page ids by `free_page`.
    free: VecDeque<PageId>,
    /// Session-id → page table.
    tables: HashMap<u64, SessionPageTable>,
    /// LRU order — newest page first. `PageId`s appear once
    /// they leave the free list.
    lru: VecDeque<(u64 /* session */, PageId)>,
}

impl PagedKvAllocator {
    pub fn new(total_pages: u32, page_size: u32) -> Self {
        assert!(total_pages > 0, "PagedKvAllocator needs at least 1 page");
        assert!(page_size > 0, "PagedKvAllocator page_size must be > 0");
        Self {
            total_pages,
            page_size,
            next_id: 0,
            free: VecDeque::new(),
            tables: HashMap::new(),
            lru: VecDeque::new(),
        }
    }

    /// Configured pool size.
    pub fn total_pages(&self) -> u32 {
        self.total_pages
    }

    /// Configured page size.
    pub fn page_size(&self) -> u32 {
        self.page_size
    }

    /// Number of pages currently allocated (not on the free
    /// list). Sum over all session tables.
    pub fn allocated_pages(&self) -> u32 {
        self.tables.values().map(|t| t.pages.len() as u32).sum()
    }

    /// Number of pages currently available (free-list + never-
    /// yet-issued).
    pub fn free_pages(&self) -> u32 {
        self.total_pages.saturating_sub(self.allocated_pages())
    }

    /// Register a new session. Idempotent — re-registering a
    /// session with an existing id resets its page table to
    /// empty (the caller is responsible for freeing any pages
    /// the previous incarnation held first, if they want that).
    pub fn open_session(&mut self, session_id: u64) {
        self.tables.insert(
            session_id,
            SessionPageTable {
                session_id,
                pages: Vec::new(),
                tail_tokens: 0,
            },
        );
    }

    /// Look up a session's page table.
    pub fn table(&self, session_id: u64) -> Option<&SessionPageTable> {
        self.tables.get(&session_id)
    }

    /// Allocate a fresh page for `session_id`. Returns the new
    /// page id, or `None` if the pool is exhausted. Callers
    /// hitting `None` can try `evict_least_recently_used` to
    /// free a victim page and retry.
    pub fn allocate_page(&mut self, session_id: u64) -> Option<PageId> {
        if self.allocated_pages() >= self.total_pages {
            return None;
        }
        let id = self.free.pop_front().unwrap_or_else(|| {
            let id = PageId(self.next_id);
            self.next_id = self.next_id.wrapping_add(1);
            id
        });
        let table = self
            .tables
            .entry(session_id)
            .or_insert_with(|| SessionPageTable {
                session_id,
                pages: Vec::new(),
                tail_tokens: 0,
            });
        // A newly allocated page starts as the hot page — its
        // tail_tokens resets to 0.
        table.pages.push(id);
        table.tail_tokens = 0;
        self.lru.push_back((session_id, id));
        Some(id)
    }

    /// Update the hot-page tail token count for a session.
    /// Callers invoke this after each decode step so the
    /// allocator knows when the page fills and a new one is
    /// needed. Returns `Err(String)` if the session has no
    /// pages yet.
    pub fn set_tail_tokens(
        &mut self,
        session_id: u64,
        tail_tokens: u32,
    ) -> Result<(), String> {
        let table = self
            .tables
            .get_mut(&session_id)
            .ok_or_else(|| format!("session {session_id} has no page table"))?;
        if table.pages.is_empty() {
            return Err(format!(
                "session {session_id} has no allocated pages — call allocate_page first"
            ));
        }
        table.tail_tokens = tail_tokens.min(self.page_size);
        Ok(())
    }

    /// Convenience: return `true` if the session's hot page has
    /// tokens equal to the page size and thus needs a new page
    /// for the next decode step.
    pub fn hot_page_full(&self, session_id: u64) -> bool {
        self.tables
            .get(&session_id)
            .map(|t| !t.pages.is_empty() && t.tail_tokens >= self.page_size)
            .unwrap_or(false)
    }

    /// Free a specific page. Removes it from the session's
    /// page list. Returns `Err` when the page wasn't held by
    /// the named session.
    pub fn free_page(&mut self, session_id: u64, page: PageId) -> Result<(), String> {
        let table = self
            .tables
            .get_mut(&session_id)
            .ok_or_else(|| format!("session {session_id} has no page table"))?;
        let pos = table
            .pages
            .iter()
            .position(|&p| p == page)
            .ok_or_else(|| format!("session {session_id} does not hold page {page:?}"))?;
        table.pages.remove(pos);
        if table.pages.is_empty() {
            table.tail_tokens = 0;
        } else if pos == table.pages.len() {
            // We freed the tail — the new tail's token count is
            // undefined to us. Reset to page_size (assumed full)
            // as a conservative caller signal; downstream can
            // set_tail_tokens after refilling.
            table.tail_tokens = self.page_size;
        }
        self.lru.retain(|&(s, p)| !(s == session_id && p == page));
        self.free.push_back(page);
        Ok(())
    }

    /// Close a session — free every page it holds. Returns the
    /// list of freed pages so the caller can persist them if
    /// needed before they get reused.
    pub fn close_session(&mut self, session_id: u64) -> Vec<PageId> {
        let table = match self.tables.remove(&session_id) {
            Some(t) => t,
            None => return Vec::new(),
        };
        for &p in &table.pages {
            self.lru.retain(|&(s, pp)| !(s == session_id && pp == p));
            self.free.push_back(p);
        }
        table.pages
    }

    /// Find the least-recently-referenced page across all
    /// sessions. Callers use this as an eviction candidate when
    /// [`Self::allocate_page`] returns `None` and they need
    /// room for a new page.
    ///
    /// Returns `None` when nothing is allocated (nothing to
    /// evict). The returned page is NOT freed — the caller
    /// evicts by calling `free_page` after persisting the page's
    /// KV state.
    pub fn evict_least_recently_used(&self) -> Option<(u64, PageId)> {
        self.lru.front().copied()
    }

    /// Touch a page — moves it to the "most recently used" end
    /// of the LRU queue. Callers invoke this at each decode
    /// step for the hot page (and for any page the attention
    /// kernel read from) so future evictions preferentially
    /// discard truly cold pages.
    pub fn touch(&mut self, session_id: u64, page: PageId) {
        self.lru.retain(|&(s, p)| !(s == session_id && p == page));
        self.lru.push_back((session_id, page));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[should_panic(expected = "at least 1 page")]
    fn zero_pool_panics() {
        PagedKvAllocator::new(0, 16);
    }

    #[test]
    fn free_pages_starts_at_total() {
        let a = PagedKvAllocator::new(8, 16);
        assert_eq!(a.free_pages(), 8);
        assert_eq!(a.allocated_pages(), 0);
    }

    #[test]
    fn allocate_reduces_free_count() {
        let mut a = PagedKvAllocator::new(4, 16);
        let p = a.allocate_page(1).unwrap();
        assert_eq!(p, PageId(0));
        assert_eq!(a.free_pages(), 3);
        assert_eq!(a.allocated_pages(), 1);
    }

    #[test]
    fn allocate_returns_none_when_exhausted() {
        let mut a = PagedKvAllocator::new(2, 16);
        a.allocate_page(1).unwrap();
        a.allocate_page(2).unwrap();
        assert_eq!(a.allocate_page(3), None);
    }

    #[test]
    fn free_page_returns_to_pool() {
        let mut a = PagedKvAllocator::new(2, 16);
        let p1 = a.allocate_page(1).unwrap();
        a.allocate_page(2).unwrap();
        assert_eq!(a.free_pages(), 0);
        a.free_page(1, p1).unwrap();
        assert_eq!(a.free_pages(), 1);
    }

    #[test]
    fn close_session_frees_all_pages_held() {
        let mut a = PagedKvAllocator::new(4, 16);
        a.allocate_page(1).unwrap();
        a.allocate_page(1).unwrap();
        a.allocate_page(2).unwrap();
        assert_eq!(a.allocated_pages(), 3);
        let freed = a.close_session(1);
        assert_eq!(freed.len(), 2);
        assert_eq!(a.allocated_pages(), 1);
    }

    #[test]
    fn set_tail_tokens_saturates_at_page_size() {
        let mut a = PagedKvAllocator::new(4, 16);
        a.allocate_page(1).unwrap();
        a.set_tail_tokens(1, 100).unwrap();
        assert_eq!(a.table(1).unwrap().tail_tokens, 16);
    }

    #[test]
    fn hot_page_full_reflects_tail_tokens() {
        let mut a = PagedKvAllocator::new(4, 16);
        a.allocate_page(1).unwrap();
        assert!(!a.hot_page_full(1));
        a.set_tail_tokens(1, 16).unwrap();
        assert!(a.hot_page_full(1));
    }

    #[test]
    fn token_count_matches_full_pages_plus_tail() {
        let mut a = PagedKvAllocator::new(4, 16);
        a.allocate_page(1).unwrap();
        a.allocate_page(1).unwrap();
        // First page is full, second has 3 tokens.
        a.set_tail_tokens(1, 3).unwrap();
        assert_eq!(a.table(1).unwrap().token_count(16), 16 + 3);
    }

    #[test]
    fn lru_evicts_oldest_page_first() {
        let mut a = PagedKvAllocator::new(3, 16);
        let p1 = a.allocate_page(10).unwrap();
        let _p2 = a.allocate_page(11).unwrap();
        let _p3 = a.allocate_page(12).unwrap();
        // Touch p1 → moves to newest. Next eviction should
        // pick p2.
        a.touch(10, p1);
        let victim = a.evict_least_recently_used().unwrap();
        assert_eq!(victim.0, 11);
    }

    #[test]
    fn set_tail_tokens_errors_on_unknown_session() {
        let mut a = PagedKvAllocator::new(4, 16);
        let err = a.set_tail_tokens(9999, 4).unwrap_err();
        assert!(err.contains("no page table"), "err: {err}");
    }

    #[test]
    fn set_tail_tokens_errors_when_no_pages_allocated() {
        let mut a = PagedKvAllocator::new(4, 16);
        a.open_session(1);
        let err = a.set_tail_tokens(1, 4).unwrap_err();
        assert!(err.contains("no allocated pages"), "err: {err}");
    }

    #[test]
    fn free_page_errors_when_session_does_not_hold_it() {
        let mut a = PagedKvAllocator::new(4, 16);
        let p1 = a.allocate_page(1).unwrap();
        a.allocate_page(2).unwrap();
        let err = a.free_page(2, p1).unwrap_err();
        assert!(err.contains("does not hold"), "err: {err}");
    }
}
