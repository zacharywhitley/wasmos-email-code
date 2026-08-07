//! `wasmos-transport-wireguard` — ADR-0025 §Rollout **S6 landing**.
//!
//! Userspace-WireGuard implementation of the runtime-side
//! [`TransportProvider`] trait (defined in
//! `wasmos-runtime::host_network`) behind the identity-addressed
//! `wasmos:host/network` Layer-1 host capability. Guests never see
//! WireGuard vocabulary — the peer public-key, noise state machine,
//! and outer UDP socket all stay host-side per ADR-0004's Layer-1
//! uniform discipline.
//!
//! Kernel-free by design. This crate wraps
//! [`boringtun`](https://github.com/cloudflare/boringtun) — Cloudflare's
//! userspace WireGuard — precisely so a browser tab, edge worker, or
//! any wasmos embedder without `CAP_NET_ADMIN` / a kernel module can
//! host the tunnel. There is no dependency on the Linux `wireguard`
//! kernel module, on `wg` netlink, or on `wg-quick`.
//!
//! # Public surface
//!
//! - [`WireguardTransportProvider`] — owns the local static private
//!   key + a table of known peers (public-key -> outer UDP endpoint)
//!   and implements
//!   [`wasmos_runtime::host_network::TransportProvider`]. Peers are
//!   registered at bootstrap; the S6 slice does not implement peer
//!   discovery.
//! - [`WireguardPeer`] — one row in the peer table: the peer's static
//!   public key + its current outer UDP endpoint. Allowed-IPs are
//!   accepted at register-time for parity with `wg-quick` conf files
//!   but are not enforced at this slice (see §Framing below).
//! - [`WireguardConnection`] — a live tunnel to a specific peer;
//!   implements [`wasmos_runtime::host_network::Connection`].
//! - [`WIREGUARD_URI_SCHEME`] / [`WIREGUARD_URI_SCHEME_WITH_SLASHES`]
//!   — the cap-string prefix this provider claims. Any identity that
//!   does not start with `wireguard://` is declined so the
//!   [`TransportRegistry`] can fall through to the next provider.
//! - [`base64_pubkey`] / [`parse_base64_pubkey`] — small helpers for
//!   the cap-string <-> peer-pubkey round-trip (public so downstream
//!   tests can build the canonical identity without depending on the
//!   base64 alphabet choice).
//!
//! [`TransportRegistry`]: wasmos_runtime::host_network::TransportRegistry
//!
//! # Identity mapping (S6)
//!
//! ```text
//! wireguard://<base64-pubkey>    # 32-byte x25519 static public key,
//!                                #   URL-safe base64 (`STANDARD_NO_PAD`)
//! ```
//!
//! Anything that does not parse (missing `wireguard://` prefix, bad
//! base64, wrong key length) returns `None` from
//! [`TransportProvider::dial`] so the registry falls through. A peer
//! that IS well-formed but was never registered on the provider
//! surfaces as `NetworkError::Transport("wireguard: unknown peer
//! <pubkey>")` — the registry short-circuits at that point per
//! ADR-0025 §Decision (the peer's pubkey is a claim on the identity,
//! even if we can't dial it right now).
//!
//! # Protocol argument
//!
//! WireGuard has no in-band `protocol` label — the tunnel encrypts an
//! opaque IP-packet substrate and every wire byte is a WG framed
//! datagram. The `protocol` argument passed to
//! [`wasmos_runtime::host_network::TransportProvider::dial`] is
//! accepted and ignored by this provider at S6. A follow-up slice
//! that lifts multi-stream framing (see ADR-0025 §Open questions) is
//! the natural place to give `protocol` a meaning here (probably as
//! an in-payload label that peers on both sides agree on).
//!
//! # Framing — byte-stream over an IP-packet substrate
//!
//! **This is the design decision the ADR-0025 S6 reality-check
//! flagged.** WireGuard is packet-oriented: `boringtun::noise::Tunn`
//! exposes `encapsulate(payload, dst)` / `decapsulate(src_addr,
//! datagram, dst)`, and the decapsulator explicitly validates that
//! every decrypted payload parses as an IPv4 or IPv6 packet (see
//! `Tunn::validate_decapsulated_packet` — non-IP payloads return
//! `WireGuardError::InvalidPacket`).
//!
//! The runtime-side [`Connection`] trait, on the other hand, is
//! byte-stream shaped: `send(&[u8]) -> Result<()>` /
//! `recv() -> Result<Vec<u8>>`. Bridging the two requires a framing
//! layer.
//!
//! **S6 choice.** Each `Connection::send(bytes)` synthesises a
//! minimal 20-byte IPv4 header covering exactly `bytes.len() + 20`
//! total bytes, with src/dst = `0.0.0.0`, TTL = 64, protocol =
//! [`WASMOS_BYTESTREAM_IP_PROTOCOL`] (99, an IANA-reserved private-
//! use number), and a zero checksum (boringtun does not validate
//! IPv4 header checksums — its parser only reads version, total-
//! length, and src-IP fields). Each `Connection::recv()` strips
//! that 20-byte header. Both peers using this provider on both sides
//! see the guest's byte payload as-is.
//!
//! Consequence: this transport is **wasmos-internal only** at S6.
//! Peers running stock `wg` / `wg-quick` will treat our datagrams as
//! IP protocol 99 with src/dst `0.0.0.0` and drop them at the
//! allowed-IPs check. That is fine — this is an identity-addressed
//! transport across trusted wasmos embedders, not a general-purpose
//! WireGuard mesh member.
//!
//! [`Connection`]: wasmos_runtime::host_network::Connection
//!
//! # Not yet wired
//!
//! - Grant check against `InvocationContext` (ADR-0018) — S3. The
//!   provider is called only after the runtime-side grant check
//!   passes, so grant semantics are enforced above this crate.
//! - Audit emission (ADR-0016) — S3. Similarly emitted from the
//!   runtime, not this provider.
//! - Peer discovery. Peers are registered at bootstrap via
//!   [`WireguardTransportProvider::add_peer`]. A dynamic discovery
//!   layer (roaming updates, allowed-IP enforcement, keep-alive
//!   scheduling) is a follow-up.
//! - Real IP-packet routing. The synthetic IPv4 framing above makes
//!   byte-stream `send`/`recv` interop between two instances of this
//!   provider work. A future slice that adds TUN-device egress or
//!   in-guest IP-packet routing would lift the framing to a proper
//!   `wasmos:host/tun` cap.

