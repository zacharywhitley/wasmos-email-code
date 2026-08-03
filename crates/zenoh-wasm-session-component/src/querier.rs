// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 73 — Querier resource split.
//
// Extracted from lib.rs during the M73 per-resource split. Owns the
// upstream `zenoh::query::Querier`. `get` returns a fresh
// `ReplyStreamResourceHandle` per call; `undeclare` drops the inner.

use std::sync::Mutex;

use zenoh::query::Querier as ZenohQuerier;

use crate::bindings::exports::zenoh::runtime::session::{
    GuestQuerier, MatchingListener as MatchingListenerResourceHandle,
    ReplyStream as ReplyStreamResourceHandle, SessionError,
};
use crate::drive;
use crate::matching_listener::MatchingListenerResource;
use crate::reply_stream::ReplyStreamResource;

/// Milestone 60 — Rust type wrapped by the WIT `resource querier`.
/// Owns the upstream `zenoh::query::Querier`. `get` returns a fresh
/// `ReplyStreamResourceHandle` per call; `undeclare` drops the inner.
pub(crate) struct QuerierResource {
    pub(crate) inner: Mutex<Option<ZenohQuerier<'static>>>,
}

// ---------------------------------------------------------------------------
// Guest impl for the `querier` resource (Milestone 60).
// ---------------------------------------------------------------------------

impl GuestQuerier for QuerierResource {
    /// Milestone 62 — this querier's key expression.
    fn key_expr(&self) -> String {
        match self.inner.lock().unwrap().as_ref() {
            Some(q) => q.key_expr().as_str().to_string(),
            None => String::new(),
        }
    }

    /// Milestone 62 — this querier's EntityGlobalId as "zid/eid".
    fn id(&self) -> String {
        match self.inner.lock().unwrap().as_ref() {
            Some(q) => {
                let eid = q.id();
                format!("{}/{}", eid.zid(), eid.eid())
            }
            None => String::new(),
        }
    }

    fn get(&self, payload: Option<Vec<u8>>) -> Result<ReplyStreamResourceHandle, SessionError> {
        let inner = self.inner.lock().unwrap();
        let querier = match inner.as_ref() {
            Some(q) => q,
            None => return Err(SessionError::AlreadyClosed),
        };
        let replies = drive(async {
            let mut builder = querier.get();
            if let Some(p) = payload {
                builder = builder.payload(p);
            }
            builder
                .await
                .map_err(|e| SessionError::Other(format!("querier.get failed: {e}")))
        })?;
        Ok(ReplyStreamResourceHandle::new(ReplyStreamResource {
            inner: Mutex::new(Some(replies)),
        }))
    }

    fn matching_status(&self) -> Result<bool, SessionError> {
        let inner = self.inner.lock().unwrap();
        let querier = match inner.as_ref() {
            Some(q) => q,
            None => return Err(SessionError::AlreadyClosed),
        };
        drive(async {
            querier
                .matching_status()
                .await
                .map(|s| s.matching())
                .map_err(|e| SessionError::Other(format!("querier.matching_status failed: {e}")))
        })
    }

    /// Milestone 67 — declare a matching-listener on this querier.
    fn declare_matching_listener(&self) -> Result<MatchingListenerResourceHandle, SessionError> {
        let inner = self.inner.lock().unwrap();
        let querier = match inner.as_ref() {
            Some(q) => q,
            None => return Err(SessionError::AlreadyClosed),
        };
        let ml = drive(async {
            querier
                .matching_listener()
                .await
                .map_err(|e| SessionError::Other(format!("declare-matching-listener failed: {e}")))
        })?;
        Ok(MatchingListenerResourceHandle::new(MatchingListenerResource {
            inner: Mutex::new(Some(ml)),
        }))
    }

    fn undeclare(&self) {
        if let Some(q) = self.inner.lock().unwrap().take() {
            drop(q);
        }
    }
}
