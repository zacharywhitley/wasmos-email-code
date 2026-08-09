//! Per-document subscription handle and fan-out registry.
//!
//! The WIT `subscription` resource exposes a polling `next` +
//! idempotent `close`. This module implements both — a
//! `tokio::sync::broadcast` channel per document delivers every
//! accepted patch to every open subscriber; the [`Subscription`]
//! handle wraps the receiver and materialises the polling shape as
//! an async `next().await`.
//!
//! # Fan-out shape
//!
//! - One broadcast sender per document lives in the store's
//!   [`SubscriberRegistry`]. On first subscribe for a document, the
//!   store creates a sender + registers it; on subscribe for an
//!   already-subscribed document, the store re-uses the sender.
//! - Every accepted [`crate::document::Document::apply_patch`] fans
//!   the patch bytes through the document's sender; every open
//!   [`Subscription`] receives it.
//! - `delete_document` closes every open subscription for the
//!   deleted id — the [`SubscriberRegistry::drop_document`] path
//!   sends a poison signal that `next` lifts to
//!   [`crate::DocError::NotFound`] so the caller unwinds cleanly.
//!
//! # Broadcast capacity
//!
//! The channel is bounded (see [`BROADCAST_CAPACITY`]). A slow
//! subscriber that lags past the capacity sees a `Lagged` error on
//! `next`; the reference reports it as a [`crate::DocError::Internal`]
//! with a "subscription lagged" message so the caller can decide to
//! resubscribe (and reload the current state) or unwind. Production
//! providers may prefer to auto-reconnect; the reference stays
//! honest about the failure.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tokio::sync::broadcast;

use crate::error::{DocError, Result};

/// Broadcast channel capacity per document. Chosen large enough
/// that a burst of interactive-editing patches from a peer editor
/// does not overwhelm a subscriber that yields every few frames;
/// small enough that a genuinely stalled subscriber gets a `Lagged`
/// signal instead of an unbounded memory drain. Production
/// providers should tune per workload.
pub const BROADCAST_CAPACITY: usize = 128;

/// The per-document broadcast payload. Either a patch delivered to
/// every subscriber, or a terminal `Deleted` signal the
/// [`SubscriberRegistry::drop_document`] path sends when
/// `delete_document` closes every open subscription.
///
/// Exposed `pub` (additively; previously `pub(crate)`) so sibling
/// provider crates that satisfy the [`crate::RichTextDoc`] trait can
/// wire their own per-document broadcast fan-out and hand receivers
/// back through [`Subscription::from_broadcast_receiver`]. The
/// reference dataset provider still uses [`Subscription::new`]
/// (the pub(crate) shorthand) unchanged.
#[derive(Debug, Clone)]
pub enum SubscribeMessage {
    Patch(Vec<u8>),
    Deleted(String),
}

/// The shared subscriber registry — one broadcast sender per
/// document with at least one open subscriber. Cheap to clone
/// (`Arc`-shared).
#[derive(Debug, Clone, Default)]
pub(crate) struct SubscriberRegistry {
    inner: Arc<Mutex<HashMap<String, broadcast::Sender<SubscribeMessage>>>>,
}

impl SubscriberRegistry {
    /// Return the sender for `id`, creating it on absence. Every
    /// call increments the sender's internal receiver-count via
    /// `sender.subscribe()` in the caller path.
    pub(crate) fn sender_for(&self, id: &str) -> broadcast::Sender<SubscribeMessage> {
        let mut inner = self
            .inner
            .lock()
            .expect("subscriber registry mutex poisoned");
        inner
            .entry(id.to_string())
            .or_insert_with(|| broadcast::channel(BROADCAST_CAPACITY).0)
            .clone()
    }

    /// Fan a patch to every open subscriber for `id`. No-op when
    /// no subscribers are attached. Ignores send errors (a channel
    /// with zero receivers surfaces `SendError` — dropping the
    /// message is the correct behavior).
    pub(crate) fn fan_patch(&self, id: &str, patch: Vec<u8>) {
        let sender = {
            let inner = self
                .inner
                .lock()
                .expect("subscriber registry mutex poisoned");
            inner.get(id).cloned()
        };
        if let Some(sender) = sender {
            let _ = sender.send(SubscribeMessage::Patch(patch));
        }
    }

