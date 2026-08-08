//! `wasmos-transport-wireguard` — ADR-0025 §Rollout **S6 landing**
//! plus the S6-follow-up **wg-udp://** real-IP routing slice.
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
//! # Two coexisting URI schemes
//!
//! The provider dispatches on the cap-string's URI scheme:
//!
//! - [`WIREGUARD_URI_SCHEME`] (`wireguard://<base64-pubkey>`) — the
//!   original S6 wasmos-internal shim. Payload is wrapped in a
//!   synthetic 20-byte IPv4 header with `src=dst=0.0.0.0`, protocol
//!   [`WASMOS_BYTESTREAM_IP_PROTOCOL`]. Peer lookup is by static
//!   x25519 pubkey.
//! - [`WG_UDP_URI_SCHEME`] (`wg-udp://<ipv4>:<port>`) — the follow-up
//!   real-IP routing scheme. Payload is wrapped in a real IPv4+UDP
//!   header (protocol=17) with proper header + UDP checksums and
//!   `src=provider.local_ip`, `dst=target_ip`. Peer lookup is by
//!   longest-prefix match on [`WireguardPeer::allowed_ips`] — the
//!   standard WireGuard cryptokey-routing rule.
//!
//! Both schemes ride the SAME `WireguardTransportProvider` and the
//! same underlying boringtun tunnel. Only the framing wrapped around
//! the caller's byte payload differs.
//!
//! # Public surface
//!
//! - [`WireguardTransportProvider`] — owns the local static private
//!   key + a table of known peers and implements
//!   [`wasmos_runtime::host_network::TransportProvider`]. A follow-up
//!   embedder that wants to serve `wg-udp://` also calls
//!   [`WireguardTransportProvider::with_local_ip`] at build time so
//!   the outgoing IPv4 header has a plausible `src`.
//! - [`WireguardPeer`] — one row in the peer table. `allowed_ips` is
//!   a list of [`Ipv4Cidr`] entries; the `wg-udp://` scheme uses them
//!   for cryptokey routing (longest-prefix wins).
//! - [`WireguardConnection`] — enum with two variants
//!   ([`WireguardConnection::Internal`] / [`WireguardConnection::UdpFlow`])
//!   that carry the same boringtun tunnel + outer UDP socket, differ
//!   only in the inner framing they encode/decode.
//! - [`DialTarget`] / [`parse_dial_target`] — the URI-dispatch helper
//!   the provider uses (public so downstream tests can assert on the
//!   parse behaviour without going through
//!   [`TransportProvider::dial`]).
//! - [`WIREGUARD_URI_SCHEME`] / [`WIREGUARD_URI_SCHEME_WITH_SLASHES`]
//!   and [`WG_UDP_URI_SCHEME`] / [`WG_UDP_URI_SCHEME_WITH_SLASHES`]
//!   — cap-string prefixes this provider claims.
//! - [`base64_pubkey`] / [`parse_base64_pubkey`] — helpers for the
//!   cap-string <-> peer-pubkey round-trip.
//!
//! [`TransportRegistry`]: wasmos_runtime::host_network::TransportRegistry
//!
//! # Identity mapping
//!
//! ```text
//! wireguard://<base64-pubkey>       # 32-byte x25519 static public
//!                                   #   key, `URL_SAFE_NO_PAD` base64
//! wg-udp://<ipv4>:<port>            # dotted-quad + decimal port; the
//!                                   #   peer is picked by longest-
//!                                   #   prefix-match over the peer
//!                                   #   table's `allowed_ips`
//! ```
//!
//! Anything that does not parse (bad prefix, bad key, non-IPv4
//! target, missing port) returns `None` from
//! [`TransportProvider::dial`] so the registry falls through.
//!
//! A `wireguard://<valid pk>` for a pubkey we do not know surfaces as
//! `NetworkError::Transport("wireguard: unknown peer <pubkey>")`.
//! A `wg-udp://<ip>:<port>` whose target no peer covers surfaces as
//! `NetworkError::Transport("wg-udp: no peer covers target IP <ip>")`.
//! A `wg-udp://…` on a provider that never set a `local_ip` surfaces
//! as `NetworkError::Transport("wg-udp: provider has no local_ip
//! configured")` — the registry short-circuits in each case.
//!
//! # Framing — byte-stream over an IP-packet substrate
//!
//! WireGuard is packet-oriented: `boringtun::noise::Tunn` exposes
//! `encapsulate(payload, dst)` / `decapsulate(src_addr, datagram, dst)`,
//! and the decapsulator validates that every decrypted payload parses
//! as an IPv4 or IPv6 packet.
//!
//! The runtime-side [`Connection`] trait is byte-stream shaped
//! (`send(&[u8]) -> Result<()>` / `recv() -> Result<Vec<u8>>`), so we
//! bridge the two with an inner framing layer. `MAX_PAYLOAD_BYTES` is
//! 1400 for both schemes; anything larger errors as
//! `NetworkError::Transport("wireguard: payload N bytes exceeds
//! single-datagram cap")`.
//!
//! ## `wireguard://` framing (S6, wasmos-internal only)
//!
//! Each `Connection::send(bytes)` synthesises a minimal 20-byte IPv4
//! header covering exactly `bytes.len() + 20` total bytes, with
//! src/dst = `0.0.0.0`, TTL = 64, protocol =
//! [`WASMOS_BYTESTREAM_IP_PROTOCOL`] (99, an IANA-reserved private-
//! use number), and a zero checksum (boringtun does not validate
//! IPv4 header checksums). Each `Connection::recv()` strips that
//! 20-byte header.
//!
//! Peers running stock `wg` / `wg-quick` treat these datagrams as
//! IP protocol 99 with src/dst `0.0.0.0` and drop them at the
//! allowed-IPs check. That is deliberate — this shim is
//! wasmos-internal only.
//!
//! ## `wg-udp://` framing (real-IP routing)
//!
//! Each `Connection::send(bytes)` writes:
//!
//! - IPv4 header (20 bytes): version=4, IHL=5, TTL=64,
//!   protocol=17 (UDP), `src=provider.local_ip`,
//!   `dst=target_ip`, real header checksum.
//! - UDP header (8 bytes): `sport=connection-scoped ephemeral port`,
//!   `dport=target_port`, real UDP checksum computed over the
//!   IPv4 pseudo-header + UDP header + payload (RFC 768: a computed
//!   zero is transmitted as `0xFFFF`).
//! - Then the caller's byte payload.
//!
//! Each `Connection::recv()` parses the decapsulated IPv4+UDP,
//! verifies `src=target_ip`, `sport=target_port`, `dst=local_ip`,
//! `dport=our_ephemeral`, strips the 28-byte header, and returns
//! the UDP payload. Datagrams that don't match the connection's
//! (src, sport, dst, dport) 4-tuple are silently dropped and the
//! recv loop keeps waiting.
//!
//! [`Connection`]: wasmos_runtime::host_network::Connection

