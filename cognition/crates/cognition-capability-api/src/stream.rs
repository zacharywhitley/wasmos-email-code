//! Streaming output — spec §31 Phase 5.
//!
//! A [`Stream`] is an object-safe pull iterator adapters return
//! when an operation produces multiple outputs over time.  Generic
//! generators, incremental transcription, per-frame tracking, and
//! multi-hit retrieval all flow through this surface.
//!
//! The API is deliberately narrow — one `next()` returning
//! [`Option<Result<OutputEvent>>`] — so adapters can back a
//! `Stream` with anything from a real async task to a plain
//! iterator over a buffered vec.

use crate::{invoke::NamedOutputs, Result};

/// One event emitted by a [`Stream`].  The variants cover the
/// three shapes adapters actually need:
///
/// * `Partial` — a mid-generation delta (a token, a frame, a
///   partial detection set).  Consumers accumulate.
/// * `Named` — a full [`NamedOutputs`] snapshot, produced by
///   generic-invoke streaming adapters.
/// * `Final` — a full snapshot the adapter marks as the closing
///   event.  Consumers stop consuming after receiving `Final`.
///
/// Adapters MAY emit any combination — some emit `Partial`s only
/// with an implicit terminator (a `None` from `next()`), others
/// emit `Partial`s followed by a single `Final`.
#[derive(Debug, Clone)]
pub enum OutputEvent {
    /// Incremental delta.  Carrier is intentionally free-form JSON
    /// so adapters can shape the delta per-operation without
    /// growing the Cognition surface.
    Partial(serde_json::Value),
    /// Complete [`NamedOutputs`] snapshot.
    Named(NamedOutputs),
    /// Closing snapshot.  Consumers stop calling `next()` after
    /// receiving this event.
    Final(NamedOutputs),
}

/// Object-safe pull-iterator surface.  Adapters return
/// `Box<dyn Stream + Send>` from streaming operations.
///
/// # Contract
///
/// * `next()` returns `Some(Ok(event))` while the stream is
///   producing.
/// * `Some(Err(_))` reports a runtime failure; the stream MAY
///   continue producing after an error, but adapters SHOULD stop
///   after the first error unless they have a clear resumption
///   story.
/// * `None` closes the stream — consumers stop iterating.
pub trait Stream: Send {
    /// Pull the next event.  Returns `None` when the stream is
    /// closed.
    fn next(&mut self) -> Option<Result<OutputEvent>>;
}

/// Convenience adapter that turns a `Vec<OutputEvent>` into a
/// [`Stream`].  Callers use this for tests, or for adapters that
/// buffer the whole output before returning.
pub struct BufferedStream {
    events: std::vec::IntoIter<OutputEvent>,
}

impl BufferedStream {
    /// Build a buffered stream from a vec of events.
    pub fn new(events: Vec<OutputEvent>) -> Self {
        BufferedStream {
            events: events.into_iter(),
        }
    }
}

impl Stream for BufferedStream {
    fn next(&mut self) -> Option<Result<OutputEvent>> {
        self.events.next().map(Ok)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::invoke::NamedOutputs;

    #[test]
    fn buffered_stream_drains_events_in_order() {
        let mut s = BufferedStream::new(vec![
            OutputEvent::Partial(serde_json::json!({"token": "hello"})),
            OutputEvent::Partial(serde_json::json!({"token": " world"})),
            OutputEvent::Final(NamedOutputs::default()),
        ]);
        assert!(matches!(s.next(), Some(Ok(OutputEvent::Partial(_)))));
        assert!(matches!(s.next(), Some(Ok(OutputEvent::Partial(_)))));
        assert!(matches!(s.next(), Some(Ok(OutputEvent::Final(_)))));
        assert!(s.next().is_none());
    }

    #[test]
    fn empty_buffered_stream_returns_none_immediately() {
        let mut s = BufferedStream::new(Vec::new());
        assert!(s.next().is_none());
    }
}