#![warn(missing_docs)]
#![warn(clippy::pedantic)]
#![forbid(unsafe_code)]
#![allow(clippy::module_name_repetitions)]
#![allow(clippy::doc_markdown)]

use std::{
    collections::HashMap,
    fmt,
    future::Future,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    pin::Pin,
    sync::{
        atomic::{AtomicU32, Ordering},
        Arc, RwLock,
    },
    time::Duration,
};

use base64::{engine::general_purpose::STANDARD_NO_PAD, Engine};
use boringtun::{
    noise::{Tunn, TunnResult},
    x25519,
};
use tokio::{
    net::UdpSocket,
    sync::Mutex,
    time,
};
use wasmos_runtime::host_network::{
    BoxConnection, Connection, NetworkError, TransportProvider,
};

/// URI scheme this provider claims — `wireguard`. Every identity
/// handed to [`TransportProvider::dial`] that does not start with
/// `wireguard://` is declined so the registry can fall through to
/// the next provider.
pub const WIREGUARD_URI_SCHEME: &str = "wireguard";

/// Full `"wireguard://"` marker string — the scheme plus the URI's
/// authority separator. Callers embedding this in a formatted
/// identity can use this constant so a rename cascades in one place.
pub const WIREGUARD_URI_SCHEME_WITH_SLASHES: &str = "wireguard://";

