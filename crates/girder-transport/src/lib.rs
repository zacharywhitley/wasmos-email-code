//! C1 distributed transport (DESIGN.md §12.2; spike S4).
//!
//! **Phase 1: in-process loopback.** A `NodeId`-addressed request/reply seam
//! that *actually serializes* `WireMsg` (postcard) end-to-end, so it
//! validates the wire format and the routing seam deterministically before
//! any sockets exist. Phase 2 (TCP via `tokio::net`) and phase 3 (QUIC) slot
//! in behind the same shape — a `Transport` trait generalization is the
//! documented phase-2 refactor; phase 1 stays concrete to avoid
//! over-engineering.
//!
//! Layering: this crate is a leaf (serde/postcard/tokio only). It does **not**
//! depend on `girder-core`/`girder-runtime`; `WireMsg` is transport-local and
//! the runtime converts. Inbound requests are handed back to the runtime,
//! which routes them through its *unchanged* local `ActorName` registry
//! (§5.3 semantics are untouched — cross-node address = `(NodeId,
//! ActorName)`, resolved node-side locally).

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokio::sync::{mpsc, oneshot, Mutex};

/// Opaque node identity (same spirit as `IncarnationId`: unique, opaque).
/// The runtime mints these; the transport only carries the type.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct NodeId(pub u128);

/// A cross-node request. The destination *node* is implied by the connection
/// it is sent on; `to` is the destination actor's local name (resolved
/// node-side through the ordinary registry — no core redesign, §12).
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct WireMsg {
    pub to: String,
    pub message_type: String,
    pub payload: Vec<u8>,
    pub correlation: u64,
}

/// The reply frame: `Ok(bytes)` or a stringified remote error so a callee's
/// failure (e.g. `NoSuchActor` on the peer) propagates to the caller.
pub type WireReply = Result<Vec<u8>, String>;

#[derive(Debug)]
pub enum TransportError {
    /// Peer/connection gone (drop, shutdown, unknown peer).
    Closed,
    /// A frame failed to (de)serialize.
    Codec,
}

impl std::fmt::Display for TransportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TransportError::Closed => f.write_str("transport closed"),
            TransportError::Codec => f.write_str("transport codec error"),
        }
    }
}
impl std::error::Error for TransportError {}

/// Encode any wire value (these simple types never fail to serialize).
pub fn encode<T: Serialize>(v: &T) -> Vec<u8> {
    postcard::to_stdvec(v).expect("postcard encode of a transport value")
}

/// Decode a wire value; a corrupt/truncated frame is a `Codec` error.
pub fn decode<T: for<'de> Deserialize<'de>>(bytes: &[u8]) -> Result<T, TransportError> {
    postcard::from_bytes(bytes).map_err(|_| TransportError::Codec)
}

type Frame = (Vec<u8>, oneshot::Sender<Vec<u8>>);

/// One end of a bidirectional link. `request` sends to the peer and awaits
/// its reply; `serve_next` yields inbound requests for the runtime to route
/// locally and answer. Cheap to clone (sender clone + shared receiver).
#[derive(Clone)]
pub struct LoopbackEnd {
    tx: mpsc::UnboundedSender<Frame>,
    rx: Arc<Mutex<mpsc::UnboundedReceiver<Frame>>>,
}

/// Create a connected pair: `a.request(..)` is delivered to `b.serve_next()`
/// and vice-versa. Frames are postcard bytes, so serialization is exercised
/// even in-process (the seam is real, not bypassed).
pub fn loopback() -> (LoopbackEnd, LoopbackEnd) {
    let (a2b_tx, a2b_rx) = mpsc::unbounded_channel();
    let (b2a_tx, b2a_rx) = mpsc::unbounded_channel();
    (
        LoopbackEnd {
            tx: a2b_tx,
            rx: Arc::new(Mutex::new(b2a_rx)),
        },
        LoopbackEnd {
            tx: b2a_tx,
            rx: Arc::new(Mutex::new(a2b_rx)),
        },
    )
}

impl LoopbackEnd {
    /// Send `frame` to the peer and await its reply frame.
    pub async fn request(&self, frame: Vec<u8>) -> Result<Vec<u8>, TransportError> {
        let (otx, orx) = oneshot::channel();
        self.tx
            .send((frame, otx))
            .map_err(|_| TransportError::Closed)?;
        orx.await.map_err(|_| TransportError::Closed)
    }

    /// Next inbound request + the channel to answer it on. `None` once the
    /// peer end is dropped.
    pub async fn serve_next(&self) -> Option<(Vec<u8>, oneshot::Sender<Vec<u8>>)> {
        self.rx.lock().await.recv().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wiremsg_roundtrips_through_postcard() {
        let m = WireMsg {
            to: "svc".into(),
            message_type: "m".into(),
            payload: b"hello".to_vec(),
            correlation: 7,
        };
        let back: WireMsg = decode(&encode(&m)).unwrap();
        assert_eq!(back.to, "svc");
        assert_eq!(back.payload, b"hello");
        assert_eq!(back.correlation, 7);
        let r: WireReply = decode(&encode(&Ok::<_, String>(vec![1u8, 2, 3]))).unwrap();
        assert_eq!(r.unwrap(), vec![1, 2, 3]);
        assert!(decode::<WireMsg>(b"\xff\xff not postcard").is_err());
    }
}
