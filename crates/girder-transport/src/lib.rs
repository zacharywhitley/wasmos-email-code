//! C1 distributed transport (DESIGN.md §12.2; spike S4).
//!
//! **Phase 1: in-process loopback.** A `NodeId`-addressed request/reply seam
//! that *actually serializes* `WireMsg` (postcard) end-to-end, so it
//! validates the wire format and the routing seam deterministically before
//! any sockets exist.
//!
//! **Phase 2: real TCP** (`tokio::net`). [`TcpEnd`] is a multiplexed
//! request/reply link over one `TcpStream`: length-prefixed postcard
//! [`Envelope`] datagrams, a per-connection request-id table demuxing
//! concurrent in-flight replies, a single writer task serializing socket
//! writes, and connection-drop → `Closed` for every waiter. It exposes the
//! *same* `request`/`serve_next` shape as [`LoopbackEnd`]; the two are united
//! by [`PeerLink`] so the runtime seam is transport-agnostic.
//!
//! The phase-2 "behind the same seam" generalization is a closed `enum`
//! ([`PeerLink`]), **not** a `dyn Transport` trait: the transport set is
//! finite (loopback / TCP / QUIC), `async fn` in object-safe traits would
//! pull in `async-trait`, and the leaf-crate discipline forbids new deps.
//! Static dispatch, zero new crates, phase 1 byte-for-byte untouched.
//! Phase 3 (QUIC) adds a third variant behind the identical shape.
//!
//! Layering: this crate is a leaf (serde/postcard/tokio only). It does **not**
//! depend on `girder-core`/`girder-runtime`; `WireMsg` is transport-local and
//! the runtime converts. Inbound requests are handed back to the runtime,
//! which routes them through its *unchanged* local `ActorName` registry
//! (§5.3 semantics are untouched — cross-node address = `(NodeId,
//! ActorName)`, resolved node-side locally).

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, ToSocketAddrs};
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

// ---------------------------------------------------------------------------
// Phase 2: real TCP transport (`tokio::net`)
// ---------------------------------------------------------------------------

/// Cap on a single datagram body (16 MiB). A corrupt or hostile length
/// prefix must not let a peer drive us to OOM; over-cap ⇒ the link is torn
/// down (treated as `Closed`, like any other framing failure).
const MAX_FRAME: u32 = 16 * 1024 * 1024;

/// One multiplexed datagram on a TCP link. `body` is an opaque transport
/// frame (the same `encode(&WireMsg)` / `encode(&WireReply)` bytes the
/// loopback path carries). `id` correlates a reply to its request *within
/// one connection*; `reply` distinguishes the two directions.
#[derive(Serialize, Deserialize, Debug)]
pub struct Envelope {
    pub id: u64,
    pub reply: bool,
    pub body: Vec<u8>,
}

/// Length-prefix (`u32` BE) + postcard `Envelope`. The prefix lets the
/// reader frame datagrams off a byte stream; postcard is the same codec the
/// loopback seam already validates.
fn datagram(id: u64, reply: bool, body: Vec<u8>) -> Vec<u8> {
    let payload = encode(&Envelope { id, reply, body });
    let mut out = Vec::with_capacity(4 + payload.len());
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(&payload);
    out
}

/// A multiplexed request/reply link over a single `TcpStream`. Cheap to
/// clone (all state is shared `Arc`s — every clone drives the *same*
/// connection, exactly like [`LoopbackEnd`]). Same `request`/`serve_next`
/// surface, so the runtime seam is identical across transports.
#[derive(Clone)]
pub struct TcpEnd {
    /// Serialized writes: one writer task owns the socket's write half.
    writer: mpsc::UnboundedSender<Vec<u8>>,
    /// Outstanding client requests by id → reply waiter.
    pending: Arc<StdMutex<HashMap<u64, oneshot::Sender<Vec<u8>>>>>,
    next_id: Arc<AtomicU64>,
    /// Set once the reader task exits (EOF/reset/unframeable). Makes a
    /// `request` issued *after* the link died fail fast instead of
    /// registering a waiter nothing will ever wake (S4: drop → never a hang).
    closed: Arc<AtomicBool>,
    /// Inbound peer requests for the local runtime to route + answer
    /// (`Frame` = the same `(bytes, reply-channel)` pair `LoopbackEnd` uses).
    inbound: Arc<Mutex<mpsc::UnboundedReceiver<Frame>>>,
}