/// IP protocol number injected into the synthetic IPv4 header wrapping
/// each `Connection::send(bytes)`. Value **99** is IANA-reserved for
/// "any private encryption scheme" — a natural fit for a wasmos-
/// internal byte-stream substrate that peers OUTSIDE this provider are
/// not expected to parse.
pub const WASMOS_BYTESTREAM_IP_PROTOCOL: u8 = 99;

/// Minimum IPv4 header size in bytes — the synthetic header this
/// provider prefixes to every `send` payload.
const IPV4_HEADER_LEN: usize = 20;

/// Maximum single-datagram payload boringtun will encapsulate. WG's
/// data-packet overhead is 32 bytes; leaving 1400 bytes for the
/// payload keeps us clear of any 1500-byte-MTU path without discovery.
const MAX_PAYLOAD_BYTES: usize = 1400;

/// Ciphertext buffer size for one WG datagram — payload + 32-byte
/// data-packet overhead + a generous safety margin. Handshake init
/// (148B) and response (92B) both fit trivially.
const CIPHERTEXT_BUF_BYTES: usize = 4096;

/// Wall-clock timeout for the initial WG handshake — a peer that
/// does not respond within this window is treated as unreachable.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

/// A single peer registered on a [`WireguardTransportProvider`].
///
/// `allowed_ips` mirrors the `wg-quick` conf field for parity — the
/// S6 slice does not enforce it (see §Framing in the crate docs);
/// stored so a follow-up slice that wires real IP-packet routing has
/// the field without a public-API break.
#[derive(Debug, Clone)]
pub struct WireguardPeer {
    /// Peer's static x25519 public key. Base64-encoded via
    /// [`base64_pubkey`], it becomes the `<opaque>` suffix of the
    /// cap-string identity.
    pub public_key: x25519::PublicKey,
    /// Peer's current outer UDP endpoint. Roaming (a peer whose
    /// endpoint changes) is not handled at S6 — a follow-up slice
    /// wires that in.
    pub endpoint: SocketAddr,
    /// Advertised allowed-IPs for the peer. Accepted at register-
    /// time for `wg-quick` parity; not enforced at S6 (the synthetic
    /// IPv4 framing uses `0.0.0.0/0`-style src/dst — see §Framing).
    pub allowed_ips: Vec<IpAddr>,
}

/// Base64-encode a peer's x25519 public key into the form used inside
/// the cap-string identity (`wireguard://<base64-pubkey>`).
#[must_use]
pub fn base64_pubkey(pk: &x25519::PublicKey) -> String {
    STANDARD_NO_PAD.encode(pk.as_bytes())
}

/// Parse a base64-encoded x25519 public key (the `<opaque>` suffix of
/// the cap-string identity). Returns `None` on any decode error or
/// wrong key length.
#[must_use]
pub fn parse_base64_pubkey(s: &str) -> Option<x25519::PublicKey> {
    let bytes = STANDARD_NO_PAD.decode(s).ok()?;
    let arr: [u8; 32] = bytes.try_into().ok()?;
    Some(x25519::PublicKey::from(arr))
}

/// boringtun-backed [`TransportProvider`]. Owns the local static
/// private key + a table of known peers (public-key -> outer UDP
/// endpoint) and implements
/// [`wasmos_runtime::host_network::TransportProvider`].
///
/// Construction is decoupled from configuration deliberately: the
/// embedder decides which x25519 private key to use (persisted secret
/// vs. ephemeral / process-scoped) and which peers to register at
/// boot. Peers can be added and removed over the provider's lifetime
/// via [`WireguardTransportProvider::add_peer`] /
/// [`WireguardTransportProvider::remove_peer`].
///
/// The provider is `Send + Sync + 'static` because
/// [`TransportProvider`] requires it — the peer table is behind an
/// `RwLock` and the static private key is `Arc`-owned.
pub struct WireguardTransportProvider {
    static_private: Arc<x25519::StaticSecret>,
    static_public: x25519::PublicKey,
    peers: RwLock<HashMap<[u8; 32], WireguardPeer>>,
    /// Monotonic per-dial index handed to `Tunn::new`. WG uses the
    /// low byte of `index << 8` for session ring positioning; keeping
    /// this atomic per-provider avoids two dials colliding on the
    /// same session index.
    next_index: AtomicU32,
}

