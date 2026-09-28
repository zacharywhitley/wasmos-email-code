// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 73 — ReplyStream resource split.
//
// Extracted from lib.rs during the M73 per-resource split. Owns the
// fifo receiver returned by `session.get(...).await`. The receiver
// isn't tied to a live subscriber-shape resource — dropping it just
// tears down the channel; the upstream query itself is oneshot and
// cancels when the last channel handle goes away.

use std::sync::Mutex;

use zenoh::handlers::FifoChannelHandler;
use zenoh::query::Reply as ZenohReply;

use crate::bindings::exports::zenoh::runtime::session::{
    GuestReplyStream, ReplyResult as WitReplyResult,
};
use crate::sample_convert::reply_to_wit;

/// The Rust type wrapped by the WIT `resource reply-stream`. Owns the
/// fifo receiver returned by `session.get(...).await`. Note the
/// receiver isn't tied to a live subscriber-shape resource — dropping
/// it just tears down the channel; the upstream query itself is
/// oneshot and cancels when the last channel handle goes away.
pub(crate) struct ReplyStreamResource {
    pub(crate) inner: Mutex<Option<FifoChannelHandler<ZenohReply>>>,
}

// ---------------------------------------------------------------------------
// Guest impl for the `reply-stream` resource (Milestone 7).
// ---------------------------------------------------------------------------

impl GuestReplyStream for ReplyStreamResource {
    fn next_reply(&self) -> Option<WitReplyResult> {
        let inner = self.inner.lock().unwrap();
        let handler = inner.as_ref()?;
        // Same try_recv poll model as subscription / queryable.
        match handler.try_recv() {
            Ok(Some(reply)) => Some(reply_to_wit(&reply)),
            Ok(None) => None,
            Err(_) => None,
        }
    }

    fn close(&self) {
        // Drop the channel handler; the upstream query completes when
        // no more receivers remain. Idempotent.
        if let Some(h) = self.inner.lock().unwrap().take() {
            drop(h);
        }
    }
}
