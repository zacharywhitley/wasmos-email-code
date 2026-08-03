// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 73 — Subscription resource split.
//
// Extracted from lib.rs during the M73 per-resource split. Owns the
// upstream `Subscriber<FifoChannelHandler<ZenohSample>>` and drains
// samples via the handler's `try_recv` (non-blocking, matches
// `next-sample: option<sample>`).

use std::sync::Mutex;

use zenoh::handlers::FifoChannelHandler;
use zenoh::pubsub::Subscriber;
use zenoh::sample::Sample as ZenohSample;

use crate::bindings::exports::zenoh::runtime::session::{
    GuestSubscription, Sample as WitSample,
};
use crate::sample_convert::sample_to_wit;

/// The Rust type wrapped by the WIT `resource subscription`. Owns the
/// upstream `Subscriber` and drains samples via the handler's
/// `try_recv` (non-blocking, matches WIT `next-sample: option<sample>`).
pub(crate) struct SubscriptionResource {
    /// The upstream subscriber. `Mutex<Option<...>>` so `close` can
    /// undeclare and drop it early; dropping the resource without
    /// calling `close` still cleans up via `Subscriber::Drop`.
    pub(crate) inner: Mutex<Option<Subscriber<FifoChannelHandler<ZenohSample>>>>,
}

// ---------------------------------------------------------------------------
// Guest impl for the `subscription` resource.
// ---------------------------------------------------------------------------

impl GuestSubscription for SubscriptionResource {
    fn next_sample(&self) -> Option<WitSample> {
        let inner = self.inner.lock().unwrap();
        let sub = inner.as_ref()?;
        // try_recv is non-blocking: Ok(Some) = a sample landed, Ok(None)
        // = channel empty right now, Err = disconnected (session closed
        // or subscriber undeclared upstream). We treat all "no sample
        // right now" cases as `None` — the WIT contract says the caller
        // polls; distinguishing empty from disconnected doesn't buy the
        // caller anything at this layer, and the design record (§G)
        // documents that observing close is a caller-side deadline
        // policy.
        match sub.handler().try_recv() {
            Ok(Some(sample)) => Some(sample_to_wit(&sample)),
            Ok(None) => None,
            Err(_) => None,
        }
    }

    /// Milestone 17-bc — bounded batch drain. See wit/session.wit's
    /// `subscription::next-sample-batch` doc for the contract.
    ///
    /// Implementation: loops `FifoChannelHandler::try_recv()` up to
    /// `max_count` times, appending each `Some(sample)` to the output
    /// vector; stops on the first `Ok(None)` (channel empty right now)
    /// or on `Err(_)` (disconnected/closed). The upstream fifo handler
    /// backs onto a `flume::Receiver`; each try_recv is a single atomic
    /// dequeue, no async, no wait. This is bounded by `max_count`
    /// regardless of how many samples are actually buffered.
    ///
    /// Not using `handler.drain()` (upstream's snapshot-drain iterator)
    /// even though it would collapse to one lock acquisition, because
    /// `drain` takes EVERY buffered sample and we need to honor the
    /// caller's `max_count` cap. `flume::Receiver::drain` has no
    /// `.take(n)` short-circuit that avoids draining past N —
    /// `take(n)` on the iterator only limits what YOU iterate over,
    /// the drain still removes all messages atomically from the
    /// channel first. So the bounded try_recv loop is the correct
    /// primitive for a cap-honoring drain.
    fn next_sample_batch(&self, max_count: u32) -> Vec<WitSample> {
        // Short-circuit: caller asked for zero samples. Return
        // immediately without touching the channel. Documented on the
        // WIT method as an explicit contract.
        if max_count == 0 {
            return Vec::new();
        }
        let inner = self.inner.lock().unwrap();
        let sub = match inner.as_ref() {
            Some(s) => s,
            None => return Vec::new(),
        };
        // Cap the pre-allocation to a reasonable upper bound so a
        // caller passing max_count=u32::MAX doesn't blow the wasm
        // heap on a with_capacity that will never be filled. Actual
        // growth beyond this hint is fine — Vec::push amortizes.
        let hint = std::cmp::min(max_count as usize, 256);
        let mut out: Vec<WitSample> = Vec::with_capacity(hint);
        let handler = sub.handler();
        for _ in 0..max_count {
            match handler.try_recv() {
                Ok(Some(sample)) => out.push(sample_to_wit(&sample)),
                Ok(None) => break,       // channel empty — return what we have
                Err(_) => break,         // disconnected — return what we have
            }
        }
        out
    }

    fn close(&self) {
        // Drop the subscriber; upstream's Drop takes care of undeclare.
        // Idempotent — a second `close` is a no-op because `take` returns
        // None. We deliberately don't propagate errors: WIT signature
        // is `close: func()` (no return), matching subscribers with no
        // observable close error (there is no "peer close" event on the
        // subscription; only the session close cascades).
        if let Some(sub) = self.inner.lock().unwrap().take() {
            // Explicit drop for clarity; Drop::drop would run anyway.
            drop(sub);
        }
    }
}
