// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 73 — Publisher resource split.
//
// Extracted from lib.rs during the M73 per-resource split. Owns the
// upstream `zenoh::pubsub::Publisher`. `put` / `delete` forward to
// the upstream builder + `.await`. `undeclare` and Drop both drop
// the inner Publisher, which upstream's `Publisher::Drop` treats as
// an implicit undeclare (matches QueryableResource's `close` shape).

use std::sync::Mutex;

use zenoh::pubsub::Publisher as ZenohPublisher;

use crate::bindings::exports::zenoh::runtime::session::{
    GuestPublisher, MatchingListener as MatchingListenerResourceHandle, SessionError,
};
use crate::drive;
use crate::matching_listener::MatchingListenerResource;

/// Milestone 44 — Rust type wrapped by the WIT `resource publisher`.
/// Owns the upstream `zenoh::pubsub::Publisher`. `put` / `delete`
/// forward to the upstream builder + `.await`. `undeclare` and Drop
/// both drop the inner Publisher, which upstream's `Publisher::Drop`
/// treats as an implicit undeclare (matches QueryableResource's
/// `close` shape).
///
/// Publisher-scoped builder options (congestion-control, priority,
/// express, reliability, encoding, allowed-destination) are followup
/// milestones — this MVP forwards raw put/delete and inherits
/// upstream Zenoh defaults for everything else.
pub(crate) struct PublisherResource {
    pub(crate) inner: Mutex<Option<ZenohPublisher<'static>>>,
}

// ---------------------------------------------------------------------------
// Guest impl for the `publisher` resource (Milestone 44).
// ---------------------------------------------------------------------------

impl GuestPublisher for PublisherResource {
    /// Milestone 62 — this publisher's key expression.
    fn key_expr(&self) -> String {
        match self.inner.lock().unwrap().as_ref() {
            Some(p) => p.key_expr().as_str().to_string(),
            None => String::new(),
        }
    }

    /// Milestone 62 — this publisher's EntityGlobalId as "zid/eid".
    fn id(&self) -> String {
        match self.inner.lock().unwrap().as_ref() {
            Some(p) => {
                let eid = p.id();
                format!("{}/{}", eid.zid(), eid.eid())
            }
            None => String::new(),
        }
    }

    fn put(&self, payload: Vec<u8>) -> Result<(), SessionError> {
        let inner = self.inner.lock().unwrap();
        let publisher = match inner.as_ref() {
            Some(p) => p,
            None => return Err(SessionError::AlreadyClosed),
        };
        drive(async {
            publisher
                .put(payload)
                .await
                .map_err(|e| SessionError::Other(format!("publisher.put failed: {e}")))
        })
    }

    /// Milestone 51 — publisher.put with per-call attachment + encoding.
    fn put_with_options(
        &self,
        payload: Vec<u8>,
        attachment: Option<Vec<u8>>,
        encoding: Option<String>,
    ) -> Result<(), SessionError> {
        let inner = self.inner.lock().unwrap();
        let publisher = match inner.as_ref() {
            Some(p) => p,
            None => return Err(SessionError::AlreadyClosed),
        };
        drive(async {
            let mut builder = publisher.put(payload);
            if let Some(att) = attachment {
                builder = builder.attachment(att);
            }
            if let Some(enc) = encoding {
                if !enc.is_empty() {
                    builder = builder.encoding(enc.as_str());
                }
            }
            builder
                .await
                .map_err(|e| SessionError::Other(format!("publisher.put failed: {e}")))
        })
    }

    fn delete(&self) -> Result<(), SessionError> {
        let inner = self.inner.lock().unwrap();
        let publisher = match inner.as_ref() {
            Some(p) => p,
            None => return Err(SessionError::AlreadyClosed),
        };
        drive(async {
            publisher
                .delete()
                .await
                .map_err(|e| SessionError::Other(format!("publisher.delete failed: {e}")))
        })
    }

    /// Milestone 51 — publisher.delete with per-call attachment.
    fn delete_with_options(
        &self,
        attachment: Option<Vec<u8>>,
    ) -> Result<(), SessionError> {
        let inner = self.inner.lock().unwrap();
        let publisher = match inner.as_ref() {
            Some(p) => p,
            None => return Err(SessionError::AlreadyClosed),
        };
        drive(async {
            let mut builder = publisher.delete();
            if let Some(att) = attachment {
                builder = builder.attachment(att);
            }
            builder
                .await
                .map_err(|e| SessionError::Other(format!("publisher.delete failed: {e}")))
        })
    }

    /// Milestone 54 — snapshot publisher matching status.
    fn matching_status(&self) -> Result<bool, SessionError> {
        let inner = self.inner.lock().unwrap();
        let publisher = match inner.as_ref() {
            Some(p) => p,
            None => return Err(SessionError::AlreadyClosed),
        };
        drive(async {
            publisher
                .matching_status()
                .await
                .map(|s| s.matching())
                .map_err(|e| SessionError::Other(format!("matching_status failed: {e}")))
        })
    }

    /// Milestone 67 — declare a matching-listener on this publisher.
    fn declare_matching_listener(&self) -> Result<MatchingListenerResourceHandle, SessionError> {
        let inner = self.inner.lock().unwrap();
        let publisher = match inner.as_ref() {
            Some(p) => p,
            None => return Err(SessionError::AlreadyClosed),
        };
        let ml = drive(async {
            publisher
                .matching_listener()
                .await
                .map_err(|e| SessionError::Other(format!("declare-matching-listener failed: {e}")))
        })?;
        Ok(MatchingListenerResourceHandle::new(MatchingListenerResource {
            inner: Mutex::new(Some(ml)),
        }))
    }

    fn undeclare(&self) {
        // Same shape as QueryableResource::close. Take the Publisher
        // out; dropping it triggers upstream's `Publisher::Drop` which
        // implicitly undeclares. Idempotent — second call is a no-op.
        if let Some(p) = self.inner.lock().unwrap().take() {
            drop(p);
        }
    }
}
