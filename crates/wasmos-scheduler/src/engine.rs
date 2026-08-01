//! Scheduler engine — Slice S1 placeholder.
//!
//! Slice S1 [`SchedulerEngine`] is a **handle around the store**.
//! It carries no tokio timers, no dispatch task, no
//! [`wasmos_sql_types::ProcedureDispatcher`] callback. It exists so
//! the provider (see `provider.rs`) has one single object to hold
//! and Slice S2 can grow it into the real driver without changing
//! the provider's constructor shape.
//!
//! ADR-0013 §Sync-invoke → async-tokio bridging lands with Slice S2:
//!
//! - `SchedulerEngine::spawn(rt_handle, store)` will start the
//!   driver task on the ambient tokio runtime.
//! - `mpsc::UnboundedSender<SchedulerCmd>` + oneshot-reply protocol
//!   for the sync `invoke` path.
//! - `ArcSwap<Snapshot>` for the metadata read fast path.
//! - `Arc<dyn ProcedureDispatcher>` for the re-entrant firing path.
//!
//! None of that ships in S1; only the store handle does. Every
//! Slice-S1 procedure handler reads/writes through
//! [`SchedulerEngine::store`] directly.

use std::sync::Arc;

use crate::store::SchedulerStore;

/// The scheduler's public handle. Slice S1 is a thin wrapper over
/// the store; Slice S2 grows the timer + dispatch fields.
///
/// Kept as `Arc`-friendly (fields are all `Arc<...>` or `Send +
/// Sync`) so the caller can `Arc::new(engine)` and clone the
/// handle into both the procedure provider (sync callers) and the
/// future driver task (async, Slice S2) without contention.
#[derive(Debug, Clone)]
pub struct SchedulerEngine {
    store: Arc<dyn SchedulerStore>,
}

impl SchedulerEngine {
    /// Construct an engine backed by the given store. Infallible in
    /// Slice S1 — no I/O, no runtime handle acquisition.
    ///
    /// Slice S2 will introduce `SchedulerEngine::spawn(rt_handle,
    /// store)` on top of this — the current `new` stays for
    /// tests / dev harnesses that never want a live driver.
    #[must_use]
    pub fn new(store: Arc<dyn SchedulerStore>) -> Self {
        Self { store }
    }

    /// The backing store. Every Slice-S1 procedure handler reads
    /// through this. Returned as an `&Arc` so the caller can clone
    /// it cheaply into a downstream closure if needed (the
    /// procedure handlers do not, but a Slice-S2 test that spawns a
    /// second driver task will).
    #[must_use]
    pub fn store(&self) -> &Arc<dyn SchedulerStore> {
        &self.store
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::{Job, Trigger};
    use crate::store::InMemoryStore;
    use uuid::Uuid;

    #[test]
    fn engine_exposes_backing_store() {
        let store: Arc<dyn SchedulerStore> = Arc::new(InMemoryStore::new());
        let engine = SchedulerEngine::new(store.clone());
        let job = Job::new(
            Uuid::now_v7(),
            "n".into(),
            "wasmos.system.refresh".into(),
            "[]".into(),
            Trigger::OnceOnBoot,
            0,
        );
        engine.store().put_job(job.clone()).unwrap();
        assert_eq!(store.list_jobs().unwrap().len(), 1);
    }

    #[test]
    fn engine_clone_shares_store() {
        // Slice-S2 will lean on this: the driver task holds one
        // clone, the provider holds another, both see the same
        // rows.
        let store: Arc<dyn SchedulerStore> = Arc::new(InMemoryStore::new());
        let engine = SchedulerEngine::new(store);
        let clone = engine.clone();
        let job = Job::new(
            Uuid::now_v7(),
            "shared".into(),
            "wasmos.system.refresh".into(),
            "[]".into(),
            Trigger::OnceOnBoot,
            0,
        );
        engine.store().put_job(job).unwrap();
        assert_eq!(clone.store().list_jobs().unwrap().len(), 1);
    }
}