#![warn(missing_docs)]
#![warn(clippy::pedantic)]
#![forbid(unsafe_code)]
#![allow(clippy::module_name_repetitions)]
#![allow(clippy::doc_markdown)]

use std::{
    cmp::Ordering as CmpOrdering,
    collections::HashMap,
    fmt,
    future::Future,
    net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4},
    pin::Pin,
    sync::{
        atomic::{AtomicU32, Ordering},
        Arc, RwLock,
    },
    time::Duration,
};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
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

/// URI scheme for the wasmos-internal shim — `wireguard`. Every
/// identity handed to [`TransportProvider::dial`] that does not start
/// with `wireguard://` or `wg-udp://` is declined so the registry can
/// fall through to the next provider.
pub const WIREGUARD_URI_SCHEME: &str = "wireguard";

/// Full `"wireguard://"` marker string — the [`WIREGUARD_URI_SCHEME`]
/// plus the URI's authority separator. Callers embedding this in a
/// formatted identity can use this constant so a rename cascades in
/// one place.
pub const WIREGUARD_URI_SCHEME_WITH_SLASHES: &str = "wireguard://";

/// URI scheme for real-IP routing over the same WireGuard tunnel —
/// `wg-udp`. Identities of shape `wg-udp://<ipv4>:<port>` cause the
/// provider to wrap the guest payload in a real IPv4+UDP header and
/// route to a peer whose `allowed_ips` cover the target IP
/// (longest-prefix wins).
pub const WG_UDP_URI_SCHEME: &str = "wg-udp";

/// Full `"wg-udp://"` marker string — the [`WG_UDP_URI_SCHEME`] plus
/// the URI's authority separator.
pub const WG_UDP_URI_SCHEME_WITH_SLASHES: &str = "wg-udp://";

/// IP protocol number injected into the synthetic IPv4 header wrapping
/// each `wireguard://`-mode `Connection::send(bytes)`. Value **99** is
/// IANA-reserved for "any private encryption scheme" — a natural fit
/// for a wasmos-internal byte-stream substrate that peers OUTSIDE this
/// provider are not expected to parse.
pub const WASMOS_BYTESTREAM_IP_PROTOCOL: u8 = 99;

/// IANA IP protocol number for UDP — used in the `wg-udp://` mode's
/// real IPv4 header and in the UDP pseudo-header checksum.
const IP_PROTO_UDP: u8 = 17;

/// IPv4 header size in bytes, no options — both framing modes emit a
/// fixed 20-byte header (IHL=5).
const IPV4_HEADER_LEN: usize = 20;

/// UDP header size in bytes — always 8 (sport + dport + length +
/// checksum, each u16 big-endian).
const UDP_HEADER_LEN: usize = 8;

/// Maximum single-datagram payload boringtun will encapsulate. WG's
/// data-packet overhead is 32 bytes; leaving 1400 bytes for the
/// payload keeps us clear of any 1500-byte-MTU path without discovery.
/// Applies to both framing modes — the wrapper header (20 or 28 bytes)
/// is on top.
const MAX_PAYLOAD_BYTES: usize = 1400;

/// Ciphertext buffer size for one WG datagram — payload + wrapper
/// header + WG's 32-byte data-packet overhead + a generous safety
/// margin. Handshake init (148B) and response (92B) both fit trivially.
const CIPHERTEXT_BUF_BYTES: usize = 4096;

/// Wall-clock timeout for the initial WG handshake — a peer that
/// does not respond within this window is treated as unreachable.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

/// Bottom of the ephemeral-port range the `wg-udp://` scheme draws its
/// per-connection source ports from. Matches the IANA suggested
/// ephemeral range (49152 -- 65535).
const EPHEMERAL_PORT_BASE: u32 = 49152;

/// Size of the ephemeral-port range (49152 -- 65535, inclusive).
const EPHEMERAL_PORT_RANGE: u32 = 65535 - EPHEMERAL_PORT_BASE + 1;

/// An IPv4 CIDR block — `<addr>/<prefix_len>`. Used inside
/// [`WireguardPeer::allowed_ips`] to describe which target IPs a peer
/// is authoritative for under the `wg-udp://` cryptokey-routing rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ipv4Cidr {
    /// Base address of the block. Bits below `prefix_len` are ignored
    /// (a `10.42.1.1/16` is treated identically to `10.42.0.0/16`).
    pub addr: Ipv4Addr,
    /// Number of leading bits that must match. `0..=32`; values `> 32`
    /// are rejected by [`Ipv4Cidr::contains`] (returns `false`).
    pub prefix_len: u8,
}

impl Ipv4Cidr {
    /// `true` iff `ip` lies inside this block. `/0` covers everything;
    /// `/32` requires an exact match; any `prefix_len > 32` returns
    /// `false`.
    #[must_use]
    pub fn contains(&self, ip: Ipv4Addr) -> bool {
        if self.prefix_len == 0 {
            return true;
        }
        if self.prefix_len > 32 {
            return false;
        }
        let mask: u32 = u32::MAX << (32 - self.prefix_len);
        (u32::from(self.addr) & mask) == (u32::from(ip) & mask)
    }

    /// `true` iff `ip` is an IPv4 address that lies inside this block.
    /// IPv6 addresses always return `false` — [`Ipv4Cidr`] does not
    /// participate in IPv6 routing.
    #[must_use]
    pub fn contains_ip(&self, ip: IpAddr) -> bool {
        match ip {
            IpAddr::V4(v4) => self.contains(v4),
            IpAddr::V6(_) => false,
        }
    }
}

/// Ordered by `prefix_len` **descending** so a `BTreeSet<Ipv4Cidr>`
/// (or any sort) yields the most-specific block first — the
/// longest-prefix-match walk order. Ties are broken by ascending
/// `addr` for determinism.
impl Ord for Ipv4Cidr {
    fn cmp(&self, other: &Self) -> CmpOrdering {
        other
            .prefix_len
            .cmp(&self.prefix_len)
            .then_with(|| self.addr.cmp(&other.addr))
    }
}