impl TcpEnd {
    /// Wrap an established `TcpStream`: split it, spawn the reader (demuxes
    /// replies to waiters, dispatches inbound requests) and the single
    /// writer. Connection loss ends both tasks → all waiters see `Closed`
    /// and `serve_next` returns `None`.
    pub fn from_stream(stream: TcpStream) -> Self {
        let _ = stream.set_nodelay(true); // request/reply: latency over throughput
        let (rd, mut wr) = stream.into_split();
        let (writer_tx, mut writer_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let (inbound_tx, inbound_rx) = mpsc::unbounded_channel();
        let pending: Arc<StdMutex<HashMap<u64, oneshot::Sender<Vec<u8>>>>> =
            Arc::new(StdMutex::new(HashMap::new()));
        let closed = Arc::new(AtomicBool::new(false));

        // Writer task: drains the queue to the socket; a write error or an
        // empty/closed queue tears the link down.
        tokio::spawn(async move {
            while let Some(buf) = writer_rx.recv().await {
                if wr.write_all(&buf).await.is_err() {
                    break;
                }
            }
        });

        // Reader task: frames datagrams, demuxes replies, dispatches requests.
        let pend = pending.clone();
        let wtx = writer_tx.clone();
        let closed_r = closed.clone();
        tokio::spawn(async move {
            let mut rd = rd;
            loop {
                let mut len = [0u8; 4];
                if rd.read_exact(&mut len).await.is_err() {
                    break; // EOF / reset
                }
                let n = u32::from_be_bytes(len);
                if n == 0 || n > MAX_FRAME {
                    break; // empty or over-cap ⇒ treat as a torn link
                }
                let mut buf = vec![0u8; n as usize];
                if rd.read_exact(&mut buf).await.is_err() {
                    break;
                }
                let env: Envelope = match decode(&buf) {
                    Ok(e) => e,
                    Err(_) => break, // unframeable ⇒ link is unusable
                };
                if env.reply {
                    if let Some(tx) = pend.lock().unwrap().remove(&env.id) {
                        let _ = tx.send(env.body); // waiter may have given up
                    }
                } else {
                    // Inbound request: hand (body, responder) to the runtime;
                    // when it answers, frame the reply back with the same id.
                    let (rtx, rrx) = oneshot::channel::<Vec<u8>>();
                    if inbound_tx.send((env.body, rtx)).is_err() {
                        break; // local side gone
                    }
                    let wtx = wtx.clone();
                    let id = env.id;
                    tokio::spawn(async move {
                        if let Ok(reply) = rrx.await {
                            let _ = wtx.send(datagram(id, true, reply));
                        }
                    });
                }
            }
            // Link down: poison first (so a racing `request` re-checks and
            // bails), then fail every outstanding request (drop senders).
            closed_r.store(true, Ordering::SeqCst);
            pend.lock().unwrap().clear();
            // `inbound_tx` drops here → `serve_next` yields `None`.
        });

        TcpEnd {
            writer: writer_tx,
            pending,
            next_id: Arc::new(AtomicU64::new(1)),
            closed,
            inbound: Arc::new(Mutex::new(inbound_rx)),
        }
    }

    /// Send `frame` to the peer and await its reply. A torn link (here or
    /// while waiting) is `Closed` — never a hang.
    pub async fn request(&self, frame: Vec<u8>) -> Result<Vec<u8>, TransportError> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(TransportError::Closed);
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        // Race: the reader may have poisoned the link between the check above
        // and the insert (its `clear()` then missed our entry). Re-check; if
        // closed, reclaim our waiter ourselves rather than leak it.
        if self.closed.load(Ordering::SeqCst) {
            self.pending.lock().unwrap().remove(&id);
            return Err(TransportError::Closed);
        }
        if self.writer.send(datagram(id, false, frame)).is_err() {
            self.pending.lock().unwrap().remove(&id);
            return Err(TransportError::Closed);
        }
        rx.await.map_err(|_| TransportError::Closed)
    }

    /// Next inbound request + the channel to answer it on. `None` once the
    /// connection is gone (mirrors [`LoopbackEnd::serve_next`]).
    pub async fn serve_next(&self) -> Option<(Vec<u8>, oneshot::Sender<Vec<u8>>)> {
        self.inbound.lock().await.recv().await
    }
}

/// Dial `addr` and wrap the connection. The destination *node* is this
/// connection; the runtime addresses actors `(NodeId, ActorName)` over it.
pub async fn tcp_connect<A: ToSocketAddrs>(addr: A) -> std::io::Result<TcpEnd> {
    Ok(TcpEnd::from_stream(TcpStream::connect(addr).await?))
}