impl fmt::Debug for WireguardTransportProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WireguardTransportProvider")
            .field("static_public", &base64_pubkey(&self.static_public))
            .field("peer_count", &self.peers.read().expect("poisoned").len())
            .finish()
    }
}

impl WireguardTransportProvider {
    /// Build a provider around a caller-supplied static private key.
    /// Preferred entry point — the embedder is responsible for the
    /// key's lifetime (persisted secret, HSM, or fresh per-process).
    #[must_use]
    pub fn new(static_private: x25519::StaticSecret) -> Self {
        let static_public = x25519::PublicKey::from(&static_private);
        Self {
            static_private: Arc::new(static_private),
            static_public,
            peers: RwLock::new(HashMap::new()),
            next_index: AtomicU32::new(1),
        }
    }

    /// Local static public key. Downstream embedders publish this so
    /// remote peers can dial back with `wireguard://<base64-pubkey>`.
    #[must_use]
    pub fn static_public(&self) -> x25519::PublicKey {
        self.static_public
    }

    /// Canonical cap-string identity for this provider — the value a
    /// remote peer would use as the `peer` argument to
    /// `wasmos:host/network.connect` when dialling this side.
    #[must_use]
    pub fn identity(&self) -> String {
        format!(
            "{WIREGUARD_URI_SCHEME_WITH_SLASHES}{}",
            base64_pubkey(&self.static_public)
        )
    }

    /// Register (or replace) a peer's configuration. Idempotent — a
    /// second call with the same `public_key` overwrites the
    /// endpoint + allowed-IPs, which matches roaming semantics.
    pub fn add_peer(&self, peer: WireguardPeer) {
        self.peers
            .write()
            .expect("poisoned")
            .insert(*peer.public_key.as_bytes(), peer);
    }

    /// Remove a peer's configuration. A subsequent `dial` for the
    /// identity fails with `NetworkError::Transport("wireguard:
    /// unknown peer ...")`.
    pub fn remove_peer(&self, public_key: &x25519::PublicKey) {
        self.peers
            .write()
            .expect("poisoned")
            .remove(public_key.as_bytes());
    }

    /// Snapshot of currently-registered peer pubkeys — useful for
    /// bootstrap logging and tests. Order is unspecified.
    #[must_use]
    pub fn peer_pubkeys(&self) -> Vec<x25519::PublicKey> {
        self.peers
            .read()
            .expect("poisoned")
            .values()
            .map(|p| p.public_key)
            .collect()
    }

    /// Parse an ADR-0012 cap-string as an x25519 public key, or
    /// return `None` if this provider does not claim the identity.
    /// Public so downstream tests can assert on the parse behavior
    /// without going through [`TransportProvider::dial`].
    #[must_use]
    pub fn parse_identity(peer: &str) -> Option<x25519::PublicKey> {
        let stripped = peer.strip_prefix(WIREGUARD_URI_SCHEME_WITH_SLASHES)?;
        let head = stripped.split('/').next().unwrap_or("");
        parse_base64_pubkey(head)
    }
}

impl TransportProvider for WireguardTransportProvider {
    fn name(&self) -> &str {
        WIREGUARD_URI_SCHEME
    }