impl PartialOrd for Ipv4Cidr {
    fn partial_cmp(&self, other: &Self) -> Option<CmpOrdering> {
        Some(self.cmp(other))
    }
}

/// Parsed dial target — the URI-scheme dispatch [`parse_dial_target`]
/// produces from a cap-string.
#[derive(Debug, Clone)]
pub enum DialTarget {
    /// `wireguard://<base64-pubkey>` — wasmos-internal shim. Carries
    /// the peer's static x25519 public key.
    Internal(x25519::PublicKey),
    /// `wg-udp://<ipv4>:<port>` — real-IP routing. Carries the target
    /// IPv4 address and UDP port the guest wants to reach.
    UdpFlow {
        /// Destination IPv4 address inside the tunnel — used to pick
        /// a peer (longest-prefix over `allowed_ips`) and as the
        /// `dst` field of the synthesised IPv4 header.
        target_ip: Ipv4Addr,
        /// Destination UDP port — used as `dport` in the synthesised
        /// UDP header.
        target_port: u16,
    },
}

/// Dispatch a cap-string to a [`DialTarget`]. Returns `None` for any
/// scheme this provider does not claim, or any malformed argument
/// (bad base64, non-IPv4 target, missing port, etc.).
#[must_use]
pub fn parse_dial_target(peer: &str) -> Option<DialTarget> {
    if let Some(stripped) = peer.strip_prefix(WIREGUARD_URI_SCHEME_WITH_SLASHES) {
        let head = stripped.split('/').next().unwrap_or("");
        return parse_base64_pubkey(head).map(DialTarget::Internal);
    }
    if let Some(stripped) = peer.strip_prefix(WG_UDP_URI_SCHEME_WITH_SLASHES) {
        let head = stripped.split('/').next().unwrap_or("");
        let sock: SocketAddrV4 = head.parse().ok()?;
        return Some(DialTarget::UdpFlow {
            target_ip: *sock.ip(),
            target_port: sock.port(),
        });
    }
    None
}

/// A single peer registered on a [`WireguardTransportProvider`].
///
/// `allowed_ips` is the WireGuard cryptokey-routing table for the
/// peer — the `wg-udp://` scheme picks the peer whose `allowed_ips`
/// contain the target IP using longest-prefix-match. The
/// `wireguard://` scheme ignores this field (peer lookup is by
/// pubkey).
#[derive(Debug, Clone)]
pub struct WireguardPeer {
    /// Peer's static x25519 public key. Base64-encoded via
    /// [`base64_pubkey`], it becomes the `<opaque>` suffix of the
    /// `wireguard://` cap-string identity.
    pub public_key: x25519::PublicKey,
    /// Peer's current outer UDP endpoint. Roaming (a peer whose
    /// endpoint changes) is not handled at S6 — a follow-up slice
    /// wires that in.
    pub endpoint: SocketAddr,
    /// IPv4 CIDR blocks this peer is authoritative for under the
    /// `wg-udp://` cryptokey-routing rule. Empty means the peer
    /// cannot be reached by IP address (only by pubkey via the
    /// `wireguard://` shim).
    pub allowed_ips: Vec<Ipv4Cidr>,
}

/// Base64-encode a peer's x25519 public key into the form used inside
/// the cap-string identity (`wireguard://<base64-pubkey>`).
#[must_use]
pub fn base64_pubkey(pk: &x25519::PublicKey) -> String {
    URL_SAFE_NO_PAD.encode(pk.as_bytes())
}

/// Parse a base64-encoded x25519 public key (the `<opaque>` suffix of
/// the cap-string identity). Returns `None` on any decode error or
/// wrong key length.
#[must_use]
pub fn parse_base64_pubkey(s: &str) -> Option<x25519::PublicKey> {
    let bytes = URL_SAFE_NO_PAD.decode(s).ok()?;
    let arr: [u8; 32] = bytes.try_into().ok()?;
    Some(x25519::PublicKey::from(arr))
}

/// boringtun-backed [`TransportProvider`]. Owns the local static
/// private key + a table of known peers and implements
/// [`wasmos_runtime::host_network::TransportProvider`].
///
/// A provider that only serves `wireguard://` need not set
/// `local_ip`; it defaults to [`Ipv4Addr::UNSPECIFIED`]. A provider
/// that wants to serve `wg-udp://` MUST call
/// [`WireguardTransportProvider::with_local_ip`] at build time — a
/// `wg-udp://…` dial on a provider whose `local_ip` is unspecified
/// errors early.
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
    /// Per-provider ephemeral port allocator — modulo-mapped into
    /// `EPHEMERAL_PORT_BASE..=u16::MAX` for the `wg-udp://` scheme.
    next_udp_port: AtomicU32,
    /// `src` field of the IPv4 header the `wg-udp://` scheme
    /// synthesises. `Ipv4Addr::UNSPECIFIED` means "not configured" —
    /// see [`WireguardTransportProvider::with_local_ip`].
    local_ip: Ipv4Addr,
}

impl fmt::Debug for WireguardTransportProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WireguardTransportProvider")
            .field("static_public", &base64_pubkey(&self.static_public))
            .field("peer_count", &self.peers.read().expect("poisoned").len())
            .field("local_ip", &self.local_ip)
            .finish()
    }
}

impl WireguardTransportProvider {
    /// Build a provider around a caller-supplied static private key.
    /// Preferred entry point — the embedder is responsible for the
    /// key's lifetime (persisted secret, HSM, or fresh per-process).
    ///
    /// `local_ip` defaults to [`Ipv4Addr::UNSPECIFIED`]; call
    /// [`WireguardTransportProvider::with_local_ip`] if the provider
    /// will serve `wg-udp://` dials.
    #[must_use]
    pub fn new(static_private: x25519::StaticSecret) -> Self {
        let static_public = x25519::PublicKey::from(&static_private);
        Self {
            static_private: Arc::new(static_private),
            static_public,
            peers: RwLock::new(HashMap::new()),
            next_index: AtomicU32::new(1),
            next_udp_port: AtomicU32::new(0),
            local_ip: Ipv4Addr::UNSPECIFIED,
        }
    }

    /// Consuming builder: set the `local_ip` a `wg-udp://` dial will
    /// use as the `src` field of its synthesised IPv4 header. Returns
    /// the provider so the call can chain onto
    /// [`WireguardTransportProvider::new`].
    #[must_use]
    pub fn with_local_ip(mut self, local_ip: Ipv4Addr) -> Self {
        self.local_ip = local_ip;
        self
    }