/// A bound TCP acceptor. Each `accept()` is one peer link (one [`TcpEnd`]),
/// symmetric to [`loopback`]'s pair — the runtime `connect`s the result.
pub struct TcpListener(tokio::net::TcpListener);

impl TcpListener {
    /// Bind `addr` (use port `0` for an ephemeral port in tests).
    pub async fn bind<A: ToSocketAddrs>(addr: A) -> std::io::Result<Self> {
        Ok(Self(tokio::net::TcpListener::bind(addr).await?))
    }

    /// The actually-bound address (resolves an ephemeral `:0` port).
    pub fn local_addr(&self) -> std::io::Result<std::net::SocketAddr> {
        self.0.local_addr()
    }

    /// Accept one peer connection as a [`TcpEnd`].
    pub async fn accept(&self) -> std::io::Result<TcpEnd> {
        let (stream, _) = self.0.accept().await?;
        Ok(TcpEnd::from_stream(stream))
    }
}

// ---------------------------------------------------------------------------
// PeerLink: the transport-agnostic seam (loopback | TCP; QUIC slots in here)
// ---------------------------------------------------------------------------

/// What the runtime holds per peer. A closed enum, not a `dyn` trait: the
/// transport set is finite and the leaf-crate discipline forbids the
/// `async-trait` dep object-safe `async fn` would require. Phase 1
/// (`Loopback`) is untouched; phase 3 adds a `Quic` variant here.
#[derive(Clone)]
pub enum PeerLink {
    Loopback(LoopbackEnd),
    Tcp(TcpEnd),
}

impl From<LoopbackEnd> for PeerLink {
    fn from(e: LoopbackEnd) -> Self {
        PeerLink::Loopback(e)
    }
}

impl From<TcpEnd> for PeerLink {
    fn from(e: TcpEnd) -> Self {
        PeerLink::Tcp(e)
    }
}

impl PeerLink {
    /// Send a frame to the peer and await its reply (transport-dispatched).
    pub async fn request(&self, frame: Vec<u8>) -> Result<Vec<u8>, TransportError> {
        match self {
            PeerLink::Loopback(e) => e.request(frame).await,
            PeerLink::Tcp(e) => e.request(frame).await,
        }
    }

    /// Next inbound request + its reply channel; `None` once the link ends.
    pub async fn serve_next(&self) -> Option<(Vec<u8>, oneshot::Sender<Vec<u8>>)> {
        match self {
            PeerLink::Loopback(e) => e.serve_next().await,
            PeerLink::Tcp(e) => e.serve_next().await,
        }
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

    // Phase 2's genuinely-new mechanism: many requests in flight on ONE TCP
    // connection, each reply matched to its request by id (not by order).
    // The server replies with a length-tagged echo so a mis-demux would be
    // caught as a wrong body, not just a wrong length.
    #[tokio::test(flavor = "multi_thread")]
    async fn tcp_concurrent_demux_round_trip() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        tokio::spawn(async move {
            let server = listener.accept().await.unwrap();
            while let Some((body, reply)) = server.serve_next().await {
                let mut echo = b"re:".to_vec();
                echo.extend_from_slice(&body);
                let _ = reply.send(echo);
            }
        });

        let client = tcp_connect(addr).await.unwrap();
        let mut handles = Vec::new();
        for i in 0u8..16 {
            let c = client.clone();
            handles.push(tokio::spawn(async move {
                let want = vec![i; (i as usize) + 1];
                let got = c.request(want.clone()).await.unwrap();
                let mut exp = b"re:".to_vec();
                exp.extend_from_slice(&want);
                assert_eq!(got, exp, "reply {i} demuxed to the wrong request");
            }));
        }
        for h in handles {
            h.await.unwrap();
        }
    }

    // S4 invariant: a dropped connection makes `request` fail fast (`Closed`),
    // never hang. Server accepts then drops the raw stream → the client's
    // reader hits EOF, poisons the link, and the request resolves to an error.
    #[tokio::test(flavor = "multi_thread")]
    async fn tcp_connection_drop_fails_fast() {
        let raw = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = raw.local_addr().unwrap();
        tokio::spawn(async move {
            let (s, _) = raw.accept().await.unwrap();
            drop(s); // immediate FIN
        });

        let client = tcp_connect(addr).await.unwrap();
        // Bounded by the test harness, not an internal timeout: the link must
        // resolve every attempt to an error rather than block forever.
        let mut errored = false;
        for _ in 0..50 {
            if client.request(b"ping".to_vec()).await.is_err() {
                errored = true;
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(
            errored,
            "dropped connection must surface as Closed, not hang"
        );
    }
}