    fn dial<'a>(
        &'a self,
        peer: &'a str,
        _protocol: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<Result<BoxConnection, NetworkError>>> + Send + 'a>>
    {
        Box::pin(async move {
            let peer_pubkey = Self::parse_identity(peer)?;
            // Look up the peer's endpoint. A well-formed identity we
            // don't recognize is CLAIMED (`Some(Err(...))`) so the
            // registry short-circuits rather than falling through —
            // the operator asked for a WG dial to a specific pubkey,
            // and no other provider is going to satisfy that.
            let peer_cfg = {
                let table = self.peers.read().expect("poisoned");
                table.get(peer_pubkey.as_bytes()).cloned()
            };
            let Some(peer_cfg) = peer_cfg else {
                return Some(Err(NetworkError::Transport(format!(
                    "wireguard: unknown peer {}",
                    base64_pubkey(&peer_pubkey)
                ))));
            };

            let index = self.next_index.fetch_add(1, Ordering::Relaxed);
            let result = WireguardConnection::dial(
                (*self.static_private).clone(),
                peer_cfg,
                index,
            )
            .await
            .map(|c| Box::new(c) as BoxConnection);
            Some(result)
        })
    }
}

/// [`Connection`] impl over a single boringtun tunnel.
///
/// Owns the noise state machine ([`Tunn`]) behind a
/// [`tokio::sync::Mutex`] because the [`Connection`] trait's methods
/// take `&self` — the runtime resource-table stores the connection
/// behind a shared reference so a guest calling `send` and `recv`
/// concurrently is well-defined. `Tunn`'s encapsulate/decapsulate
/// methods take `&mut self`; the mutex is the minimum synchronization
/// needed. Contention is application-controlled — a guest that
/// issues sequential send/recv pairs sees no lock overhead beyond
/// the uncontended acquire.
///
/// The outer UDP socket is `Arc<UdpSocket>` so `send_to` and
/// `recv_from` from the same guest concurrent calls do not need a
/// mutex (tokio's `UdpSocket` is `&self`-safe for both operations).
pub struct WireguardConnection {
    tunn: Mutex<Tunn>,
    socket: Arc<UdpSocket>,
    peer_endpoint: SocketAddr,
}