    /// Broadcast a terminal `Deleted` signal to every subscriber
    /// for `id`, then remove the sender from the registry. Every
    /// open [`Subscription`] for the deleted document sees
    /// [`crate::DocError::NotFound`] on its next `next` call.
    pub(crate) fn drop_document(&self, id: &str) {
        let sender = {
            let mut inner = self
                .inner
                .lock()
                .expect("subscriber registry mutex poisoned");
            inner.remove(id)
        };
        if let Some(sender) = sender {
            let _ = sender.send(SubscribeMessage::Deleted(id.to_string()));
        }
    }
}

/// A live-document subscription handle. Mirrors
/// `wasmos:rich-text-doc/rich-text-doc#subscription`.
///
/// `next().await` resolves to the next accepted patch delivered to
/// the subscribed document, or [`DocError::NotFound`] when the
/// document has been deleted while the subscription was open.
/// `close()` is idempotent — calling it twice is a no-op; dropping
/// the handle without calling `close` has the same effect on the
/// underlying receiver (the receiver's `Drop` decrements the
/// broadcast channel's subscriber count).
pub struct Subscription {
    document_id: String,
    receiver: Option<broadcast::Receiver<SubscribeMessage>>,
}

impl Subscription {
    pub(crate) fn new(
        document_id: String,
        receiver: broadcast::Receiver<SubscribeMessage>,
    ) -> Self {
        Self {
            document_id,
            receiver: Some(receiver),
        }
    }

    /// Public constructor for sibling provider crates (e.g.
    /// [`wasmos-rich-text-doc-crdt`]) that implement
    /// [`crate::RichTextDoc`] on top of their own per-document
    /// broadcast fan-out. Additive to the pre-existing pub(crate)
    /// [`Self::new`] so out-of-tree providers can return a
    /// `Subscription` from
    /// [`crate::RichTextDoc::subscribe`] driven by a
    /// `broadcast::Sender<SubscribeMessage>` they own.
    ///
    /// [`wasmos-rich-text-doc-crdt`]: https://crates.io/crates/wasmos-rich-text-doc-crdt
    #[must_use]
    pub fn from_broadcast_receiver(
        document_id: String,
        receiver: broadcast::Receiver<SubscribeMessage>,
    ) -> Self {
        Self::new(document_id, receiver)
    }

    /// Await the next patch delivered to the subscribed document.
    /// Returns [`DocError::NotFound`] on document deletion and
    /// [`DocError::Internal`] on subscriber-lag; both are terminal
    /// — subsequent calls after either return the same error until
    /// the caller either resubscribes or drops the handle.
    ///
    /// A `close()`d subscription surfaces `DocError::Internal`
    /// with a "subscription closed" message on the first `next`
    /// after close. Callers should stop polling after seeing any
    /// error.
    pub async fn next(&mut self) -> Result<Vec<u8>> {
        let receiver = self
            .receiver
            .as_mut()
            .ok_or_else(|| DocError::Internal("subscription closed".into()))?;
        match receiver.recv().await {
            Ok(SubscribeMessage::Patch(bytes)) => Ok(bytes),
            Ok(SubscribeMessage::Deleted(id)) => {
                // Drop the receiver so subsequent `next` calls
                // surface a closed-error instead of blocking on a
                // channel that will never receive again.
                self.receiver = None;
                Err(DocError::NotFound(id))
            }
            Err(broadcast::error::RecvError::Closed) => {
                // Sender dropped — the document's sender was
                // removed from the registry without a Deleted
                // signal being observed. Treat as not-found.
                let id = self.document_id.clone();
                self.receiver = None;
                Err(DocError::NotFound(id))
            }
            Err(broadcast::error::RecvError::Lagged(n)) => {
                // The subscriber missed `n` patches. Surface as
                // internal so the caller decides whether to
                // resubscribe + reload. Do NOT drop the receiver —
                // the caller may want to keep draining fresh
                // patches after the lag report.
                Err(DocError::Internal(format!(
                    "subscription lagged; missed {n} patches"
                )))
            }
        }
    }

    /// Close the subscription. Idempotent — calling `close` on an
    /// already-closed subscription is a no-op. Dropping the handle
    /// without calling `close` has the same effect (Rust's `Drop`
    /// on the broadcast receiver decrements the channel's
    /// subscriber count).
    pub fn close(&mut self) {
        self.receiver = None;
    }
}
