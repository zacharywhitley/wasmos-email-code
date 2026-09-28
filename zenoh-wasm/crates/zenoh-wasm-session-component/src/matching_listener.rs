// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 73 — MatchingListener resource split.
//
// Extracted from lib.rs during the M73 per-resource split. Wraps
// `ZenohMatchingListener<FifoChannelHandler<MatchingStatus>>`;
// `next-status` polls the fifo non-blockingly.

use std::sync::Mutex;

use zenoh::handlers::FifoChannelHandler;
use zenoh::matching::{MatchingListener as ZenohMatchingListener, MatchingStatus};

use crate::bindings::exports::zenoh::runtime::session::GuestMatchingListener;

/// Milestone 67 — Rust type wrapped by the WIT `resource matching-listener`.
/// Wraps `ZenohMatchingListener<FifoChannelHandler<MatchingStatus>>`;
/// `next-status` polls the fifo non-blockingly.
pub(crate) struct MatchingListenerResource {
    pub(crate) inner: Mutex<Option<ZenohMatchingListener<FifoChannelHandler<MatchingStatus>>>>,
}

// ---------------------------------------------------------------------------
// Guest impl for the `matching-listener` resource (Milestone 67).
// ---------------------------------------------------------------------------

impl GuestMatchingListener for MatchingListenerResource {
    fn next_status(&self) -> Option<bool> {
        let inner = self.inner.lock().unwrap();
        let listener = inner.as_ref()?;
        match listener.handler().try_recv() {
            Ok(Some(status)) => Some(status.matching()),
            _ => None,
        }
    }

    fn undeclare(&self) {
        if let Some(l) = self.inner.lock().unwrap().take() {
            drop(l);
        }
    }
}