impl WireguardConnection {
    /// Bind a fresh loopback-friendly UDP socket, create a `Tunn`
    /// for the given peer, and drive the initial handshake to
    /// completion. Called from
    /// [`WireguardTransportProvider::dial`].
    ///
    /// The bound UDP socket uses `0.0.0.0:0`; the OS assigns a free
    /// ephemeral port. Embedders that want a fixed bind address
    /// should either build the socket themselves (a
    /// `WireguardConnection::from_socket` follow-up would suffice)
    /// or steer this behaviour through a `WireguardTransportProvider`
    /// config knob (also a follow-up).
    async fn dial(
        static_private: x25519::StaticSecret,
        peer: WireguardPeer,
        index: u32,
    ) -> Result<Self, NetworkError> {
        let socket = UdpSocket::bind("0.0.0.0:0")
            .await
            .map_err(|e| NetworkError::Transport(format!("wireguard: udp bind: {e}")))?;
        let socket = Arc::new(socket);

        let mut tunn = Tunn::new(
            static_private,
            peer.public_key,
            None, // no PSK
            None, // no persistent keepalive
            index,
            None, // no rate limiter — initiator role
        );

        // 1. Format handshake init and send to peer.
        let mut buf = vec![0u8; CIPHERTEXT_BUF_BYTES];
        let init_len = match tunn.format_handshake_initiation(&mut buf, false) {
            TunnResult::WriteToNetwork(payload) => payload.len(),
            TunnResult::Err(e) => {
                return Err(NetworkError::Transport(format!(
                    "wireguard: format handshake init: {e:?}"
                )));
            }
            other => {
                return Err(NetworkError::Transport(format!(
                    "wireguard: unexpected handshake init result: {other:?}"
                )));
            }
        };
        socket
            .send_to(&buf[..init_len], peer.endpoint)
            .await
            .map_err(|e| NetworkError::Transport(format!("wireguard: send init: {e}")))?;

        // 2. Await the peer's handshake response + advance the
        //    tunnel state. `decapsulate` returns
        //    `WriteToNetwork(keepalive)` on a valid response; we
        //    must send that keepalive back to complete the session.
        let mut recv_buf = vec![0u8; CIPHERTEXT_BUF_BYTES];
        let mut out_buf = vec![0u8; CIPHERTEXT_BUF_BYTES];
        let response_deadline = time::Instant::now() + HANDSHAKE_TIMEOUT;
        loop {
            let remaining = response_deadline
                .checked_duration_since(time::Instant::now())
                .ok_or_else(|| {
                    NetworkError::Transport("wireguard: handshake timed out".into())
                })?;
            let (n, from) = time::timeout(remaining, socket.recv_from(&mut recv_buf))
                .await
                .map_err(|_| {
                    NetworkError::Transport("wireguard: handshake response timeout".into())
                })?
                .map_err(|e| NetworkError::Transport(format!("wireguard: recv: {e}")))?;
            if from != peer.endpoint {
                // Datagram from an unexpected source — drop and keep
                // waiting.
                continue;
            }
            match tunn.decapsulate(Some(from.ip()), &recv_buf[..n], &mut out_buf) {
                TunnResult::WriteToNetwork(reply) => {
                    // Send whatever WG asked us to (typically the
                    // post-handshake keepalive), then loop: boringtun
                    // may want us to drain queued packets in
                    // subsequent `decapsulate(&[], ...)` calls.
                    socket.send_to(reply, peer.endpoint).await.map_err(|e| {
                        NetworkError::Transport(format!("wireguard: send handshake reply: {e}"))
                    })?;
                    // Session is established — the first
                    // `WriteToNetwork` after our init is the response
                    // handler that also produced the initial
                    // keepalive. We're done.
                    break;
                }
                TunnResult::Done => {
                    // Nothing to send back; keep waiting for the
                    // real handshake response.
                    continue;
                }
                TunnResult::Err(e) => {
                    return Err(NetworkError::Transport(format!(
                        "wireguard: decapsulate handshake: {e:?}"
                    )));
                }
                TunnResult::WriteToTunnelV4(..) | TunnResult::WriteToTunnelV6(..) => {
                    // The peer sent an actual data packet before the
                    // handshake completed — a policy violation on
                    // their side. Bail out with a diagnostic; the
                    // ADR-0025 §Audit contract keeps the transport
                    // string opaque above this layer.
                    return Err(NetworkError::Transport(
                        "wireguard: unexpected data packet during handshake".into(),
                    ));
                }
            }
        }

        Ok(Self {
            tunn: Mutex::new(tunn),
            socket,
            peer_endpoint: peer.endpoint,
        })
    }

    /// Local UDP endpoint the outer WG socket is bound to. Exposed so
    /// the smoke test can seed the peer table with a matching
    /// endpoint after `dial` binds a fresh ephemeral port.
    ///
    /// # Errors
    /// Surfaces `io::Error` from the underlying `local_addr` call.
    pub fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.socket.local_addr()
    }
}