    /// Local static public key. Downstream embedders publish this so
    /// remote peers can dial back with `wireguard://<base64-pubkey>`.
    #[must_use]
    pub fn static_public(&self) -> x25519::PublicKey {
        self.static_public
    }

    /// The `local_ip` this provider stamps into `wg-udp://` outgoing
    /// datagrams. `Ipv4Addr::UNSPECIFIED` means unconfigured.
    #[must_use]
    pub fn local_ip(&self) -> Ipv4Addr {
        self.local_ip
    }

    /// Canonical `wireguard://` cap-string identity for this provider
    /// — the value a remote peer would use as the `peer` argument to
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

    /// Parse a `wireguard://` cap-string as an x25519 public key, or
    /// return `None` if this provider does not claim the identity.
    /// Public so downstream tests can assert on the parse behaviour
    /// without going through [`TransportProvider::dial`].
    #[must_use]
    pub fn parse_identity(peer: &str) -> Option<x25519::PublicKey> {
        let stripped = peer.strip_prefix(WIREGUARD_URI_SCHEME_WITH_SLASHES)?;
        let head = stripped.split('/').next().unwrap_or("");
        parse_base64_pubkey(head)
    }

    /// Pick the peer whose `allowed_ips` covers `target_ip` under
    /// longest-prefix-match. Ties (two peers each with a CIDR of the
    /// same prefix length matching the target) are broken by iteration
    /// order over the peer table; because that order is unspecified,
    /// callers must not depend on it. Returns `None` when no
    /// registered peer covers the target.
    #[must_use]
    pub fn find_peer_for_udp_target(&self, target_ip: Ipv4Addr) -> Option<WireguardPeer> {
        let peers = self.peers.read().expect("poisoned");
        let mut best: Option<(u8, WireguardPeer)> = None;
        for peer in peers.values() {
            for cidr in &peer.allowed_ips {
                if cidr.contains(target_ip) {
                    let candidate_pl = cidr.prefix_len;
                    if best.as_ref().is_none_or(|(pl, _)| candidate_pl > *pl) {
                        best = Some((candidate_pl, peer.clone()));
                    }
                }
            }
        }
        best.map(|(_, p)| p)
    }

    /// Draw the next per-connection source port from the ephemeral
    /// range. Two concurrent dials get different ports (modulo the
    /// range wraparound).
    #[allow(clippy::cast_possible_truncation)]
    fn next_local_udp_port(&self) -> u16 {
        let n = self.next_udp_port.fetch_add(1, Ordering::Relaxed);
        (EPHEMERAL_PORT_BASE + (n % EPHEMERAL_PORT_RANGE)) as u16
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
            let target = parse_dial_target(peer)?;
            match target {
                DialTarget::Internal(peer_pubkey) => {
                    // Look up the peer's endpoint. A well-formed
                    // identity we don't recognize is CLAIMED
                    // (`Some(Err(...))`) so the registry short-
                    // circuits rather than falling through — the
                    // operator asked for a WG dial to a specific
                    // pubkey, and no other provider is going to
                    // satisfy that.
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
                    let result = WireguardConnection::dial_internal(
                        (*self.static_private).clone(),
                        peer_cfg,
                        index,
                    )
                    .await
                    .map(|c| Box::new(c) as BoxConnection);
                    Some(result)
                }
                DialTarget::UdpFlow {
                    target_ip,
                    target_port,
                } => {
                    if self.local_ip.is_unspecified() {
                        return Some(Err(NetworkError::Transport(
                            "wg-udp: provider has no local_ip configured".into(),
                        )));
                    }
                    let Some(peer_cfg) = self.find_peer_for_udp_target(target_ip) else {
                        return Some(Err(NetworkError::Transport(format!(
                            "wg-udp: no peer covers target IP {target_ip}"
                        ))));
                    };
                    let index = self.next_index.fetch_add(1, Ordering::Relaxed);
                    let local_port = self.next_local_udp_port();
                    let result = WireguardConnection::dial_udp_flow(
                        (*self.static_private).clone(),
                        peer_cfg,
                        index,
                        self.local_ip,
                        local_port,
                        target_ip,
                        target_port,
                    )
                    .await
                    .map(|c| Box::new(c) as BoxConnection);
                    Some(result)
                }
            }
        })
    }
}

/// Inner state of the `wireguard://` variant of [`WireguardConnection`].
/// See the crate docs' §Framing for the synthetic 20-byte IPv4 header
/// this variant emits and strips.
pub struct InternalConn {
    tunn: Mutex<Tunn>,
    socket: Arc<UdpSocket>,
    peer_endpoint: SocketAddr,
}

/// Inner state of the `wg-udp://` variant of [`WireguardConnection`].
/// Owns the same boringtun tunnel + outer UDP socket as
/// [`InternalConn`], plus the (local_ip, local_port, target_ip,
/// target_port) 4-tuple that identifies the inner UDP flow.
pub struct UdpFlowConn {
    tunn: Mutex<Tunn>,
    socket: Arc<UdpSocket>,
    peer_endpoint: SocketAddr,
    local_ip: Ipv4Addr,
    local_port: u16,
    target_ip: Ipv4Addr,
    target_port: u16,
}

/// [`Connection`] impl over a single boringtun tunnel.
///
/// Two variants coexisting on the same underlying tunnel machinery:
///
/// - [`WireguardConnection::Internal`] — wasmos-internal shim with a
///   synthetic 20-byte IPv4 header (protocol 99, src/dst `0.0.0.0`).
/// - [`WireguardConnection::UdpFlow`] — real IPv4+UDP header
///   (protocol 17) with `src`/`dst` set from the provider's
///   `local_ip` and the target address, real checksums, and per-
///   connection ephemeral source port.
///
/// Both variants own the noise state machine ([`Tunn`]) behind a
/// [`tokio::sync::Mutex`] because the [`Connection`] trait's methods
/// take `&self` — the runtime resource-table stores the connection
/// behind a shared reference so a guest calling `send` and `recv`
/// concurrently is well-defined. `Tunn`'s encapsulate/decapsulate
/// methods take `&mut self`; the mutex is the minimum synchronisation
/// needed.
///
/// The outer UDP socket is `Arc<UdpSocket>` so `send_to` and
/// `recv_from` from the same guest concurrent calls do not need a
/// mutex (tokio's `UdpSocket` is `&self`-safe for both operations).
pub enum WireguardConnection {
    /// `wireguard://` variant — see [`InternalConn`].
    Internal(InternalConn),
    /// `wg-udp://` variant — see [`UdpFlowConn`].
    UdpFlow(UdpFlowConn),
}

