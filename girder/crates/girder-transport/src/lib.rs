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
//! **Phase 3: QUIC** (spike S7), behind the **off-by-default `quic`
//! feature**. [`QuicEnd`] is structurally a twin of [`TcpEnd`]: it reuses
//! the *identical* `datagram()` / [`Envelope`] framing, reader-demux,
//! single-writer and `closed`-fast-fail — only the bytes move over one
//! QUIC bidirectional stream. QUIC's mandatory TLS 1.3 is adopted as wire
//! *substrate* only (ephemeral self-signed cert, verification off for the
//! `127.0.0.1` gate — the QUIC analogue of loopback/TCP having no auth;
//! real PKI/mTLS is S4/S7-deferred). It is a third [`PeerLink`] variant
//! (`#[cfg(feature = "quic")]`); the default build never compiles it.
//!
//! The "behind the same seam" generalization is a closed `enum`
//! ([`PeerLink`]), **not** a `dyn Transport` trait: the transport set is
//! finite (loopback / TCP / QUIC), `async fn` in object-safe traits would
//! pull in `async-trait`. Static dispatch, phases 1–2 byte-for-byte
//! untouched. The leaf-crate discipline is **minimal-by-default**: the
//! default build is still serde+postcard+tokio only; QUIC's
//! quinn/rustls/rcgen compile *only* under `--features quic` (the
//! §11-shaped, additive, opt-in amendment — see `docs/S7-quic-transport.md`).
//!
//! Layering: this crate is a leaf (serde/postcard/tokio by default; QUIC
//! deps are feature-gated). It does **not**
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
// Phase 3 / spike S7: QUIC transport (off-by-default `quic` feature)
// ---------------------------------------------------------------------------