impl Connection for WireguardConnection {
    fn send<'a>(
        &'a self,
        data: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = Result<(), NetworkError>> + Send + 'a>> {
        Box::pin(async move {
            if data.len() > MAX_PAYLOAD_BYTES {
                return Err(NetworkError::Transport(format!(
                    "wireguard: payload {} bytes exceeds single-datagram cap {}",
                    data.len(),
                    MAX_PAYLOAD_BYTES
                )));
            }
            // Wrap the caller's byte payload in the minimal IPv4
            // header boringtun's `validate_decapsulated_packet`
            // expects. See §Framing in the crate docs.
            let mut framed = vec![0u8; IPV4_HEADER_LEN + data.len()];
            write_ipv4_header(&mut framed[..IPV4_HEADER_LEN], data.len());
            framed[IPV4_HEADER_LEN..].copy_from_slice(data);

            let mut ciphertext = vec![0u8; CIPHERTEXT_BUF_BYTES];
            let outgoing = {
                let mut tunn = self.tunn.lock().await;
                match tunn.encapsulate(&framed, &mut ciphertext) {
                    TunnResult::WriteToNetwork(bytes) => bytes.len(),
                    TunnResult::Done => 0,
                    TunnResult::Err(e) => {
                        return Err(NetworkError::Transport(format!(
                            "wireguard: encapsulate: {e:?}"
                        )));
                    }
                    other => {
                        return Err(NetworkError::Transport(format!(
                            "wireguard: unexpected encapsulate result: {other:?}"
                        )));
                    }
                }
            };
            if outgoing == 0 {
                return Ok(());
            }
            self.socket
                .send_to(&ciphertext[..outgoing], self.peer_endpoint)
                .await
                .map_err(|e| NetworkError::Transport(format!("wireguard: send: {e}")))?;
            Ok(())
        })
    }

    fn recv<'a>(
        &'a self,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, NetworkError>> + Send + 'a>> {
        Box::pin(async move {
            let mut recv_buf = vec![0u8; CIPHERTEXT_BUF_BYTES];
            let mut out_buf = vec![0u8; CIPHERTEXT_BUF_BYTES];
            loop {
                let (n, from) = self
                    .socket
                    .recv_from(&mut recv_buf)
                    .await
                    .map_err(|e| NetworkError::Transport(format!("wireguard: recv: {e}")))?;
                if from != self.peer_endpoint {
                    continue;
                }
                let mut tunn = self.tunn.lock().await;
                match tunn.decapsulate(Some(from.ip()), &recv_buf[..n], &mut out_buf) {
                    TunnResult::WriteToTunnelV4(payload, _src)
                    | TunnResult::WriteToTunnelV6(payload, _src) => {
                        // Strip the synthetic IPv4/6 header. For our
                        // send-side framing (§Framing) that is always
                        // 20 bytes; a peer that spoke real WG would
                        // carry a variable-length header we do not
                        // parse at S6 — surfacing as Transport error.
                        if payload.len() < IPV4_HEADER_LEN {
                            return Err(NetworkError::Transport(
                                "wireguard: decapsulated packet shorter than IPv4 header".into(),
                            ));
                        }
                        // We assume the sender used our own framing
                        // convention (protocol byte 99 + IHL=5) and
                        // strip exactly 20 bytes. See §Framing for
                        // the wasmos-internal-only caveat.
                        return Ok(payload[IPV4_HEADER_LEN..].to_vec());
                    }
                    TunnResult::WriteToNetwork(reply) => {
                        // WG asked us to send an outer datagram back
                        // (cookie reply, keepalive, re-handshake).
                        // Fire and forget — this is not the payload
                        // the caller is waiting for.
                        let reply_len = reply.len();
                        let reply_bytes = reply[..reply_len].to_vec();
                        drop(tunn);
                        self.socket
                            .send_to(&reply_bytes, self.peer_endpoint)
                            .await
                            .map_err(|e| {
                                NetworkError::Transport(format!(
                                    "wireguard: send reply: {e}"
                                ))
                            })?;
                        continue;
                    }
                    TunnResult::Done => {
                        // Empty keepalive — keep waiting for the
                        // next real datagram.
                        continue;
                    }
                    TunnResult::Err(e) => {
                        return Err(NetworkError::Transport(format!(
                            "wireguard: decapsulate: {e:?}"
                        )));
                    }
                }
            }
        })
    }

    fn close<'a>(&'a self) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(async move {
            // WireGuard has no in-band close frame — the tunnel just
            // stops sending. Dropping the socket + tunnel (via the
            // outer `Box<dyn Connection>` drop) releases the OS-side
            // UDP handle. Nothing to await.
        })
    }
}

