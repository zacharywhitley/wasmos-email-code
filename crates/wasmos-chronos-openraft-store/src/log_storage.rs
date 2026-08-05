//! In-memory `RaftLogStorage<C>` — the raft log half of every Chronos
//! replica.
//!
//! Shape mirrors `openraft-wasm-storage::MemLogStorage` verbatim; see
//! the Cargo.toml note for why this crate ships its own copy instead
//! of depending on that upstream one (WASI-runtime dep + `main`-
//! tracking openraft resolution collision).
//!
//! # Constraints
//!
//! `!Send` — uses `Rc<RefCell<..>>` internally so a reader clone
//! obtained through `get_log_reader` sees the same live log as the
//! writer. Must run on one `tokio::task::LocalSet`.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt::Debug;
use std::io;
use std::ops::RangeBounds;
use std::rc::Rc;

use openraft::entry::RaftEntry;
use openraft::storage::{IOFlushed, LogState, RaftLogReader, RaftLogStorage};
use openraft::{LogId, OptionalSend, RaftTypeConfig};

/// Shared state — behind `Rc<RefCell<..>>` so `get_log_reader` clones
/// see live writes.
struct Inner<C: RaftTypeConfig> {
    last_purged: Option<LogId<C>>,
    log: BTreeMap<u64, C::Entry>,
    vote: Option<C::Vote>,
}

/// In-memory raft log storage.
pub struct MemLogStorage<C: RaftTypeConfig> {
    inner: Rc<RefCell<Inner<C>>>,
}

impl<C: RaftTypeConfig> Default for MemLogStorage<C>
where
    C::Entry: Clone,
{
    fn default() -> Self {
        Self::new()
    }
}

impl<C: RaftTypeConfig> MemLogStorage<C>
where
    C::Entry: Clone,
{
    /// Empty log storage.
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Rc::new(RefCell::new(Inner {
                last_purged: None,
                log: BTreeMap::new(),
                vote: None,
            })),
        }
    }
}

impl<C: RaftTypeConfig> Clone for MemLogStorage<C> {
    fn clone(&self) -> Self {
        Self {
            inner: Rc::clone(&self.inner),
        }
    }
}

impl<C: RaftTypeConfig> Inner<C>
where
    C::Entry: RaftEntry<C>,
{
    fn last_log_id(&self) -> Option<LogId<C>> {
        self.log
            .iter()
            .next_back()
            .map(|(_, entry)| entry.log_id())
            .or_else(|| self.last_purged.clone())
    }
}

impl<C: RaftTypeConfig> RaftLogReader<C> for MemLogStorage<C>
where
    C::Entry: RaftEntry<C> + Clone,
{
    async fn try_get_log_entries<RB: RangeBounds<u64> + Clone + Debug + OptionalSend>(
        &mut self,
        range: RB,
    ) -> Result<Vec<C::Entry>, io::Error> {
        let inner = self.inner.borrow();
        Ok(inner
            .log
            .range(range)
            .map(|(_, entry)| entry.clone())
            .collect())
    }

    async fn read_vote(&mut self) -> Result<Option<C::Vote>, io::Error> {
        Ok(self.inner.borrow().vote.clone())
    }
}

impl<C: RaftTypeConfig> RaftLogStorage<C> for MemLogStorage<C>
where
    C::Entry: RaftEntry<C> + Clone,
{
    type LogReader = Self;

    async fn get_log_state(&mut self) -> Result<LogState<C>, io::Error> {
        let inner = self.inner.borrow();
        Ok(LogState {
            last_purged_log_id: inner.last_purged.clone(),
            last_log_id: inner.last_log_id(),
        })
    }

    async fn get_log_reader(&mut self) -> Self::LogReader {
        self.clone()
    }

    async fn save_vote(&mut self, vote: &C::Vote) -> Result<(), io::Error> {
        self.inner.borrow_mut().vote = Some(vote.clone());
        Ok(())
    }

    async fn append<I>(&mut self, entries: I, callback: IOFlushed<C>) -> Result<(), io::Error>
    where
        I: IntoIterator<Item = C::Entry> + OptionalSend,
        I::IntoIter: OptionalSend,
    {
        let mut inner = self.inner.borrow_mut();
        for entry in entries {
            let log_id = entry.log_id();
            inner.log.insert(log_id.index, entry);
        }
        drop(inner);
        callback.io_completed(Ok(()));
        Ok(())
    }

    async fn truncate_after(&mut self, last_log_id: Option<LogId<C>>) -> Result<(), io::Error> {
        let start_index = last_log_id.map_or(0, |id| id.index + 1);
        let mut inner = self.inner.borrow_mut();
        let to_remove: Vec<_> = inner.log.range(start_index..).map(|(k, _)| *k).collect();
        for key in to_remove {
            inner.log.remove(&key);
        }
        Ok(())
    }

    async fn purge(&mut self, log_id: LogId<C>) -> Result<(), io::Error> {
        let index = log_id.index;
        let mut inner = self.inner.borrow_mut();
        inner.last_purged = Some(log_id);
        let to_remove: Vec<_> = inner.log.range(..=index).map(|(k, _)| *k).collect();
        for key in to_remove {
            inner.log.remove(&key);
        }
        Ok(())
    }
}
