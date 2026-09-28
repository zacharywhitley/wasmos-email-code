// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 73 — LivelinessToken resource split.
//
// Extracted from lib.rs during the M73 per-resource split. Owns the
// upstream `zenoh::liveliness::LivelinessToken`. `undeclare` takes
// the inner token out and drops it; upstream's Drop impl publishes
// the terminating Delete sample to liveliness subscribers.

use std::sync::Mutex;

use zenoh::liveliness::LivelinessToken as ZenohLivelinessToken;

use crate::bindings::exports::zenoh::runtime::session::GuestLivelinessToken;

/// Milestone 50 — Rust type wrapped by the WIT `resource liveliness-token`.
/// Owns the upstream `zenoh::liveliness::LivelinessToken`. `undeclare`
/// takes the inner token out and drops it; upstream's Drop impl
/// publishes the terminating Delete sample to liveliness subscribers.
pub(crate) struct LivelinessTokenResource {
    pub(crate) inner: Mutex<Option<ZenohLivelinessToken>>,
}

// ---------------------------------------------------------------------------
// Guest impl for the `liveliness-token` resource (Milestone 50).
// ---------------------------------------------------------------------------

impl GuestLivelinessToken for LivelinessTokenResource {
    fn undeclare(&self) {
        // Take the token out; dropping it triggers upstream's
        // LivelinessToken::Drop which publishes the terminating
        // Delete sample. Idempotent.
        if let Some(t) = self.inner.lock().unwrap().take() {
            drop(t);
        }
    }
}