/// Write a minimal IPv4 header covering `payload_len` bytes of
/// payload into `dst`. Assumes `dst.len() >= 20`.
///
/// Fields set:
/// - Version = 4, IHL = 5 (20-byte header, no options).
/// - Total length = 20 + `payload_len`, big-endian at offset 2.
/// - TTL = 64 (unused by boringtun's parser but a plausible default).
/// - Protocol = [`WASMOS_BYTESTREAM_IP_PROTOCOL`] at offset 9.
/// - Src / Dst = `0.0.0.0` (allowed-IPs would refuse a real routing
///   attempt; for the wasmos-internal byte-stream substrate that is
///   the point).
/// - Checksum = 0. boringtun does NOT validate IPv4 header checksums
///   in `validate_decapsulated_packet` (see the crate docs' §Framing
///   for the audit against upstream code).
fn write_ipv4_header(dst: &mut [u8], payload_len: usize) {
    debug_assert!(dst.len() >= IPV4_HEADER_LEN);
    let total_len = u16::try_from(IPV4_HEADER_LEN + payload_len)
        .expect("caller enforces MAX_PAYLOAD_BYTES");
    dst[0] = 0x45; // Version=4, IHL=5
    dst[1] = 0; // TOS
    dst[2..4].copy_from_slice(&total_len.to_be_bytes());
    dst[4..6].copy_from_slice(&0u16.to_be_bytes()); // Identification
    dst[6..8].copy_from_slice(&0u16.to_be_bytes()); // Flags + Fragment offset
    dst[8] = 64; // TTL
    dst[9] = WASMOS_BYTESTREAM_IP_PROTOCOL;
    dst[10..12].copy_from_slice(&0u16.to_be_bytes()); // Header checksum
    dst[12..16].copy_from_slice(&Ipv4Addr::UNSPECIFIED.octets());
    dst[16..20].copy_from_slice(&Ipv4Addr::UNSPECIFIED.octets());
}

#[cfg(test)]
mod tests {
    use super::*;
    use x25519::StaticSecret;

    fn fixed_secret(seed: u8) -> StaticSecret {
        let bytes = [seed; 32];
        StaticSecret::from(bytes)
    }

    #[test]
    fn declines_non_wireguard_identity() {
        assert!(WireguardTransportProvider::parse_identity("wasmos:actor/x").is_none());
        assert!(WireguardTransportProvider::parse_identity("iroh://abc").is_none());
        assert!(WireguardTransportProvider::parse_identity("").is_none());
    }

    #[test]
    fn declines_malformed_pubkey() {
        assert!(WireguardTransportProvider::parse_identity("wireguard://not-a-key").is_none());
        assert!(WireguardTransportProvider::parse_identity("wireguard://").is_none());
        // Right base64 alphabet, wrong length.
        assert!(WireguardTransportProvider::parse_identity("wireguard://YWJjZA").is_none());
    }

    #[test]
    fn identity_roundtrips() {
        let secret = fixed_secret(0x11);
        let provider = WireguardTransportProvider::new(secret);
        let id = provider.identity();
        assert!(id.starts_with(WIREGUARD_URI_SCHEME_WITH_SLASHES));
        let parsed = WireguardTransportProvider::parse_identity(&id).expect("parsed");
        assert_eq!(parsed.as_bytes(), provider.static_public().as_bytes());
    }

    #[test]
    fn peer_registration_records_pubkey() {
        let secret = fixed_secret(0x22);
        let provider = WireguardTransportProvider::new(secret);
        let peer_pk = x25519::PublicKey::from(&fixed_secret(0x33));
        provider.add_peer(WireguardPeer {
            public_key: peer_pk,
            endpoint: "127.0.0.1:9999".parse().unwrap(),
            allowed_ips: vec![],
        });
        let listed = provider.peer_pubkeys();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].as_bytes(), peer_pk.as_bytes());
    }

    #[test]
    fn ipv4_header_shape() {
        let mut buf = [0u8; IPV4_HEADER_LEN + 8];
        write_ipv4_header(&mut buf[..IPV4_HEADER_LEN], 8);
        assert_eq!(buf[0], 0x45);
        assert_eq!(u16::from_be_bytes([buf[2], buf[3]]), 28); // 20 + 8
        assert_eq!(buf[9], WASMOS_BYTESTREAM_IP_PROTOCOL);
        assert_eq!(buf[8], 64);
    }
}