impl WireguardConnection {
    /// Bind a fresh loopback-friendly outer UDP socket, create a
    /// `Tunn`, drive the initial WG handshake to completion, and
    /// return the ready-to-use socket + tunnel pair.
    ///
    /// Extracted from the old `WireguardConnection::dial` because both
    /// `wireguard://` and `wg-udp://` variants need identical
    /// handshake wiring — they only differ in inner framing after the
    /// tunnel is up.
    async fn handshake_as_initiator(
        static_private: x25519::StaticSecret,
        peer: &WireguardPeer,
        index: u32,
    ) -> Result<(Tunn, Arc<UdpSocket>), NetworkError> {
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
                continue;
            }
            match tunn.decapsulate(Some(from.ip()), &recv_buf[..n], &mut out_buf) {
                TunnResult::WriteToNetwork(reply) => {
                    socket.send_to(reply, peer.endpoint).await.map_err(|e| {
                        NetworkError::Transport(format!("wireguard: send handshake reply: {e}"))
                    })?;
                    break;
                }
                TunnResult::Done => continue,
                TunnResult::Err(e) => {
                    return Err(NetworkError::Transport(format!(
                        "wireguard: decapsulate handshake: {e:?}"
                    )));
                }
                TunnResult::WriteToTunnelV4(..) | TunnResult::WriteToTunnelV6(..) => {
                    return Err(NetworkError::Transport(
                        "wireguard: unexpected data packet during handshake".into(),
                    ));
                }
            }
        }

        Ok((tunn, socket))
    }

    /// Dial the `wireguard://` variant — see the crate docs' §Framing
    /// for what the resulting [`Connection`] wraps around each
    /// `send` / `recv` payload.
    async fn dial_internal(
        static_private: x25519::StaticSecret,
        peer: WireguardPeer,
        index: u32,
    ) -> Result<Self, NetworkError> {
        let (tunn, socket) = Self::handshake_as_initiator(static_private, &peer, index).await?;
        Ok(Self::Internal(InternalConn {
            tunn: Mutex::new(tunn),
            socket,
            peer_endpoint: peer.endpoint,
        }))
    }

    /// Dial the `wg-udp://` variant. Wraps the payload in a real
    /// IPv4+UDP header per the crate docs' §Framing.
    #[allow(clippy::too_many_arguments)]
    async fn dial_udp_flow(
        static_private: x25519::StaticSecret,
        peer: WireguardPeer,
        index: u32,
        local_ip: Ipv4Addr,
        local_port: u16,
        target_ip: Ipv4Addr,
        target_port: u16,
    ) -> Result<Self, NetworkError> {
        let (tunn, socket) = Self::handshake_as_initiator(static_private, &peer, index).await?;
        Ok(Self::UdpFlow(UdpFlowConn {
            tunn: Mutex::new(tunn),
            socket,
            peer_endpoint: peer.endpoint,
            local_ip,
            local_port,
            target_ip,
            target_port,
        }))
    }

    /// Local UDP endpoint the outer WG socket is bound to. Exposed so
    /// the smoke test can seed the peer table with a matching
    /// endpoint after `dial` binds a fresh ephemeral port.
    ///
    /// # Errors
    /// Surfaces `io::Error` from the underlying `local_addr` call.
    pub fn local_addr(&self) -> std::io::Result<SocketAddr> {
        match self {
            WireguardConnection::Internal(c) => c.socket.local_addr(),
            WireguardConnection::UdpFlow(c) => c.socket.local_addr(),
        }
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
            match self {
                WireguardConnection::Internal(c) => c.send_impl(data).await,
                WireguardConnection::UdpFlow(c) => c.send_impl(data).await,
            }
        })
    }

    fn recv<'a>(
        &'a self,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, NetworkError>> + Send + 'a>> {
        Box::pin(async move {
            match self {
                WireguardConnection::Internal(c) => c.recv_impl().await,
                WireguardConnection::UdpFlow(c) => c.recv_impl().await,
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

impl InternalConn {
    async fn send_impl(&self, data: &[u8]) -> Result<(), NetworkError> {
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
    }

    async fn recv_impl(&self) -> Result<Vec<u8>, NetworkError> {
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
                TunnResult::WriteToTunnelV4(payload, _)
                | TunnResult::WriteToTunnelV6(payload, _) => {
                    if payload.len() < IPV4_HEADER_LEN {
                        return Err(NetworkError::Transport(
                            "wireguard: decapsulated packet shorter than IPv4 header".into(),
                        ));
                    }
                    return Ok(payload[IPV4_HEADER_LEN..].to_vec());
                }
                TunnResult::WriteToNetwork(reply) => {
                    let reply_bytes = reply.to_vec();
                    drop(tunn);
                    self.socket
                        .send_to(&reply_bytes, self.peer_endpoint)
                        .await
                        .map_err(|e| {
                            NetworkError::Transport(format!("wireguard: send reply: {e}"))
                        })?;
                    continue;
                }
                TunnResult::Done => continue,
                TunnResult::Err(e) => {
                    return Err(NetworkError::Transport(format!(
                        "wireguard: decapsulate: {e:?}"
                    )));
                }
            }
        }
    }
}

impl UdpFlowConn {
    async fn send_impl(&self, data: &[u8]) -> Result<(), NetworkError> {
        let frame_len = IPV4_HEADER_LEN + UDP_HEADER_LEN + data.len();
        let mut framed = vec![0u8; frame_len];
        write_udp_over_ipv4(
            &mut framed,
            self.local_ip,
            self.target_ip,
            self.local_port,
            self.target_port,
            data,
        );

        let mut ciphertext = vec![0u8; CIPHERTEXT_BUF_BYTES];
        let outgoing = {
            let mut tunn = self.tunn.lock().await;
            match tunn.encapsulate(&framed, &mut ciphertext) {
                TunnResult::WriteToNetwork(bytes) => bytes.len(),
                TunnResult::Done => 0,
                TunnResult::Err(e) => {
                    return Err(NetworkError::Transport(format!(
                        "wg-udp: encapsulate: {e:?}"
                    )));
                }
                other => {
                    return Err(NetworkError::Transport(format!(
                        "wg-udp: unexpected encapsulate result: {other:?}"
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
            .map_err(|e| NetworkError::Transport(format!("wg-udp: send: {e}")))?;
        Ok(())
    }

    async fn recv_impl(&self) -> Result<Vec<u8>, NetworkError> {
        let mut recv_buf = vec![0u8; CIPHERTEXT_BUF_BYTES];
        let mut out_buf = vec![0u8; CIPHERTEXT_BUF_BYTES];
        loop {
            let (n, from) = self
                .socket
                .recv_from(&mut recv_buf)
                .await
                .map_err(|e| NetworkError::Transport(format!("wg-udp: recv: {e}")))?;
            if from != self.peer_endpoint {
                continue;
            }
            let mut tunn = self.tunn.lock().await;
            match tunn.decapsulate(Some(from.ip()), &recv_buf[..n], &mut out_buf) {
                TunnResult::WriteToTunnelV4(payload, _)
                | TunnResult::WriteToTunnelV6(payload, _) => {
                    let Some((src, dst, sport, dport, udp_payload)) =
                        parse_udp_over_ipv4(payload)
                    else {
                        // Non-UDP-over-IPv4 or malformed — drop and
                        // keep waiting. The peer may have injected an
                        // ICMP echo or an IPv6 packet we do not care
                        // about.
                        continue;
                    };
                    if src != self.target_ip
                        || dst != self.local_ip
                        || sport != self.target_port
                        || dport != self.local_port
                    {
                        // 4-tuple mismatch — packet is for a different
                        // flow riding the same tunnel.
                        continue;
                    }
                    return Ok(udp_payload.to_vec());
                }
                TunnResult::WriteToNetwork(reply) => {
                    let reply_bytes = reply.to_vec();
                    drop(tunn);
                    self.socket
                        .send_to(&reply_bytes, self.peer_endpoint)
                        .await
                        .map_err(|e| {
                            NetworkError::Transport(format!("wg-udp: send reply: {e}"))
                        })?;
                    continue;
                }
                TunnResult::Done => continue,
                TunnResult::Err(e) => {
                    return Err(NetworkError::Transport(format!(
                        "wg-udp: decapsulate: {e:?}"
                    )));
                }
            }
        }
    }
}

/// Write a minimal IPv4 header covering `payload_len` bytes of
/// payload into `dst`. Assumes `dst.len() >= 20`. Used by the
/// `wireguard://` variant only.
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
///   in `validate_decapsulated_packet` (see the crate docs' §Framing).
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

/// Write a real IPv4 + UDP header (with valid checksums) plus the
/// `payload` bytes into `dst`. Assumes
/// `dst.len() >= 20 + 8 + payload.len()`. Used by the `wg-udp://`
/// variant.
fn write_udp_over_ipv4(
    dst: &mut [u8],
    src_ip: Ipv4Addr,
    dst_ip: Ipv4Addr,
    sport: u16,
    dport: u16,
    payload: &[u8],
) {
    debug_assert!(dst.len() >= IPV4_HEADER_LEN + UDP_HEADER_LEN + payload.len());
    let total_len = u16::try_from(IPV4_HEADER_LEN + UDP_HEADER_LEN + payload.len())
        .expect("caller enforces MAX_PAYLOAD_BYTES");
    let udp_len = u16::try_from(UDP_HEADER_LEN + payload.len())
        .expect("caller enforces MAX_PAYLOAD_BYTES");

    // IPv4 header — leave checksum at 0 while we accumulate.
    dst[0] = 0x45; // Version=4, IHL=5
    dst[1] = 0; // TOS
    dst[2..4].copy_from_slice(&total_len.to_be_bytes());
    dst[4..6].copy_from_slice(&0u16.to_be_bytes());
    dst[6..8].copy_from_slice(&0u16.to_be_bytes());
    dst[8] = 64; // TTL
    dst[9] = IP_PROTO_UDP;
    dst[10..12].copy_from_slice(&0u16.to_be_bytes());
    dst[12..16].copy_from_slice(&src_ip.octets());
    dst[16..20].copy_from_slice(&dst_ip.octets());

    // IPv4 header checksum — 16-bit ones-complement sum over the
    // 20-byte header.
    let ip_sum = checksum_accumulate(&dst[..IPV4_HEADER_LEN], 0);
    let ip_checksum = checksum_finalize(ip_sum);
    dst[10..12].copy_from_slice(&ip_checksum.to_be_bytes());

    // UDP header — checksum stays 0 while we accumulate.
    dst[20..22].copy_from_slice(&sport.to_be_bytes());
    dst[22..24].copy_from_slice(&dport.to_be_bytes());
    dst[24..26].copy_from_slice(&udp_len.to_be_bytes());
    dst[26..28].copy_from_slice(&0u16.to_be_bytes());

    // Payload.
    let body_end = IPV4_HEADER_LEN + UDP_HEADER_LEN + payload.len();
    dst[IPV4_HEADER_LEN + UDP_HEADER_LEN..body_end].copy_from_slice(payload);

    // UDP checksum — pseudo-header + UDP header + payload, RFC 768.
    let mut pseudo = [0u8; 12];
    pseudo[0..4].copy_from_slice(&src_ip.octets());
    pseudo[4..8].copy_from_slice(&dst_ip.octets());
    pseudo[8] = 0;
    pseudo[9] = IP_PROTO_UDP;
    pseudo[10..12].copy_from_slice(&udp_len.to_be_bytes());

    let mut udp_sum = checksum_accumulate(&pseudo, 0);
    udp_sum = checksum_accumulate(&dst[IPV4_HEADER_LEN..body_end], udp_sum);
    let mut udp_checksum = checksum_finalize(udp_sum);
    if udp_checksum == 0 {
        // RFC 768 — a computed zero is transmitted as 0xFFFF (the
        // reserved encoding "no checksum" is not what we want; a
        // zero cannot be told apart from "checksum was 0xFFFF and
        // wraps to zero when ones-complemented").
        udp_checksum = 0xFFFF;
    }
    dst[26..28].copy_from_slice(&udp_checksum.to_be_bytes());
}

/// Parse `bytes` as an IPv4+UDP datagram. Returns
/// `(src_ip, dst_ip, sport, dport, payload)` on success, or `None` if
/// the packet is not IPv4+UDP or is truncated.
fn parse_udp_over_ipv4(bytes: &[u8]) -> Option<(Ipv4Addr, Ipv4Addr, u16, u16, &[u8])> {
    if bytes.len() < IPV4_HEADER_LEN + UDP_HEADER_LEN {
        return None;
    }
    if bytes[0] >> 4 != 4 {
        return None;
    }
    let ihl_words = (bytes[0] & 0x0F) as usize;
    let ihl = ihl_words * 4;
    if ihl < IPV4_HEADER_LEN {
        return None;
    }
    if bytes[9] != IP_PROTO_UDP {
        return None;
    }
    let total_len = u16::from_be_bytes([bytes[2], bytes[3]]) as usize;
    if total_len > bytes.len() || total_len < ihl + UDP_HEADER_LEN {
        return None;
    }
    let src_ip = Ipv4Addr::from([bytes[12], bytes[13], bytes[14], bytes[15]]);
    let dst_ip = Ipv4Addr::from([bytes[16], bytes[17], bytes[18], bytes[19]]);

    let udp = &bytes[ihl..total_len];
    if udp.len() < UDP_HEADER_LEN {
        return None;
    }
    let sport = u16::from_be_bytes([udp[0], udp[1]]);
    let dport = u16::from_be_bytes([udp[2], udp[3]]);
    let udp_len = u16::from_be_bytes([udp[4], udp[5]]) as usize;
    if udp_len < UDP_HEADER_LEN || udp_len > udp.len() {
        return None;
    }
    Some((src_ip, dst_ip, sport, dport, &udp[UDP_HEADER_LEN..udp_len]))
}

/// Accumulate a 16-bit ones-complement sum over `bytes` on top of an
/// existing `init` sum (starts at 0 for the first slice). Odd-length
/// slices treat the trailing byte as the high half of a zero-padded
/// 16-bit word.
fn checksum_accumulate(bytes: &[u8], init: u32) -> u32 {
    let mut sum = init;
    let mut i = 0;
    while i + 1 < bytes.len() {
        sum += u32::from(u16::from_be_bytes([bytes[i], bytes[i + 1]]));
        i += 2;
    }
    if i < bytes.len() {
        sum += u32::from(bytes[i]) << 8;
    }
    sum
}

/// Fold carry bits back into the low 16 bits and one's-complement the
/// result — final step of an internet checksum.
#[allow(clippy::cast_possible_truncation)]
fn checksum_finalize(mut sum: u32) -> u16 {
    while sum >> 16 != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    !(sum as u16)
}

#[cfg(test)]
#[allow(
    clippy::useless_vec,
    clippy::similar_names,
    clippy::cast_possible_truncation,
    clippy::match_wildcard_for_single_variants,
    clippy::unnecessary_wraps,
    clippy::unreadable_literal
)]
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

    // ---------- Ipv4Cidr ----------

    #[test]
    fn cidr_contains_hit() {
        let cidr = Ipv4Cidr {
            addr: Ipv4Addr::new(10, 0, 0, 0),
            prefix_len: 8,
        };
        assert!(cidr.contains(Ipv4Addr::new(10, 1, 2, 3)));
        assert!(cidr.contains(Ipv4Addr::new(10, 255, 255, 255)));
    }

    #[test]
    fn cidr_contains_miss() {
        let cidr = Ipv4Cidr {
            addr: Ipv4Addr::new(10, 0, 0, 0),
            prefix_len: 8,
        };
        assert!(!cidr.contains(Ipv4Addr::new(11, 0, 0, 0)));
        assert!(!cidr.contains(Ipv4Addr::new(192, 168, 1, 1)));
    }

    #[test]
    fn cidr_slash_32_is_exact_match() {
        let cidr = Ipv4Cidr {
            addr: Ipv4Addr::new(10, 0, 0, 1),
            prefix_len: 32,
        };
        assert!(cidr.contains(Ipv4Addr::new(10, 0, 0, 1)));
        assert!(!cidr.contains(Ipv4Addr::new(10, 0, 0, 2)));
        assert!(!cidr.contains(Ipv4Addr::new(10, 0, 0, 0)));
    }

    #[test]
    fn cidr_slash_0_matches_everything() {
        let cidr = Ipv4Cidr {
            addr: Ipv4Addr::UNSPECIFIED,
            prefix_len: 0,
        };
        assert!(cidr.contains(Ipv4Addr::new(0, 0, 0, 0)));
        assert!(cidr.contains(Ipv4Addr::new(1, 2, 3, 4)));
        assert!(cidr.contains(Ipv4Addr::new(255, 255, 255, 255)));
    }

    #[test]
    fn cidr_contains_ip_rejects_v6() {
        let cidr = Ipv4Cidr {
            addr: Ipv4Addr::UNSPECIFIED,
            prefix_len: 0,
        };
        let v6: IpAddr = "::1".parse().unwrap();
        assert!(!cidr.contains_ip(v6));
        // But an IPv4 IpAddr under /0 still matches.
        let v4: IpAddr = "1.2.3.4".parse().unwrap();
        assert!(cidr.contains_ip(v4));
    }

    #[test]
    fn cidr_ord_prefers_longer_prefix() {
        let a = Ipv4Cidr {
            addr: Ipv4Addr::new(10, 0, 0, 0),
            prefix_len: 8,
        };
        let b = Ipv4Cidr {
            addr: Ipv4Addr::new(10, 42, 0, 0),
            prefix_len: 16,
        };
        // b (longer prefix) sorts before a in the descending-prefix
        // ordering used for longest-prefix-match walks.
        let mut v = vec![a, b];
        v.sort();
        assert_eq!(v[0].prefix_len, 16);
        assert_eq!(v[1].prefix_len, 8);
    }

    // ---------- parse_dial_target ----------

    #[test]
    fn parse_dial_target_internal_variant() {
        let pk = x25519::PublicKey::from(&fixed_secret(0x44));
        let uri = format!("wireguard://{}", base64_pubkey(&pk));
        match parse_dial_target(&uri).expect("parsed") {
            DialTarget::Internal(parsed) => {
                assert_eq!(parsed.as_bytes(), pk.as_bytes());
            }
            other => panic!("wrong dial target: {other:?}"),
        }
    }

    #[test]
    fn parse_dial_target_udp_flow_variant() {
        match parse_dial_target("wg-udp://10.0.0.1:8080").expect("parsed") {
            DialTarget::UdpFlow {
                target_ip,
                target_port,
            } => {
                assert_eq!(target_ip, Ipv4Addr::new(10, 0, 0, 1));
                assert_eq!(target_port, 8080);
            }
            other => panic!("wrong dial target: {other:?}"),
        }
    }

    #[test]
    fn parse_dial_target_rejects_non_ip_host() {
        assert!(parse_dial_target("wg-udp://not-an-ip:8080").is_none());
    }

    #[test]
    fn parse_dial_target_rejects_missing_port() {
        assert!(parse_dial_target("wg-udp://10.0.0.1").is_none());
    }

    #[test]
    fn parse_dial_target_rejects_garbage() {
        assert!(parse_dial_target("").is_none());
        assert!(parse_dial_target("garbage").is_none());
        assert!(parse_dial_target("http://example.com").is_none());
        assert!(parse_dial_target("wg-udp://").is_none());
        assert!(parse_dial_target("wireguard://not-a-key").is_none());
    }

    // ---------- Longest-prefix-match on peer lookup ----------

    #[test]
    fn longest_prefix_match_wins_peer_lookup() {
        let provider = WireguardTransportProvider::new(fixed_secret(0x55))
            .with_local_ip(Ipv4Addr::new(192, 168, 1, 1));
        let peer_broad_pk = x25519::PublicKey::from(&fixed_secret(0xAA));
        let peer_specific_pk = x25519::PublicKey::from(&fixed_secret(0xBB));

        provider.add_peer(WireguardPeer {
            public_key: peer_broad_pk,
            endpoint: "127.0.0.1:9998".parse().unwrap(),
            allowed_ips: vec![Ipv4Cidr {
                addr: Ipv4Addr::new(10, 0, 0, 0),
                prefix_len: 8,
            }],
        });
        provider.add_peer(WireguardPeer {
            public_key: peer_specific_pk,
            endpoint: "127.0.0.1:9999".parse().unwrap(),
            allowed_ips: vec![Ipv4Cidr {
                addr: Ipv4Addr::new(10, 42, 0, 0),
                prefix_len: 16,
            }],
        });

        let selected = provider
            .find_peer_for_udp_target(Ipv4Addr::new(10, 42, 1, 1))
            .expect("some peer covers 10.42.1.1");
        assert_eq!(
            selected.public_key.as_bytes(),
            peer_specific_pk.as_bytes(),
            "longest-prefix-match should pick the /16 peer"
        );

        // A target only the /8 covers picks the broader peer.
        let broad_only = provider
            .find_peer_for_udp_target(Ipv4Addr::new(10, 99, 1, 1))
            .expect("some peer covers 10.99.1.1");
        assert_eq!(broad_only.public_key.as_bytes(), peer_broad_pk.as_bytes());

        // A target no peer covers returns None.
        assert!(provider
            .find_peer_for_udp_target(Ipv4Addr::new(192, 168, 42, 1))
            .is_none());
    }

    // ---------- No local_ip on a wg-udp:// dial ----------

    #[tokio::test(flavor = "current_thread")]
    async fn wg_udp_dial_without_local_ip_errors() {
        let provider = WireguardTransportProvider::new(fixed_secret(0x66));
        let result = provider.dial("wg-udp://10.0.0.1:8080", "proto").await;
        let outcome = result.expect("provider claims wg-udp:// scheme");
        match outcome {
            Ok(_) => panic!("dial unexpectedly succeeded without local_ip"),
            Err(NetworkError::Transport(msg)) => {
                assert!(
                    msg.contains("no local_ip configured"),
                    "unexpected error message: {msg}"
                );
            }
            Err(other) => panic!("unexpected error variant: {other:?}"),
        }
    }

    // ---------- UDP+IPv4 framing round-trip ----------

    #[test]
    fn udp_over_ipv4_round_trip_and_checksums_verify() {
        let src_ip = Ipv4Addr::new(10, 0, 0, 1);
        let dst_ip = Ipv4Addr::new(10, 0, 0, 2);
        let sport: u16 = 50123;
        let dport: u16 = 8080;
        let payload: &[u8] = b"hello wg-udp round-trip";

        let mut buf = vec![0u8; IPV4_HEADER_LEN + UDP_HEADER_LEN + payload.len()];
        write_udp_over_ipv4(&mut buf, src_ip, dst_ip, sport, dport, payload);

        let (out_src, out_dst, out_sport, out_dport, out_payload) =
            parse_udp_over_ipv4(&buf).expect("parseable");
        assert_eq!(out_src, src_ip);
        assert_eq!(out_dst, dst_ip);
        assert_eq!(out_sport, sport);
        assert_eq!(out_dport, dport);
        assert_eq!(out_payload, payload);

        // IPv4 header checksum verifies over the produced bytes: a
        // correctly-computed internet checksum makes the recomputed
        // sum-with-the-stored-checksum-included equal to 0.
        let ip_sum = checksum_accumulate(&buf[..IPV4_HEADER_LEN], 0);
        assert_eq!(
            checksum_finalize(ip_sum),
            0,
            "IPv4 header checksum should verify"
        );

        // UDP checksum verifies over the pseudo-header + UDP header +
        // payload with the stored checksum included.
        let udp_len_bytes = (UDP_HEADER_LEN + payload.len()) as u16;
        let mut pseudo = [0u8; 12];
        pseudo[0..4].copy_from_slice(&src_ip.octets());
        pseudo[4..8].copy_from_slice(&dst_ip.octets());
        pseudo[8] = 0;
        pseudo[9] = IP_PROTO_UDP;
        pseudo[10..12].copy_from_slice(&udp_len_bytes.to_be_bytes());
        let mut udp_sum = checksum_accumulate(&pseudo, 0);
        udp_sum = checksum_accumulate(&buf[IPV4_HEADER_LEN..], udp_sum);
        assert_eq!(
            checksum_finalize(udp_sum),
            0,
            "UDP checksum should verify over pseudo-header + UDP + payload"
        );
    }

    #[test]
    fn parse_udp_over_ipv4_rejects_non_udp() {
        // A wireguard:// synthetic header — protocol 99, not 17.
        let mut buf = [0u8; IPV4_HEADER_LEN + 4];
        write_ipv4_header(&mut buf[..IPV4_HEADER_LEN], 4);
        assert!(parse_udp_over_ipv4(&buf).is_none());
    }

    #[test]
    fn parse_udp_over_ipv4_rejects_truncated() {
        assert!(parse_udp_over_ipv4(&[]).is_none());
        assert!(parse_udp_over_ipv4(&[0u8; 20]).is_none()); // no UDP hdr
    }
}
