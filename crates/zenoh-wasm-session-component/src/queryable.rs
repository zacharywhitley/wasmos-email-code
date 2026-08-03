// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 73 — Queryable resource split.
//
// Extracted from lib.rs during the M73 per-resource split. Owns the
// upstream `Queryable<FifoChannelHandler<Query>>` and drains queries
// via the handler's `try_recv` (non-blocking, matches
// `next-query: option<query>`).

use std::sync::Mutex;

use zenoh::handlers::FifoChannelHandler;
use zenoh::query::{Query as ZenohQuery, Queryable as ZenohQueryable};

use crate::bindings::exports::zenoh::runtime::session::{
    GuestQueryable, Query as QueryResourceHandle,
};
use crate::query::QueryResource;

/// The Rust type wrapped by the WIT `resource queryable`. Owns the
/// upstream `Queryable<FifoChannelHandler<Query>>` and drains queries
/// via the handler's `try_recv` (non-blocking, matches
/// `next-query: option<query>`).
pub(crate) struct QueryableResource {
    /// The upstream queryable + its fifo channel handler. `Mutex<Option<
    /// ... >>` so `close` can undeclare + drop early; drop of the
    /// resource without close also undeclares via
    /// `Queryable::Drop`.
    pub(crate) inner: Mutex<Option<ZenohQueryable<FifoChannelHandler<ZenohQuery>>>>,
}

// ---------------------------------------------------------------------------
// Guest impl for the `queryable` resource (Milestone 7).
// ---------------------------------------------------------------------------

impl GuestQueryable for QueryableResource {
    fn next_query(&self) -> Option<QueryResourceHandle> {
        let inner = self.inner.lock().unwrap();
        let queryable = inner.as_ref()?;
        // `Queryable` derefs to its handler — a
        // `FifoChannelHandler<Query>`. try_recv is non-blocking; empty
        // channel and disconnect both map to `None`, same as
        // subscription. Callers observe close via a caller-defined
        // deadline (documented on the WIT method).
        match queryable.handler().try_recv() {
            Ok(Some(query)) => Some(QueryResourceHandle::new(QueryResource {
                inner: Mutex::new(Some(query)),
            })),
            Ok(None) => None,
            Err(_) => None,
        }
    }

    fn close(&self) {
        // Same shape as SubscriptionResource::close — take the
        // Queryable out, dropping it undeclares upstream. Idempotent.
        if let Some(q) = self.inner.lock().unwrap().take() {
            drop(q);
        }
    }
}