/// QUIC peer link. Off by default — compiles only with `--features quic`.
///
/// `QuicEnd` is structurally a twin of [`TcpEnd`] (S7 D4): it reuses the
/// **identical** `datagram()` / [`Envelope`] framing, the reader-demux /
/// single-writer split, and the `closed`-flag fast-fail — only the bytes
/// move over one QUIC **bidirectional stream** instead of a `TcpStream`.
/// The connector opens the bi-stream; the acceptor accepts it. QUIC's
/// mandatory TLS 1.3 is adopted as transport *substrate* only: an
/// ephemeral self-signed cert with verification disabled for the
/// `127.0.0.1` gate (S7 D3 — the QUIC analogue of loopback/TCP having no
/// auth). Real PKI/mTLS is S4/S7-deferred.
#[cfg(feature = "quic")]
pub mod quic {
    use super::{datagram, decode, Envelope, Frame, TransportError, MAX_FRAME};
    use std::net::SocketAddr;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, Mutex as StdMutex};
    use std::{collections::HashMap, io};
    use tokio::sync::{mpsc, oneshot, Mutex};

    const ALPN: &[u8] = b"girder-c1";

    fn io_err<E: std::fmt::Display>(e: E) -> io::Error {
        io::Error::other(e.to_string())
    }

    /// Disables certificate/identity checking. Sound here *only* because the
    /// gate is `127.0.0.1` with a throwaway per-process cert and QUIC's TLS
    /// is used as wire substrate, not authentication (S7 D3). Promoting to
    /// real PKI/mTLS is the deferred D6.
    #[derive(Debug)]
    struct SkipServerVerify(Arc<rustls::crypto::CryptoProvider>);

    impl rustls::client::danger::ServerCertVerifier for SkipServerVerify {
        fn verify_server_cert(
            &self,
            _end_entity: &rustls::pki_types::CertificateDer<'_>,
            _intermediates: &[rustls::pki_types::CertificateDer<'_>],
            _server_name: &rustls::pki_types::ServerName<'_>,
            _ocsp: &[u8],
            _now: rustls::pki_types::UnixTime,
        ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
            Ok(rustls::client::danger::ServerCertVerified::assertion())
        }
        fn verify_tls12_signature(
            &self,
            _message: &[u8],
            _cert: &rustls::pki_types::CertificateDer<'_>,
            _dss: &rustls::DigitallySignedStruct,
        ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
            Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
        }
        fn verify_tls13_signature(
            &self,
            _message: &[u8],
            _cert: &rustls::pki_types::CertificateDer<'_>,
            _dss: &rustls::DigitallySignedStruct,
        ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
            Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
        }
        fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
            self.0.signature_verification_algorithms.supported_schemes()
        }
    }

    fn provider() -> Arc<rustls::crypto::CryptoProvider> {
        Arc::new(rustls::crypto::ring::default_provider())
    }

    /// Server endpoint with a fresh self-signed cert (S7 D3).
    fn server_config() -> io::Result<quinn::ServerConfig> {
        let ck =
            rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).map_err(io_err)?;
        let cert = ck.cert.der().clone();
        let key = rustls::pki_types::PrivateKeyDer::Pkcs8(
            rustls::pki_types::PrivatePkcs8KeyDer::from(ck.key_pair.serialize_der()),
        );
        let mut tls = rustls::ServerConfig::builder_with_provider(provider())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(io_err)?
            .with_no_client_auth()
            .with_single_cert(vec![cert], key)
            .map_err(io_err)?;
        tls.alpn_protocols = vec![ALPN.to_vec()];
        let qsc = quinn::crypto::rustls::QuicServerConfig::try_from(tls).map_err(io_err)?;
        Ok(quinn::ServerConfig::with_crypto(Arc::new(qsc)))
    }

    /// Client config that trusts the throwaway cert (S7 D3).
    fn client_config() -> io::Result<quinn::ClientConfig> {
        let p = provider();
        let mut tls = rustls::ClientConfig::builder_with_provider(p.clone())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(io_err)?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(SkipServerVerify(p)))
            .with_no_client_auth();
        tls.alpn_protocols = vec![ALPN.to_vec()];
        let qcc = quinn::crypto::rustls::QuicClientConfig::try_from(tls).map_err(io_err)?;
        Ok(quinn::ClientConfig::new(Arc::new(qcc)))
    }

    /// Whether this end opened the connection (so it `open_bi`s) or accepted
    /// it (so it `accept_bi`s) — S7 D4's "one client-opened bi-stream".
    enum Role {
        Connector,
        Acceptor,
    }

    /// A multiplexed request/reply link over one QUIC bi-stream. Same
    /// `request` / `serve_next` surface as [`TcpEnd`] / `LoopbackEnd`, so
    /// it flows through the identical runtime seam via `PeerLink::Quic`.
    /// Cheap to clone (shared `Arc`s + `quinn::Connection` is itself an
    /// `Arc` handle); the `Endpoint` is kept alive for the link's life.
    #[derive(Clone)]
    pub struct QuicEnd {
        writer: mpsc::UnboundedSender<Vec<u8>>,
        pending: Arc<StdMutex<HashMap<u64, oneshot::Sender<Vec<u8>>>>>,
        next_id: Arc<AtomicU64>,
        closed: Arc<AtomicBool>,
        inbound: Arc<Mutex<mpsc::UnboundedReceiver<Frame>>>,
        _endpoint: Arc<quinn::Endpoint>,
        _conn: quinn::Connection,
    }

    impl QuicEnd {
        fn spawn(endpoint: Arc<quinn::Endpoint>, conn: quinn::Connection, role: Role) -> Self {
            let (writer_tx, mut writer_rx) = mpsc::unbounded_channel::<Vec<u8>>();
            let (inbound_tx, inbound_rx) = mpsc::unbounded_channel::<Frame>();
            let pending: Arc<StdMutex<HashMap<u64, oneshot::Sender<Vec<u8>>>>> =
                Arc::new(StdMutex::new(HashMap::new()));
            let closed = Arc::new(AtomicBool::new(false));

            let pend = pending.clone();
            let closed_io = closed.clone();
            let wtx_inbound = writer_tx.clone();
            let conn_io = conn.clone();
            tokio::spawn(async move {
                // Acquire the single bi-stream by role (D4). Errors here mean
                // the link never came up → poison so `request` fails fast.
                let opened = match role {
                    Role::Connector => conn_io.open_bi().await,
                    Role::Acceptor => conn_io.accept_bi().await,
                };
                let (mut send, mut recv) = match opened {
                    Ok(pair) => pair,
                    Err(_) => {
                        closed_io.store(true, Ordering::SeqCst);
                        pend.lock().unwrap().clear();
                        return;
                    }
                };

                // Writer subtask: drains the queue onto the send stream.
                let writer = tokio::spawn(async move {
                    while let Some(buf) = writer_rx.recv().await {
                        if send.write_all(&buf).await.is_err() {
                            break;
                        }
                    }
                });

                // Reader loop: frame datagrams, demux replies, dispatch
                // requests — byte-identical logic to `TcpEnd::from_stream`.
                loop {
                    let mut len = [0u8; 4];
                    if recv.read_exact(&mut len).await.is_err() {
                        break;
                    }
                    let n = u32::from_be_bytes(len);
                    if n == 0 || n > MAX_FRAME {
                        break;
                    }
                    let mut buf = vec![0u8; n as usize];
                    if recv.read_exact(&mut buf).await.is_err() {
                        break;
                    }
                    let env: Envelope = match decode(&buf) {
                        Ok(e) => e,
                        Err(_) => break,
                    };
                    if env.reply {
                        if let Some(tx) = pend.lock().unwrap().remove(&env.id) {
                            let _ = tx.send(env.body);
                        }
                    } else {
                        let (rtx, rrx) = oneshot::channel::<Vec<u8>>();
                        if inbound_tx.send((env.body, rtx)).is_err() {
                            break;
                        }
                        let wtx = wtx_inbound.clone();
                        let id = env.id;
                        tokio::spawn(async move {
                            if let Ok(reply) = rrx.await {
                                let _ = wtx.send(datagram(id, true, reply));
                            }
                        });
                    }
                }
                // Link down: poison, fail every waiter, stop the writer.
                closed_io.store(true, Ordering::SeqCst);
                pend.lock().unwrap().clear();
                writer.abort();
            });

            QuicEnd {
                writer: writer_tx,
                pending,
                next_id: Arc::new(AtomicU64::new(1)),
                closed,
                inbound: Arc::new(Mutex::new(inbound_rx)),
                _endpoint: endpoint,
                _conn: conn,
            }
        }

        /// Send a frame and await its reply; a torn link is `Closed`, never
        /// a hang (identical contract to [`TcpEnd::request`]).
        pub async fn request(&self, frame: Vec<u8>) -> Result<Vec<u8>, TransportError> {
            if self.closed.load(Ordering::SeqCst) {
                return Err(TransportError::Closed);
            }
            let id = self.next_id.fetch_add(1, Ordering::Relaxed);
            let (tx, rx) = oneshot::channel();
            self.pending.lock().unwrap().insert(id, tx);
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

        /// Next inbound request + its reply channel; `None` once the link
        /// ends (mirrors [`TcpEnd::serve_next`]).
        pub async fn serve_next(&self) -> Option<(Vec<u8>, oneshot::Sender<Vec<u8>>)> {
            self.inbound.lock().await.recv().await
        }
    }

    /// Dial a QUIC peer (S7 D3 skip-verify client). Mirrors `tcp_connect`.
    pub async fn quic_connect(addr: SocketAddr) -> io::Result<QuicEnd> {
        let mut endpoint = quinn::Endpoint::client("127.0.0.1:0".parse().expect("loopback bind"))?;
        endpoint.set_default_client_config(client_config()?);
        let conn = endpoint
            .connect(addr, "localhost")
            .map_err(io_err)?
            .await
            .map_err(io_err)?;
        Ok(QuicEnd::spawn(Arc::new(endpoint), conn, Role::Connector))
    }

    /// A bound QUIC acceptor — symmetric to [`super::TcpListener`]; each
    /// `accept()` is one peer link ([`QuicEnd`]).
    pub struct QuicListener {
        endpoint: Arc<quinn::Endpoint>,
    }

    impl QuicListener {
        /// Bind `addr` (use port `0` for an ephemeral port in tests). A
        /// fresh self-signed cert is minted per listener (S7 D3).
        pub async fn bind(addr: SocketAddr) -> io::Result<Self> {
            let endpoint = quinn::Endpoint::server(server_config()?, addr)?;
            Ok(Self {
                endpoint: Arc::new(endpoint),
            })
        }

        /// The actually-bound address (resolves an ephemeral `:0` port).
        pub fn local_addr(&self) -> io::Result<SocketAddr> {
            self.endpoint.local_addr()
        }

        /// Accept one peer connection as a [`QuicEnd`]. Returns once the
        /// QUIC handshake completes; the bi-stream is accepted lazily in
        /// the IO task (so an idle peer never blocks `accept`).
        pub async fn accept(&self) -> io::Result<QuicEnd> {
            let incoming = self
                .endpoint
                .accept()
                .await
                .ok_or_else(|| io_err("quic endpoint closed"))?;
            let conn = incoming.await.map_err(io_err)?;
            Ok(QuicEnd::spawn(self.endpoint.clone(), conn, Role::Acceptor))
        }
    }

    #[cfg(test)]
    mod quic_tests {
        use super::*;
        use std::time::Duration;

        // Phase-3 parity with the TCP demux gate: many requests in flight on
        // ONE QUIC bi-stream, each reply matched to its request by id.
        #[tokio::test(flavor = "multi_thread")]
        async fn quic_concurrent_demux_round_trip() {
            let listener = QuicListener::bind("127.0.0.1:0".parse().unwrap())
                .await
                .unwrap();
            let addr = listener.local_addr().unwrap();

            tokio::spawn(async move {
                let server = listener.accept().await.unwrap();
                while let Some((body, reply)) = server.serve_next().await {
                    let mut echo = b"re:".to_vec();
                    echo.extend_from_slice(&body);
                    let _ = reply.send(echo);
                }
            });

            let client = quic_connect(addr).await.unwrap();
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

        // S4/S7 invariant over QUIC: a dropped connection makes `request`
        // fail fast (`Closed`), never hang. Server accepts then closes the
        // connection immediately.
        #[tokio::test(flavor = "multi_thread")]
        async fn quic_connection_drop_fails_fast() {
            let endpoint =
                quinn::Endpoint::server(server_config().unwrap(), "127.0.0.1:0".parse().unwrap())
                    .unwrap();
            let addr = endpoint.local_addr().unwrap();
            tokio::spawn(async move {
                if let Some(inc) = endpoint.accept().await {
                    if let Ok(conn) = inc.await {
                        conn.close(0u32.into(), b"bye");
                    }
                }
                // Keep the endpoint alive briefly so the CLOSE frame flushes.
                tokio::time::sleep(Duration::from_millis(200)).await;
            });

            // A connect that itself fails is already fail-fast (not a hang).
            let client = match quic_connect(addr).await {
                Ok(c) => c,
                Err(_) => return,
            };
            let mut errored = false;
            for _ in 0..50 {
                if client.request(b"ping".to_vec()).await.is_err() {
                    errored = true;
                    break;
                }
                tokio::task::yield_now().await;
            }
            assert!(errored, "dropped QUIC connection must surface as Closed");
        }
    }
}

#[cfg(feature = "quic")]
pub use quic::{quic_connect, QuicEnd, QuicListener};

// ---------------------------------------------------------------------------
// PeerLink: the transport-agnostic seam (loopback | TCP | QUIC)
// ---------------------------------------------------------------------------

/// What the runtime holds per peer. A closed enum, not a `dyn` trait: the
/// transport set is finite and the leaf-crate discipline forbids the
/// `async-trait` dep object-safe `async fn` would require. Phase 1
/// (`Loopback`) is untouched; phase 3 adds a `Quic` variant here.
#[derive(Clone)]
pub enum PeerLink {
    Loopback(LoopbackEnd),
    Tcp(TcpEnd),
    #[cfg(feature = "quic")]
    Quic(QuicEnd),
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

#[cfg(feature = "quic")]
impl From<QuicEnd> for PeerLink {
    fn from(e: QuicEnd) -> Self {
        PeerLink::Quic(e)
    }
}

impl PeerLink {
    /// Send a frame to the peer and await its reply (transport-dispatched).
    pub async fn request(&self, frame: Vec<u8>) -> Result<Vec<u8>, TransportError> {
        match self {
            PeerLink::Loopback(e) => e.request(frame).await,
            PeerLink::Tcp(e) => e.request(frame).await,
            #[cfg(feature = "quic")]
            PeerLink::Quic(e) => e.request(frame).await,
        }
    }

    /// Next inbound request + its reply channel; `None` once the link ends.
    pub async fn serve_next(&self) -> Option<(Vec<u8>, oneshot::Sender<Vec<u8>>)> {
        match self {
            PeerLink::Loopback(e) => e.serve_next().await,
            PeerLink::Tcp(e) => e.serve_next().await,
            #[cfg(feature = "quic")]
            PeerLink::Quic(e) => e.serve_next().await,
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
