//! wasmos-transport-wireguard-iroh — ADR-0025 §Rollout S8 WireGuard-
//! over-iroh composition provider for `wasmos:host/network`.
//!
//! Stacks Cloudflare's userspace WireGuard implementation
//! (`boringtun::noise::Tunn`) on top of iroh QUIC 0-RTT unreliable
//! datagrams. Delivers a single-grant-surface layering of two
//! orthogonal enforcement axes:
//!
//! - **iroh's `EndpointId`** (Ed25519 pubkey) gates *who* the guest
//!   can reach. iroh handles NAT traversal via DERP + its own Noise
//!   handshake at the QUIC transport layer.
//! - **WireGuard's cryptokey routing** (peer pubkey → allowed IPs)
//!   gates *what IP ranges* each peer is permitted to carry. Real
//!   IPv4+UDP framing lets stock `wg-quick` peers on the far side
//!   see and route the datagrams normally.
//!
//! Both axes share the ADR-0018 invocation-scope + ADR-0025
//! [`wasmos:host-network/connect`] cap-string grant surface — one
//! grant authorises the outer identity + protocol pair, the
//! provider composes both handshakes.
//!
//! # URI grammar
//!
//! Two coexisting schemes on the same
//! [`WireguardOverIrohTransportProvider`], distinguished by prefix.
//! Both share the outer iroh identity and the WG Noise-IK handshake;
//! only the framing of the guest byte payload differs.
//!
//! ```text
//! wg-over-iroh://<iroh-endpoint-id>[/<allowed-ip-cidr>]
//! wg-over-iroh-udp://<iroh-endpoint-id>/<ipv4>:<port>
//! ```
//!
//! - **`wg-over-iroh://`** — internal-shim byte-stream form. Each
//!   guest `send(bytes)` is wrapped in a synthetic 20-byte IPv4
//!   header (protocol=99 IANA private-use, src/dst=0.0.0.0) so
//!   boringtun's mandatory packet validation passes. Wasmos-internal
//!   only — a stock `wg-quick` peer decapsulating the wire format
//!   would drop the datagrams at the allowed-IPs check. Peer
//!   identity is the outer `<iroh-endpoint-id>`. The optional
//!   `<allowed-ip-cidr>` is validated at parse time; today it is
//!   informational.
//! - **`wg-over-iroh-udp://`** — real IPv4+UDP form. Each guest
//!   `send(bytes)` is wrapped in a real IPv4+UDP packet
//!   (`src=provider.local_ip`, `dst=<ipv4>`, `dport=<port>`,
//!   ephemeral connection-scoped sport, real IPv4 header + UDP-over-
//!   pseudo-header checksums per RFC 768). A stock `wg-quick` peer
//!   accepts and routes these out its TUN device. The provider's
//!   `local_ip` MUST be set via
//!   [`WireguardOverIrohTransportProvider::with_local_ip`]; dial
//!   fails with a clear error otherwise. Cryptokey routing
//!   verification: if the peer's `allowed_ips` is non-empty, the
//!   dial's target IP must fall inside one of them.
//!
//! Both endpoint-id encodings accept iroh's canonical z-base32
//! (52 chars) or the hex / RFC 4648 base32 form
//! [`iroh::EndpointId::from_str`] supports.
//!
//! # Substrate: iroh QUIC datagrams, not streams
//!
//! WireGuard's data-frame counter already handles reorder + replay
//! on an unreliable substrate. Layering WG on iroh's *stream*
//! surface would double-pay for reliability (QUIC retransmits, WG
//! discards late arrivals as anti-replay). This crate uses iroh's
//! datagram half — `noq::Connection::send_datagram(Bytes)` +
//! `read_datagram()` — which matches UDP semantics exactly.
//!
//! # ALPN
//!
//! The provider registers ALPN [`WG_OVER_IROH_ALPN`] on its iroh
//! `Endpoint`. The dialing side passes the same ALPN to
//! `Endpoint::connect`; the accepting side filters incoming
//! `Endpoint::accept()` on ALPN match. Kept a versioned string
//! (`wasmos/wg-over-iroh/1`) so a future breaking change can bump
//! the suffix without ambiguating with the running v1 peers.
//!
//! # Registry ordering
//!
//! First-match-wins by URI scheme prefix (ADR-0025 §Rollout §S8):
//! `iroh://` → [`wasmos-transport-iroh`], `wireguard://` +
//! `wg-udp://` → [`wasmos-transport-wireguard`], `wg-over-iroh://`
//! → this crate. Distinct schemes mean bootstrap ordering only
//! matters when two providers claim the same scheme — which does
//! not happen in the standard registration set.
//!
//! # Landed
//!
//! The full S8 first-landing surface is now in-tree:
//!
//! - Type shells: [`Ipv4Cidr`], [`WireguardOverIrohPeer`],
//!   [`DialTarget`], [`parse_dial_target`].
//! - Provider: [`WireguardOverIrohTransportProvider`] + boringtun
//!   handshake composition ([`dial_wg_session`]) over iroh QUIC
//!   datagrams.
//! - Two `Connection` impls: [`WireguardOverIrohConnection`] for the
//!   internal shim, [`WireguardOverIrohUdpConnection`] for real
//!   IPv4+UDP framing.
//! - Loopback roundtrip smoke test at `tests/roundtrip.rs`
//!   (`#[ignore]`d for CI; run via
//!   `cargo test --test roundtrip -- --ignored`).
//!
//! [`wasmos:host-network/connect`]: https://
//! [`wasmos-transport-iroh`]: https://
//! [`wasmos-transport-wireguard`]: https://

#![warn(missing_docs)]
#![warn(clippy::pedantic)]
#![forbid(unsafe_code)]
#![allow(clippy::module_name_repetitions)]
#![allow(clippy::doc_markdown)]

use std::{
    cmp::Ordering as CmpOrdering,
    net::{IpAddr, Ipv4Addr},
    str::FromStr,
};

use iroh::EndpointId;

/// URI scheme this provider claims — `wg-over-iroh`. Every identity
/// handed to
/// [`wasmos_runtime::host_network::TransportProvider::dial`] that
/// does not start with `wg-over-iroh://` is declined so the
/// registry can fall through to the next provider.
pub const WG_OVER_IROH_URI_SCHEME: &str = "wg-over-iroh";

/// Full `"wg-over-iroh://"` marker string — the scheme plus the URI's
/// authority separator. Callers embedding this in a formatted
/// identity can use this constant so a rename cascades in one place.
pub const WG_OVER_IROH_URI_SCHEME_WITH_SLASHES: &str = "wg-over-iroh://";

/// ALPN registered on the provider's iroh `Endpoint` and passed to
/// `Endpoint::connect` on the dialing side. Versioned so a future
/// breaking change on the wire format can bump the suffix without
/// ambiguating with running v1 peers. Kept a byte slice (not a
/// `&str`) because iroh's `Endpoint::builder().alpns(...)` takes
/// `Vec<Vec<u8>>` — ALPN values are opaque to iroh, and the wire
/// framing (RFC 7301 §3.1) is length-prefixed bytes anyway.
pub const WG_OVER_IROH_ALPN: &[u8] = b"wasmos/wg-over-iroh/1";

/// Sibling URI scheme that carries a real inner IPv4 + UDP target
/// instead of the internal-shim byte-stream framing —
/// `wg-over-iroh-udp://<iroh-endpoint-id>/<ipv4>:<port>`. Frames each
/// send as a real IPv4+UDP datagram (protocol=17, real header +
/// pseudo-header UDP checksums) so a stock `wg-quick` peer on the
/// far side of the tunnel accepts and routes it out its TUN device.
///
/// Distinct URI scheme so the registry's first-match-wins by-scheme
/// dispatch keeps this path separable from
/// [`WG_OVER_IROH_URI_SCHEME`]'s internal shim. Same
/// [`WG_OVER_IROH_ALPN`] on the wire — both variants share the WG
/// Noise-IK handshake + boringtun state machine + iroh QUIC datagram
/// substrate; only the wire framing of the guest byte payload
/// differs.
pub const WG_OVER_IROH_UDP_URI_SCHEME: &str = "wg-over-iroh-udp";

/// Full `"wg-over-iroh-udp://"` marker string — the
/// [`WG_OVER_IROH_UDP_URI_SCHEME`] plus the URI's authority separator.
pub const WG_OVER_IROH_UDP_URI_SCHEME_WITH_SLASHES: &str = "wg-over-iroh-udp://";

/// An IPv4 CIDR block — `<addr>/<prefix_len>`. Used inside
/// [`WireguardOverIrohPeer::allowed_ips`] to describe the inner IP
/// scopes a peer is authoritative for under the WireGuard cryptokey-
/// routing rule. Kept private to this crate's provider (matches the
/// vanilla `wasmos-transport-wireguard::Ipv4Cidr` shape one-for-one so
/// operators reading both cap tables see the same vocabulary — but
/// deliberately not a shared crate-dep so the S8 provider's dep graph
/// stays free of the vanilla WG provider's transitive closure).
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

/// Ordered by `prefix_len` **descending** so a `BTreeSet<Ipv4Cidr>` (or
/// any sort) yields the most-specific block first — the longest-prefix-
/// match walk order. Ties are broken by ascending `addr` for
/// determinism.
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
///
/// Held as an enum with a single variant today so a follow-up slice can
/// grow additional shapes (e.g. `wg-over-iroh://<endpoint>/<ipv4>:<port>`
/// once the real IPv4+UDP framing lands) without breaking the outer
/// API — same discipline the vanilla `wasmos-transport-wireguard::
/// DialTarget` uses.
#[derive(Debug, Clone)]
pub enum DialTarget {
    /// `wg-over-iroh://<endpoint-id>[/<allowed-ip-cidr>]` — internal-
    /// shim byte-stream form. Carries the iroh peer's [`EndpointId`]
    /// and the optional inner CIDR the guest wants to reach through
    /// the tunnel. `inner_cidr` is parsed for validity but not
    /// consulted at dial time in the S8 first landing (see the
    /// crate-root docs for the follow-up split).
    WgOverIroh {
        /// iroh peer to dial. Encoded in cap-strings as its canonical
        /// z-base32 (52 chars); the parser also accepts the hex form
        /// [`EndpointId`]'s `FromStr` supports so operators pasting
        /// output from either encoding do not surprise-fail.
        endpoint_id: EndpointId,
        /// Optional inner IPv4 CIDR the guest wants to reach through
        /// the peer. Reserved for the follow-up real-IP slice — the
        /// S8 landing validates but does not consult it.
        inner_cidr: Option<Ipv4Cidr>,
    },
    /// `wg-over-iroh-udp://<endpoint-id>/<ipv4>:<port>` — real IPv4+UDP
    /// form. Frames each send as a real IPv4+UDP datagram with
    /// `src=provider.local_ip`, `dst=target_ip`,
    /// `dport=target_port`, and an ephemeral connection-scoped source
    /// port; a stock `wg-quick` peer on the far side of the tunnel
    /// accepts and routes it out its TUN device.
    WgOverIrohUdp {
        /// iroh peer to dial (same z-base32 / hex form as
        /// [`Self::WgOverIroh`]).
        endpoint_id: EndpointId,
        /// Real IPv4 destination address the guest wants to reach
        /// on the peer's inner network. Validated at parse time
        /// (rejected: v6, non-numeric); at dial time the provider
        /// verifies the peer's `allowed_ips` covers this address
        /// (skipped if `allowed_ips` is empty).
        target_ip: std::net::Ipv4Addr,
        /// UDP destination port on `target_ip`. `0` is a legal wire-
        /// format value but almost always a caller bug — accepted.
        target_port: u16,
    },
}

/// Dispatch a cap-string to a [`DialTarget`]. Returns `None` for any
/// scheme this provider does not claim (so the registry can fall
/// through to the next provider), or any malformed argument
/// (unrecognised `EndpointId` encoding, unparseable inner CIDR).
///
/// The URI grammar is `wg-over-iroh://<endpoint-id>[/<allowed-ip-cidr>]`.
/// Anything beyond the first two path segments is ignored — reserved
/// for later follow-ups.
#[must_use]
pub fn parse_dial_target(peer: &str) -> Option<DialTarget> {
    // Dispatch on scheme prefix. The UDP-form scheme is a strict
    // extension (adds `-udp`) of the base scheme, so check longest-
    // first to avoid the base-scheme match swallowing UDP URIs.
    if let Some(rest) = peer.strip_prefix(WG_OVER_IROH_UDP_URI_SCHEME_WITH_SLASHES) {
        return parse_udp_form(rest);
    }
    let stripped = peer.strip_prefix(WG_OVER_IROH_URI_SCHEME_WITH_SLASHES)?;
    // Split on the FIRST `/` only — everything after belongs to the
    // optional inner CIDR (which itself contains a `/` between addr
    // and prefix-len). A naive `split('/').nth(1)` would keep only
    // `10.42.0.0` from `<eid>/10.42.0.0/16` and reject the CIDR at
    // parse.
    let (head, rest) = match stripped.split_once('/') {
        Some((h, r)) => (h, Some(r)),
        None => (stripped, None),
    };
    if head.is_empty() {
        return None;
    }
    // iroh's canonical output for an EndpointId is z-base32 (52 chars)
    // via `to_z32`, but the operator may paste the hex / RFC 4648
    // base32 form `FromStr` also accepts. Try z-base32 first (matches
    // the URI grammar's stated shape) and fall back to `FromStr` so
    // pastes from either encoding do not surprise-fail.
    let endpoint_id = EndpointId::from_z32(head)
        .or_else(|_| EndpointId::from_str(head))
        .ok()?;
    let inner_cidr = match rest {
        None | Some("") => None,
        Some(cidr_str) => Some(parse_ipv4_cidr(cidr_str)?),
    };
    Some(DialTarget::WgOverIroh {
        endpoint_id,
        inner_cidr,
    })
}

/// Parse the `<endpoint-id>/<ipv4>:<port>` tail of a
/// `wg-over-iroh-udp://` URI (the leading scheme + `://` are stripped
/// by the caller). Returns `None` on any malformed shape.
fn parse_udp_form(rest: &str) -> Option<DialTarget> {
    // First `/` separates endpoint-id from `<ipv4>:<port>`. If the
    // endpoint-id contained a `/` we'd have a problem, but z-base32
    // uses lower-case alnum + `y` / `n` / `p` / etc. — no `/`.
    let (id_str, target_str) = rest.split_once('/')?;
    if id_str.is_empty() || target_str.is_empty() {
        return None;
    }
    let endpoint_id = EndpointId::from_z32(id_str)
        .or_else(|_| EndpointId::from_str(id_str))
        .ok()?;
    // `<ipv4>:<port>` — last `:` splits so an IPv6-in-brackets form
    // (which we reject anyway) doesn't accidentally over-parse.
    let (ip_str, port_str) = target_str.rsplit_once(':')?;
    let target_ip = std::net::Ipv4Addr::from_str(ip_str).ok()?;
    let target_port: u16 = port_str.parse().ok()?;
    Some(DialTarget::WgOverIrohUdp {
        endpoint_id,
        target_ip,
        target_port,
    })
}

/// Parse an `<addr>/<prefix_len>` string into an [`Ipv4Cidr`]. Returns
/// `None` on any malformed input (missing slash, non-IPv4 addr, non-
/// numeric prefix, `prefix_len > 32`). Bare addresses without a `/`
/// are rejected — the URI grammar always spells the prefix length so
/// the operator does not accidentally over-scope a peer.
fn parse_ipv4_cidr(s: &str) -> Option<Ipv4Cidr> {
    let (addr_str, prefix_str) = s.split_once('/')?;
    let addr = Ipv4Addr::from_str(addr_str).ok()?;
    let prefix_len: u8 = prefix_str.parse().ok()?;
    if prefix_len > 32 {
        return None;
    }
    Some(Ipv4Cidr { addr, prefix_len })
}

/// A single peer registered on a
/// [`WireguardOverIrohTransportProvider`] (arriving in the next
/// commit — the S8 first landing's provider + handshake slice).
///
/// The outer identity gate is `endpoint_id` — the iroh peer this
/// provider dials against. The inner cryptokey-routing gate is
/// `allowed_ips` — the WireGuard rule that constrains which IP scopes
/// the tunnel is permitted to carry once established. The S8 first
/// landing does not consult `allowed_ips` at dial time (the URI's
/// optional inner CIDR is validated but not enforced yet); it lives on
/// the peer struct so the follow-up real-IP slice can wire it in
/// without changing the peer registration surface.
///
/// [`WireguardOverIrohTransportProvider`]: crate
#[derive(Debug, Clone)]
pub struct WireguardOverIrohPeer {
    /// iroh peer identifier. Both the outer QUIC handshake and the
    /// cap-string dial key match on this field.
    pub endpoint_id: EndpointId,
    /// Peer's static WireGuard x25519 public key. Handed to
    /// `boringtun::noise::Tunn::new` on the initiator side; the peer
    /// must have the matching private key.
    pub public_key: boringtun::x25519::PublicKey,
    /// IPv4 CIDR blocks this peer is authoritative for under the
    /// WireGuard cryptokey-routing rule. Empty is permitted — the S8
    /// first landing does not consult this field at dial time.
    pub allowed_ips: Vec<Ipv4Cidr>,
}

// -----------------------------------------------------------------
// Provider + Connection — S8 second slice.
//
// Composes iroh Endpoint::connect (outer QUIC/Noise transport
// handshake + NAT traversal) with boringtun's Noise-IK state machine
// (inner WireGuard cryptokey routing) over iroh QUIC datagrams.
// -----------------------------------------------------------------

use std::{
    collections::HashMap,
    future::Future,
    pin::Pin,
    sync::{
        atomic::{AtomicU32, Ordering},
        Arc, RwLock,
    },
    time::Duration,
};

use boringtun::{
    noise::{Tunn, TunnResult},
    x25519,
};
use bytes::Bytes;
use tokio::{sync::Mutex, time};
use wasmos_transport_trait::{
    BoxConnection, Connection, NetworkError, TransportProvider,
};

/// IP protocol number injected into the S8-first-landing internal-
/// shim IPv4 header wrapping each `Connection::send(bytes)`. `99`
/// is IANA-reserved for "any private encryption scheme" — the same
/// value the vanilla `wasmos-transport-wireguard` internal shim
/// uses so operators reading both cap tables see the same protocol
/// byte on the wire.
pub const WASMOS_BYTESTREAM_IP_PROTOCOL: u8 = 99;

/// IP protocol number for UDP — `17`. Used on the
/// `wg-over-iroh-udp://` path where the boringtun tunnel carries
/// real UDP-inside-IPv4 packets a stock `wg-quick` peer will accept
/// and route out its TUN device.
pub const IP_PROTO_UDP: u8 = 17;

/// UDP header length in bytes — fixed 8 bytes (source port, dest
/// port, length, checksum).
const UDP_HEADER_LEN: usize = 8;

/// Minimum IPv4 header size in bytes — the synthetic header this
/// provider prefixes to every `send` payload for the internal shim.
const IPV4_HEADER_LEN: usize = 20;

/// Maximum single-datagram payload we hand to boringtun. Chosen
/// conservatively: iroh QUIC datagram size is path-MTU-derived and
/// can vary; 1200 keeps us clear of even the QUIC-default 1200-byte
/// safe-MTU minus a small headroom for QUIC framing + boringtun's
/// 32-byte WG data-packet overhead + our 20-byte internal-shim
/// header. Payloads larger than this return `NetworkError::Transport`
/// so the guest can shard. A follow-up slice that queries
/// `Connection::max_datagram_size()` at dial time can raise this
/// dynamically.
const MAX_PAYLOAD_BYTES: usize = 1200;

/// Ciphertext buffer size for one WG datagram — payload + 32-byte
/// WG data-packet overhead + a generous safety margin. Handshake
/// init (148B) and response (92B) both fit trivially.
const CIPHERTEXT_BUF_BYTES: usize = 4096;

/// Wall-clock timeout for the initial WG handshake round-trip
/// (after the outer iroh connection is up). Boringtun's Noise-IK
/// is microseconds of CPU; a full peer's round-trip completes well
/// under a second on both LAN and normal Internet — 5 s is
/// comfortable headroom for one lost datagram.
const WG_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

/// Wall-clock timeout for the outer iroh QUIC connect (before the
/// WG handshake starts). Sized for real-Internet Pkarr / n0-DNS
/// discovery: a freshly-published record can take 10-15 s to
/// propagate to a peer that has no cached routes, plus 1-3 s for
/// QUIC handshake + relay dial. 30 s covers the p99 without
/// forcing operators to disable + reimplement the timeout.
const IROH_CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// boringtun-backed [`TransportProvider`] composed on top of an
/// iroh `Endpoint`. Owns the local static WireGuard private key + a
/// table of known peers (keyed by iroh `EndpointId`) and implements
/// [`wasmos_runtime::host_network::TransportProvider`].
///
/// The provider registers ALPN [`WG_OVER_IROH_ALPN`] on the shared
/// iroh `Endpoint` at construction time — embedders that also register
/// their own ALPNs on the same endpoint should merge the lists at
/// endpoint-build time (iroh's `Endpoint::builder().alpns(...)` takes
/// the full set once).
pub struct WireguardOverIrohTransportProvider {
    /// Shared iroh endpoint the provider dials against. The embedder
    /// owns lifecycle; this provider only reads from it via
    /// `Endpoint::connect`. Concurrent dials on the same endpoint are
    /// safe (iroh's `Endpoint` is `Sync`).
    endpoint: iroh::Endpoint,
    /// Local WireGuard static private key. Handed to `Tunn::new` on
    /// every dial as the initiator identity.
    static_private: Arc<x25519::StaticSecret>,
    /// Cached public form of `static_private` — surfaced through
    /// [`Self::static_public`] for downstream identity publication.
    static_public: x25519::PublicKey,
    /// Peer table: iroh endpoint-id → WG peer record. Behind an
    /// `RwLock` so `add_peer` / `remove_peer` do not block concurrent
    /// dials.
    peers: RwLock<HashMap<iroh::EndpointId, WireguardOverIrohPeer>>,
    /// Monotonic per-dial index handed to `Tunn::new`. WG uses the
    /// low byte of `index << 8` for session ring positioning; per-
    /// provider atomic avoids two concurrent dials colliding on the
    /// same session index.
    next_index: AtomicU32,
    /// Reserved for the follow-up real-IP framing slice. The S8 first
    /// landing does not consult this field; stored so the follow-up
    /// can turn on real IPv4+UDP framing without a public-API bump.
    #[allow(dead_code)]
    local_ip: std::net::Ipv4Addr,
}

impl std::fmt::Debug for WireguardOverIrohTransportProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WireguardOverIrohTransportProvider")
            .field("endpoint_id_z32", &self.endpoint.id().to_z32())
            .field(
                "peer_count",
                &self.peers.read().map(|p| p.len()).unwrap_or(0),
            )
            .finish()
    }
}

impl WireguardOverIrohTransportProvider {
    /// Build a provider around a caller-supplied iroh `Endpoint` and
    /// WG static private key. The embedder is responsible for the key's
    /// lifetime (persisted secret, HSM, or fresh per-process).
    ///
    /// `local_ip` defaults to `Ipv4Addr::UNSPECIFIED`; set via
    /// [`Self::with_local_ip`] once the follow-up real-IP slice wires
    /// the field into the send-path framing.
    #[must_use]
    pub fn new(endpoint: iroh::Endpoint, static_private: x25519::StaticSecret) -> Self {
        let static_public = x25519::PublicKey::from(&static_private);
        Self {
            endpoint,
            static_private: Arc::new(static_private),
            static_public,
            peers: RwLock::new(HashMap::new()),
            next_index: AtomicU32::new(1),
            local_ip: std::net::Ipv4Addr::UNSPECIFIED,
        }
    }

    /// Set the provider's local IPv4 address on the WG tunnel network.
    /// Reserved for the follow-up real-IP framing slice — the S8 first
    /// landing stores but does not consult this field.
    #[must_use]
    pub fn with_local_ip(mut self, local_ip: std::net::Ipv4Addr) -> Self {
        self.local_ip = local_ip;
        self
    }

    /// Local WireGuard static public key. Downstream embedders publish
    /// this so remote peers can name it when configuring their side of
    /// the tunnel (WG's cryptokey routing pairs both peers on their
    /// mutual static publics).
    #[must_use]
    pub fn static_public(&self) -> x25519::PublicKey {
        self.static_public
    }

    /// Canonical cap-string identity for this provider — the value a
    /// remote peer would use as the `peer` argument to
    /// `wasmos:host/network.connect` when dialling this side. Encodes
    /// the local iroh `EndpointId` in canonical z-base32.
    #[must_use]
    pub fn identity(&self) -> String {
        format!(
            "{WG_OVER_IROH_URI_SCHEME_WITH_SLASHES}{}",
            self.endpoint.id().to_z32()
        )
    }

    /// Register (or replace) a peer. Idempotent — a second call with
    /// the same `endpoint_id` overwrites the previous entry, matching
    /// how vanilla WG's `add_peer` handles roaming reconfiguration.
    pub fn add_peer(&self, peer: WireguardOverIrohPeer) {
        if let Ok(mut table) = self.peers.write() {
            table.insert(peer.endpoint_id, peer);
        }
    }

    /// Remove a peer's registration. A subsequent `dial` for that
    /// identity fails with `NetworkError::Transport("wg-over-iroh:
    /// unknown peer ...")`.
    pub fn remove_peer(&self, endpoint_id: &iroh::EndpointId) {
        if let Ok(mut table) = self.peers.write() {
            table.remove(endpoint_id);
        }
    }

    /// Snapshot of currently-registered peer endpoint-ids. Useful for
    /// bootstrap logging and tests. Order is unspecified.
    #[must_use]
    pub fn peer_endpoint_ids(&self) -> Vec<iroh::EndpointId> {
        self.peers
            .read()
            .map(|table| table.keys().copied().collect())
            .unwrap_or_default()
    }

    /// Await ONE incoming WG-over-iroh connection and drive the
    /// WireGuard responder-side Noise-IK handshake to completion.
    ///
    /// The provider's own [`iroh::Endpoint`] is polled via
    /// [`iroh::Endpoint::accept`] — the embedder MUST have registered
    /// [`WG_OVER_IROH_ALPN`] on the endpoint at
    /// `Endpoint::builder().alpns(...)` for incoming dials to route to
    /// this method. The peer's iroh `EndpointId` is resolved off the
    /// accepted connection via [`iroh::endpoint::Connection::remote_id`]
    /// and looked up in [`Self::add_peer`]'s table — so the caller
    /// must have registered the remote before this method sees them.
    ///
    /// Semantics mirror [`TransportProvider::dial`]:
    ///
    /// - `None` — the endpoint's accept queue was closed (embedder is
    ///   shutting down). Callers stop looping.
    /// - `Some(Ok((peer_id, conn)))` — a peer's outer + inner
    ///   handshake both completed; the returned
    ///   [`WireguardOverIrohConnection`] is a full peer of one dialed
    ///   through `dial()`. `peer_id` is the remote's iroh
    ///   `EndpointId`, so the caller can route later `send`s to the
    ///   right per-peer table entry.
    /// - `Some(Err(_))` — an incoming connection arrived but its
    ///   handshake failed (unknown peer, WG state machine error, iroh
    ///   handshake reject, per-conn timeout). The next call resumes
    ///   accepting; a single bad peer does not tear the loop down.
    ///
    /// # Usage — N-peer symmetric mesh
    ///
    /// Wire an accept loop next to the dial half:
    ///
    /// ```ignore
    /// let provider = Arc::new(WireguardOverIrohTransportProvider::new(endpoint, key));
    /// // ... register peers via provider.add_peer(...) ...
    /// let acceptor = provider.clone();
    /// tokio::spawn(async move {
    ///     while let Some(result) = acceptor.accept_next().await {
    ///         match result {
    ///             Ok((peer_id, conn)) => routing_table.insert(peer_id, conn),
    ///             Err(e) => tracing::warn!("wg-over-iroh accept failed: {e}"),
    ///         }
    ///     }
    /// });
    /// // Meanwhile: provider.dial("wg-over-iroh://<other-peer-id>", ...) for peers we initiate to.
    /// ```
    ///
    /// This lifts the responder loop out of the crate's own smoke
    /// test — where it lived only as an `spawn_echo_responder`
    /// closure — so N-peer symmetric consumers (e.g. mesh-style
    /// substrates where every process both dials and accepts) do not
    /// each reimplement the WG responder handshake driving.
    pub async fn accept_next(
        &self,
    ) -> Option<Result<(iroh::EndpointId, WireguardOverIrohConnection), NetworkError>> {
        let incoming = self.endpoint.accept().await?;
        let index = self.next_index.fetch_add(1, Ordering::Relaxed);
        // Materialise the connection so we can extract the remote's
        // EndpointId and look up its WG public key. Errors here
        // become Some(Err(_)) so the caller can log and keep polling.
        let iroh_conn = match incoming.await {
            Ok(c) => c,
            Err(e) => {
                return Some(Err(NetworkError::Transport(format!(
                    "wg-over-iroh: incoming await failed: {e}"
                ))));
            }
        };
        // iroh 1.x `Connection::remote_id` on the fully-established
        // (post-accept, post-await) form returns `EndpointId`
        // directly — the peer's identity was validated by iroh's own
        // Noise handshake before `accept().await` yielded.
        let remote_id = iroh_conn.remote_id();
        let peer_public = {
            let table = match self.peers.read() {
                Ok(t) => t,
                Err(_) => {
                    return Some(Err(NetworkError::Transport(
                        "wg-over-iroh: peer table poisoned".into(),
                    )));
                }
            };
            match table.get(&remote_id) {
                Some(p) => p.public_key,
                None => {
                    return Some(Err(NetworkError::Transport(format!(
                        "wg-over-iroh: incoming from unknown peer {}",
                        remote_id.to_z32()
                    ))));
                }
            }
        };
        match accept_wg_session(
            iroh_conn,
            (*self.static_private).clone(),
            peer_public,
            index,
        )
        .await
        {
            Ok(conn) => Some(Ok((
                remote_id,
                WireguardOverIrohConnection {
                    tunn: Mutex::new(conn.1),
                    iroh_conn: conn.0,
                    target_endpoint: remote_id,
                },
            ))),
            Err(e) => Some(Err(e)),
        }
    }
}

impl TransportProvider for WireguardOverIrohTransportProvider {
    fn name(&self) -> &str {
        WG_OVER_IROH_URI_SCHEME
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
                DialTarget::WgOverIroh { endpoint_id, .. } => {
                    let peer_cfg = {
                        let table = self.peers.read().ok()?;
                        table.get(&endpoint_id).cloned()
                    };
                    let Some(peer_cfg) = peer_cfg else {
                        return Some(Err(NetworkError::Transport(format!(
                            "wg-over-iroh: unknown peer {}",
                            endpoint_id.to_z32()
                        ))));
                    };
                    let index = self.next_index.fetch_add(1, Ordering::Relaxed);
                    let result = WireguardOverIrohConnection::dial(
                        &self.endpoint,
                        (*self.static_private).clone(),
                        peer_cfg,
                        index,
                    )
                    .await
                    .map(|c| Box::new(c) as BoxConnection);
                    Some(result)
                }
                DialTarget::WgOverIrohUdp {
                    endpoint_id,
                    target_ip,
                    target_port,
                } => {
                    // Real-IP path — refuse if provider has no local_ip
                    // (guest asked for real IPv4 framing but the
                    // provider isn't configured to source those
                    // packets from a stable address).
                    if self.local_ip.is_unspecified() {
                        return Some(Err(NetworkError::Transport(
                            "wg-over-iroh-udp: provider has no local_ip configured; \
                             set via WireguardOverIrohTransportProvider::with_local_ip"
                                .into(),
                        )));
                    }
                    let peer_cfg = {
                        let table = self.peers.read().ok()?;
                        table.get(&endpoint_id).cloned()
                    };
                    let Some(peer_cfg) = peer_cfg else {
                        return Some(Err(NetworkError::Transport(format!(
                            "wg-over-iroh-udp: unknown peer {}",
                            endpoint_id.to_z32()
                        ))));
                    };
                    // WG cryptokey routing verification: if the peer
                    // has any allowed_ips configured, `target_ip` must
                    // fall inside one of them. Empty allowed_ips is
                    // treated as "allow anything" — matches the vanilla
                    // WG provider's convenience default.
                    if !peer_cfg.allowed_ips.is_empty()
                        && !peer_cfg
                            .allowed_ips
                            .iter()
                            .any(|c| c.contains(target_ip))
                    {
                        return Some(Err(NetworkError::Transport(format!(
                            "wg-over-iroh-udp: peer {} does not cover target IP {} \
                             (WG cryptokey routing)",
                            endpoint_id.to_z32(),
                            target_ip
                        ))));
                    }
                    let index = self.next_index.fetch_add(1, Ordering::Relaxed);
                    // Ephemeral source port claimed per-dial. iroh
                    // Connections are 1-to-1 with dials so there is no
                    // 4-tuple collision hazard; any datagram we recv
                    // is for us. Range chosen from the standard
                    // IANA ephemeral pool (49152..65535).
                    let local_port = 49152u16
                        .wrapping_add((index & 0x3FFF) as u16);
                    let result = WireguardOverIrohUdpConnection::dial(
                        &self.endpoint,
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

/// [`Connection`] impl over one boringtun tunnel riding on one iroh
/// QUIC connection's datagram half.
pub struct WireguardOverIrohConnection {
    /// WG noise state machine. `Tunn`'s encapsulate/decapsulate take
    /// `&mut self`; the mutex is the minimum synchronization needed
    /// for the `Connection` trait's `&self` methods.
    tunn: Mutex<Tunn>,
    /// Outer iroh QUIC connection. `Connection::send_datagram` and
    /// `read_datagram` take `&self` on the underlying noq handle, so
    /// no additional locking is needed for the datagram half.
    iroh_conn: iroh::endpoint::Connection,
    /// Cached target endpoint-id — surfaced for tests + operator
    /// diagnostics. Not consulted at send/recv.
    #[allow(dead_code)]
    target_endpoint: iroh::EndpointId,
}

impl WireguardOverIrohConnection {
    /// Compose the two handshakes: (1) iroh QUIC transport handshake
    /// via `Endpoint::connect(endpoint_id, WG_OVER_IROH_ALPN)`; (2)
    /// WireGuard Noise-IK handshake via
    /// [`establish_wg_session`]. The outer iroh connect runs under
    /// [`IROH_CONNECT_TIMEOUT`]; the WG round-trip under
    /// [`WG_HANDSHAKE_TIMEOUT`].
    async fn dial(
        endpoint: &iroh::Endpoint,
        static_private: x25519::StaticSecret,
        peer: WireguardOverIrohPeer,
        index: u32,
    ) -> Result<Self, NetworkError> {
        let (iroh_conn, tunn) = dial_wg_session(
            endpoint,
            peer.endpoint_id,
            static_private,
            peer.public_key,
            index,
        )
        .await?;
        Ok(Self {
            tunn: Mutex::new(tunn),
            iroh_conn,
            target_endpoint: peer.endpoint_id,
        })
    }
}

/// Shared handshake helper — opens an iroh QUIC connection to
/// `peer_endpoint_id` with ALPN [`WG_OVER_IROH_ALPN`], then drives
/// the WireGuard Noise-IK initiator handshake over the datagram half.
/// Returns the paired `(iroh Connection, Tunn)` for the caller to
/// wrap in whichever framing shape it exposes.
///
/// The outer iroh QUIC connect runs under
/// [`IROH_CONNECT_TIMEOUT`] (30 s) — sized for real-Internet
/// Pkarr propagation. The WG Noise-IK round-trip after that runs
/// under [`WG_HANDSHAKE_TIMEOUT`] (5 s) — boringtun's Noise is
/// microseconds of CPU, 5 s covers a lost datagram.
async fn dial_wg_session(
    endpoint: &iroh::Endpoint,
    peer_endpoint_id: iroh::EndpointId,
    static_private: x25519::StaticSecret,
    peer_public_key: x25519::PublicKey,
    index: u32,
) -> Result<(iroh::endpoint::Connection, Tunn), NetworkError> {
    // (1) iroh QUIC transport handshake — Pkarr resolution dominates.
    let iroh_conn = time::timeout(
        IROH_CONNECT_TIMEOUT,
        endpoint.connect(peer_endpoint_id, WG_OVER_IROH_ALPN),
    )
    .await
    .map_err(|_| NetworkError::Transport("wg-over-iroh: iroh connect timed out".into()))?
    .map_err(|e| NetworkError::Transport(format!("wg-over-iroh: iroh connect: {e}")))?;

    // (2) WG Noise-IK handshake.
    let mut tunn = Tunn::new(
        static_private,
        peer_public_key,
        None, // no PSK
        None, // no persistent keepalive
        index,
        None, // no rate limiter — initiator role
    );

    let mut buf = vec![0u8; CIPHERTEXT_BUF_BYTES];
    let init_len = match tunn.format_handshake_initiation(&mut buf, false) {
        TunnResult::WriteToNetwork(payload) => payload.len(),
        TunnResult::Err(e) => {
            return Err(NetworkError::Transport(format!(
                "wg-over-iroh: format handshake init: {e:?}"
            )));
        }
        other => {
            return Err(NetworkError::Transport(format!(
                "wg-over-iroh: unexpected handshake init result: {other:?}"
            )));
        }
    };
    iroh_conn
        .send_datagram(Bytes::copy_from_slice(&buf[..init_len]))
        .map_err(|e| {
            NetworkError::Transport(format!("wg-over-iroh: send handshake init: {e}"))
        })?;

    let mut out_buf = vec![0u8; CIPHERTEXT_BUF_BYTES];
    let response_deadline = time::Instant::now() + WG_HANDSHAKE_TIMEOUT;
    loop {
        let remaining = response_deadline
            .checked_duration_since(time::Instant::now())
            .ok_or_else(|| {
                NetworkError::Transport("wg-over-iroh: handshake timed out".into())
            })?;
        let datagram = time::timeout(remaining, iroh_conn.read_datagram())
            .await
            .map_err(|_| {
                NetworkError::Transport("wg-over-iroh: handshake response timeout".into())
            })?
            .map_err(|e| {
                NetworkError::Transport(format!("wg-over-iroh: read handshake: {e}"))
            })?;
        match tunn.decapsulate(None, &datagram, &mut out_buf) {
            TunnResult::WriteToNetwork(reply) => {
                let reply_bytes = Bytes::copy_from_slice(reply);
                iroh_conn.send_datagram(reply_bytes).map_err(|e| {
                    NetworkError::Transport(format!("wg-over-iroh: send handshake reply: {e}"))
                })?;
                // Session established. `handle_handshake_response`
                // returns `WriteToNetwork` carrying an initial
                // keepalive that we ship back to finalize the
                // session on the responder's side; sending it and
                // breaking completes the handshake round-trip.
                break;
            }
            TunnResult::Done => continue,
            TunnResult::Err(e) => {
                return Err(NetworkError::Transport(format!(
                    "wg-over-iroh: decapsulate handshake: {e:?}"
                )));
            }
            TunnResult::WriteToTunnelV4(..) | TunnResult::WriteToTunnelV6(..) => {
                // Data packet before handshake completion — policy
                // violation on the peer side.
                return Err(NetworkError::Transport(
                    "wg-over-iroh: unexpected data packet during handshake".into(),
                ));
            }
        }
    }

    Ok((iroh_conn, tunn))
}

/// Responder-side companion to [`dial_wg_session`]. Takes an already-
/// accepted [`iroh::endpoint::Connection`], receives the WG
/// Noise-IK handshake init datagram from the initiator, produces the
/// handshake response through boringtun, sends it back, and returns
/// the paired `(iroh Connection, Tunn)` ready for encrypted send /
/// recv.
///
/// This lifts the responder driving out of the crate's own smoke
/// test (`tests/roundtrip.rs::spawn_echo_responder`) into a reusable
/// helper. Deadline handling mirrors the initiator side:
/// [`WG_HANDSHAKE_TIMEOUT`] is the wall-clock budget for the
/// responder to see the init + produce the response; a slow init
/// datagram eats into (but does not steal from) the response
/// budget.
///
/// The `index` argument seeds boringtun's session ring. Callers that
/// keep a per-endpoint monotonic counter (like
/// [`WireguardOverIrohTransportProvider::accept_next`] does with
/// `next_index`) prevent two concurrent handshakes from colliding
/// on the same session slot.
///
/// Boringtun infers the initiator vs responder role from the
/// message it receives: an incoming Handshake Init drives the
/// responder path automatically, so [`Tunn::new`] is called with
/// the same shape on both sides — the outer wrapping is the only
/// asymmetry.
async fn accept_wg_session(
    iroh_conn: iroh::endpoint::Connection,
    static_private: x25519::StaticSecret,
    peer_public_key: x25519::PublicKey,
    index: u32,
) -> Result<(iroh::endpoint::Connection, Tunn), NetworkError> {
    let mut tunn = Tunn::new(
        static_private,
        peer_public_key,
        None, // no PSK
        None, // no persistent keepalive
        index,
        None, // no rate limiter — responder role
    );

    let mut out_buf = vec![0u8; CIPHERTEXT_BUF_BYTES];
    let deadline = time::Instant::now() + WG_HANDSHAKE_TIMEOUT;
    loop {
        let remaining = deadline
            .checked_duration_since(time::Instant::now())
            .ok_or_else(|| {
                NetworkError::Transport("wg-over-iroh: responder handshake timed out".into())
            })?;
        let datagram = time::timeout(remaining, iroh_conn.read_datagram())
            .await
            .map_err(|_| {
                NetworkError::Transport(
                    "wg-over-iroh: responder read_datagram timed out".into(),
                )
            })?
            .map_err(|e| {
                NetworkError::Transport(format!(
                    "wg-over-iroh: responder read handshake: {e}"
                ))
            })?;
        match tunn.decapsulate(None, &datagram, &mut out_buf) {
            TunnResult::WriteToNetwork(reply) => {
                iroh_conn
                    .send_datagram(Bytes::copy_from_slice(reply))
                    .map_err(|e| {
                        NetworkError::Transport(format!(
                            "wg-over-iroh: responder send handshake reply: {e}"
                        ))
                    })?;
                // Session established — the response datagram is the
                // reply to the initiator's init, boringtun's session
                // ring is now armed for data traffic.
                break;
            }
            TunnResult::Done => continue,
            TunnResult::Err(e) => {
                return Err(NetworkError::Transport(format!(
                    "wg-over-iroh: responder decapsulate handshake: {e:?}"
                )));
            }
            TunnResult::WriteToTunnelV4(..) | TunnResult::WriteToTunnelV6(..) => {
                return Err(NetworkError::Transport(
                    "wg-over-iroh: responder saw data packet before handshake".into(),
                ));
            }
        }
    }

    Ok((iroh_conn, tunn))
}

impl Connection for WireguardOverIrohConnection {
    fn send<'a>(
        &'a self,
        data: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = Result<(), NetworkError>> + Send + 'a>> {
        Box::pin(async move {
            if data.len() > MAX_PAYLOAD_BYTES {
                return Err(NetworkError::Transport(format!(
                    "wg-over-iroh: payload {} bytes exceeds single-datagram cap {}",
                    data.len(),
                    MAX_PAYLOAD_BYTES
                )));
            }
            // Wrap the caller's byte payload in the minimal IPv4 header
            // boringtun's `validate_decapsulated_packet` expects (same
            // shape as vanilla `wasmos-transport-wireguard`'s internal
            // shim — see its §Framing for the checksum + fields
            // rationale).
            let mut framed = vec![0u8; IPV4_HEADER_LEN + data.len()];
            write_ipv4_header(&mut framed[..IPV4_HEADER_LEN], data.len());
            framed[IPV4_HEADER_LEN..].copy_from_slice(data);

            let mut ciphertext = vec![0u8; CIPHERTEXT_BUF_BYTES];
            let outgoing_len = {
                let mut tunn = self.tunn.lock().await;
                match tunn.encapsulate(&framed, &mut ciphertext) {
                    TunnResult::WriteToNetwork(bytes) => bytes.len(),
                    TunnResult::Done => 0,
                    TunnResult::Err(e) => {
                        return Err(NetworkError::Transport(format!(
                            "wg-over-iroh: encapsulate: {e:?}"
                        )));
                    }
                    other => {
                        return Err(NetworkError::Transport(format!(
                            "wg-over-iroh: unexpected encapsulate result: {other:?}"
                        )));
                    }
                }
            };
            if outgoing_len == 0 {
                return Ok(());
            }
            self.iroh_conn
                .send_datagram(Bytes::copy_from_slice(&ciphertext[..outgoing_len]))
                .map_err(|e| NetworkError::Transport(format!("wg-over-iroh: send: {e}")))?;
            Ok(())
        })
    }

    fn recv<'a>(
        &'a self,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, NetworkError>> + Send + 'a>> {
        Box::pin(async move {
            let mut out_buf = vec![0u8; CIPHERTEXT_BUF_BYTES];
            loop {
                let datagram = self.iroh_conn.read_datagram().await.map_err(|e| {
                    NetworkError::Transport(format!("wg-over-iroh: recv: {e}"))
                })?;
                let mut tunn = self.tunn.lock().await;
                match tunn.decapsulate(None, &datagram, &mut out_buf) {
                    TunnResult::WriteToTunnelV4(payload, _)
                    | TunnResult::WriteToTunnelV6(payload, _) => {
                        // Strip the synthetic IPv4 header from the
                        // sender's internal-shim frame — 20 bytes for
                        // the fixed shape we send. See §Framing on the
                        // vanilla WG crate for the wasmos-internal-only
                        // caveat that carries over.
                        if payload.len() < IPV4_HEADER_LEN {
                            return Err(NetworkError::Transport(
                                "wg-over-iroh: decapsulated packet shorter than IPv4 header"
                                    .into(),
                            ));
                        }
                        return Ok(payload[IPV4_HEADER_LEN..].to_vec());
                    }
                    TunnResult::WriteToNetwork(reply) => {
                        // WG asked us to send an outer datagram back
                        // (cookie reply, keepalive, re-handshake). Fire
                        // and forget; this is not the payload the
                        // caller is waiting for.
                        let reply_bytes = Bytes::copy_from_slice(reply);
                        drop(tunn);
                        self.iroh_conn.send_datagram(reply_bytes).map_err(|e| {
                            NetworkError::Transport(format!(
                                "wg-over-iroh: send reply: {e}"
                            ))
                        })?;
                        continue;
                    }
                    TunnResult::Done => continue,
                    TunnResult::Err(e) => {
                        return Err(NetworkError::Transport(format!(
                            "wg-over-iroh: decapsulate: {e:?}"
                        )));
                    }
                }
            }
        })
    }

    fn close<'a>(&'a self) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(async move {
            // Close the iroh connection cooperatively — QUIC handles the
            // shutdown handshake. `error_code = 0` matches the
            // "graceful" convention.
            self.iroh_conn
                .close(0u32.into(), b"wasmos:wg-over-iroh: closed");
        })
    }
}

/// [`Connection`] impl for the `wg-over-iroh-udp://` real-IP path —
/// wraps a boringtun tunnel on top of an iroh QUIC connection's
/// datagram half, but frames each guest send/recv as a real IPv4+UDP
/// packet with checksums so a stock `wg-quick` peer on the far side
/// accepts and routes it out its TUN device.
///
/// Peer identity is the iroh endpoint (outer identity gate); the
/// inner (`local_ip`, `local_port`, `target_ip`, `target_port`)
/// 4-tuple identifies this connection's flow and is consulted on
/// recv to filter incoming datagrams. Since iroh QUIC connections are
/// 1-to-1 with dials, there is no cross-flow contention on the
/// underlying datagram half.
pub struct WireguardOverIrohUdpConnection {
    tunn: Mutex<Tunn>,
    iroh_conn: iroh::endpoint::Connection,
    local_ip: std::net::Ipv4Addr,
    local_port: u16,
    target_ip: std::net::Ipv4Addr,
    target_port: u16,
}

impl WireguardOverIrohUdpConnection {
    /// Dial the peer and compose both handshakes via
    /// [`dial_wg_session`]. Same shape as
    /// [`WireguardOverIrohConnection::dial`] — the differences are
    /// entirely on the framing side (send/recv wrap real IPv4+UDP
    /// instead of the shim's src/dst=0.0.0.0 fixed header).
    #[allow(clippy::too_many_arguments)]
    async fn dial(
        endpoint: &iroh::Endpoint,
        static_private: x25519::StaticSecret,
        peer: WireguardOverIrohPeer,
        index: u32,
        local_ip: std::net::Ipv4Addr,
        local_port: u16,
        target_ip: std::net::Ipv4Addr,
        target_port: u16,
    ) -> Result<Self, NetworkError> {
        let (iroh_conn, tunn) = dial_wg_session(
            endpoint,
            peer.endpoint_id,
            static_private,
            peer.public_key,
            index,
        )
        .await?;
        Ok(Self {
            tunn: Mutex::new(tunn),
            iroh_conn,
            local_ip,
            local_port,
            target_ip,
            target_port,
        })
    }
}

impl Connection for WireguardOverIrohUdpConnection {
    fn send<'a>(
        &'a self,
        data: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = Result<(), NetworkError>> + Send + 'a>> {
        Box::pin(async move {
            if data.len() > MAX_PAYLOAD_BYTES {
                return Err(NetworkError::Transport(format!(
                    "wg-over-iroh-udp: payload {} bytes exceeds single-datagram cap {}",
                    data.len(),
                    MAX_PAYLOAD_BYTES
                )));
            }
            // Real IPv4+UDP framing with checksums — same byte layout
            // vanilla `wasmos-transport-wireguard::wg-udp://` produces
            // so a stock `wg-quick` peer accepts the datagram after
            // decap and routes it out its TUN device.
            let framed_len = IPV4_HEADER_LEN + UDP_HEADER_LEN + data.len();
            let mut framed = vec![0u8; framed_len];
            write_udp_over_ipv4(
                &mut framed,
                self.local_ip,
                self.target_ip,
                self.local_port,
                self.target_port,
                data,
            );

            let mut ciphertext = vec![0u8; CIPHERTEXT_BUF_BYTES];
            let outgoing_len = {
                let mut tunn = self.tunn.lock().await;
                match tunn.encapsulate(&framed, &mut ciphertext) {
                    TunnResult::WriteToNetwork(bytes) => bytes.len(),
                    TunnResult::Done => 0,
                    TunnResult::Err(e) => {
                        return Err(NetworkError::Transport(format!(
                            "wg-over-iroh-udp: encapsulate: {e:?}"
                        )));
                    }
                    other => {
                        return Err(NetworkError::Transport(format!(
                            "wg-over-iroh-udp: unexpected encapsulate result: {other:?}"
                        )));
                    }
                }
            };
            if outgoing_len == 0 {
                return Ok(());
            }
            self.iroh_conn
                .send_datagram(Bytes::copy_from_slice(&ciphertext[..outgoing_len]))
                .map_err(|e| {
                    NetworkError::Transport(format!("wg-over-iroh-udp: send: {e}"))
                })?;
            Ok(())
        })
    }

    fn recv<'a>(
        &'a self,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, NetworkError>> + Send + 'a>> {
        Box::pin(async move {
            let mut out_buf = vec![0u8; CIPHERTEXT_BUF_BYTES];
            loop {
                let datagram = self.iroh_conn.read_datagram().await.map_err(|e| {
                    NetworkError::Transport(format!("wg-over-iroh-udp: recv: {e}"))
                })?;
                let mut tunn = self.tunn.lock().await;
                match tunn.decapsulate(None, &datagram, &mut out_buf) {
                    TunnResult::WriteToTunnelV4(payload, _) => {
                        // Parse the decapsulated IPv4+UDP packet;
                        // verify the 4-tuple matches this connection's
                        // flow (peer→us on our expected port). If not,
                        // drop and keep receiving — a rogue peer or
                        // stale flow should not confuse the guest.
                        let Some((src_ip, dst_ip, sport, dport, udp_payload)) =
                            parse_udp_over_ipv4(payload)
                        else {
                            continue;
                        };
                        if src_ip != self.target_ip
                            || sport != self.target_port
                            || dst_ip != self.local_ip
                            || dport != self.local_port
                        {
                            continue;
                        }
                        return Ok(udp_payload.to_vec());
                    }
                    TunnResult::WriteToTunnelV6(_, _) => {
                        // v6 is out of scope for wg-over-iroh-udp at
                        // this landing — the URI names an IPv4 target
                        // and the framing is v4-only. Drop and keep
                        // receiving.
                        continue;
                    }
                    TunnResult::WriteToNetwork(reply) => {
                        let reply_bytes = Bytes::copy_from_slice(reply);
                        drop(tunn);
                        self.iroh_conn.send_datagram(reply_bytes).map_err(|e| {
                            NetworkError::Transport(format!(
                                "wg-over-iroh-udp: send reply: {e}"
                            ))
                        })?;
                        continue;
                    }
                    TunnResult::Done => continue,
                    TunnResult::Err(e) => {
                        return Err(NetworkError::Transport(format!(
                            "wg-over-iroh-udp: decapsulate: {e:?}"
                        )));
                    }
                }
            }
        })
    }

    fn close<'a>(&'a self) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(async move {
            self.iroh_conn
                .close(0u32.into(), b"wasmos:wg-over-iroh-udp: closed");
        })
    }
}

/// Write a real IPv4+UDP datagram covering `payload` into `dst`.
/// Fields match the vanilla `wasmos-transport-wireguard::
/// write_udp_over_ipv4` shape byte-for-byte so a stock `wg-quick`
/// peer decapsulating the wire format sees an identical structure
/// regardless of whether the tunnel substrate was raw UDP or iroh
/// QUIC datagrams. Both checksums (IPv4 header + UDP-over-pseudo-
/// header per RFC 768) are computed; a zero UDP checksum is
/// transmitted as `0xFFFF` per RFC 768 §4.1.
fn write_udp_over_ipv4(
    dst: &mut [u8],
    src_ip: std::net::Ipv4Addr,
    dst_ip: std::net::Ipv4Addr,
    sport: u16,
    dport: u16,
    payload: &[u8],
) {
    debug_assert!(dst.len() >= IPV4_HEADER_LEN + UDP_HEADER_LEN + payload.len());
    let total_len = u16::try_from(IPV4_HEADER_LEN + UDP_HEADER_LEN + payload.len())
        .expect("caller enforces MAX_PAYLOAD_BYTES");
    let udp_len = u16::try_from(UDP_HEADER_LEN + payload.len())
        .expect("caller enforces MAX_PAYLOAD_BYTES");

    // IPv4 header (leave checksum at 0 while we accumulate).
    dst[0] = 0x45;
    dst[1] = 0;
    dst[2..4].copy_from_slice(&total_len.to_be_bytes());
    dst[4..6].copy_from_slice(&0u16.to_be_bytes());
    dst[6..8].copy_from_slice(&0u16.to_be_bytes());
    dst[8] = 64;
    dst[9] = IP_PROTO_UDP;
    dst[10..12].copy_from_slice(&0u16.to_be_bytes());
    dst[12..16].copy_from_slice(&src_ip.octets());
    dst[16..20].copy_from_slice(&dst_ip.octets());

    let ip_sum = checksum_accumulate(&dst[..IPV4_HEADER_LEN], 0);
    let ip_checksum = checksum_finalize(ip_sum);
    dst[10..12].copy_from_slice(&ip_checksum.to_be_bytes());

    // UDP header (checksum stays 0 while we accumulate).
    dst[20..22].copy_from_slice(&sport.to_be_bytes());
    dst[22..24].copy_from_slice(&dport.to_be_bytes());
    dst[24..26].copy_from_slice(&udp_len.to_be_bytes());
    dst[26..28].copy_from_slice(&0u16.to_be_bytes());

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
        udp_checksum = 0xFFFF;
    }
    dst[26..28].copy_from_slice(&udp_checksum.to_be_bytes());
}

/// Parse `bytes` as an IPv4+UDP datagram. Returns `(src_ip, dst_ip,
/// sport, dport, payload)` on success, `None` if the packet is not
/// IPv4+UDP or is truncated. Mirrors the vanilla WG crate's helper
/// verbatim so a peer running either provider produces bytes the
/// other can parse.
fn parse_udp_over_ipv4(
    bytes: &[u8],
) -> Option<(std::net::Ipv4Addr, std::net::Ipv4Addr, u16, u16, &[u8])> {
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
    let src_ip = std::net::Ipv4Addr::from([bytes[12], bytes[13], bytes[14], bytes[15]]);
    let dst_ip = std::net::Ipv4Addr::from([bytes[16], bytes[17], bytes[18], bytes[19]]);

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

/// 16-bit ones-complement sum over `bytes` on top of an existing
/// `init` sum. Odd-length slices treat the trailing byte as the high
/// half of a zero-padded 16-bit word.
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

/// Write the internal-shim 20-byte IPv4 header covering `payload_len`
/// bytes into `dst`. Fields match the vanilla WG internal shim
/// (protocol=99, src/dst=0.0.0.0, zero header checksum — boringtun
/// does NOT validate IPv4 header checksums in
/// `validate_decapsulated_packet`). Used by the internal
/// `WireguardOverIrohConnection` byte-stream framing;
/// `wg-over-iroh-udp://` uses [`write_udp_over_ipv4`] instead.
fn write_ipv4_header(dst: &mut [u8], payload_len: usize) {
    debug_assert!(dst.len() >= IPV4_HEADER_LEN);
    let total_len =
        u16::try_from(IPV4_HEADER_LEN + payload_len).expect("caller enforces MAX_PAYLOAD_BYTES");
    dst[0] = 0x45; // Version=4, IHL=5
    dst[1] = 0; // TOS
    dst[2..4].copy_from_slice(&total_len.to_be_bytes());
    dst[4..6].copy_from_slice(&0u16.to_be_bytes()); // Identification
    dst[6..8].copy_from_slice(&0u16.to_be_bytes()); // Flags + Fragment offset
    dst[8] = 64; // TTL
    dst[9] = WASMOS_BYTESTREAM_IP_PROTOCOL;
    dst[10..12].copy_from_slice(&0u16.to_be_bytes()); // Header checksum
    dst[12..16].copy_from_slice(&std::net::Ipv4Addr::UNSPECIFIED.octets());
    dst[16..20].copy_from_slice(&std::net::Ipv4Addr::UNSPECIFIED.octets());
}

#[cfg(test)]
#[allow(
    clippy::useless_vec,
    clippy::unreadable_literal,
    clippy::cast_possible_truncation
)]
mod tests {
    use super::*;

    fn a_valid_endpoint_id() -> String {
        // Deterministic keygen from a fixed 32-byte seed —
        // `SecretKey::from_bytes` is infallible for any 32 bytes.
        // `to_z32` produces iroh's canonical z-base32 encoding (52
        // chars). Reproducible without touching the OS entropy pool.
        iroh::SecretKey::from_bytes(&[7u8; 32])
            .public()
            .to_z32()
    }

    #[test]
    fn parse_dial_target_accepts_bare_endpoint() {
        let eid = a_valid_endpoint_id();
        let uri = format!("wg-over-iroh://{eid}");
        let target = parse_dial_target(&uri).expect("valid bare-endpoint URI");
        let DialTarget::WgOverIroh {
            endpoint_id,
            inner_cidr,
        } = target
        else {
            panic!("expected WgOverIroh variant, got {target:?}");
        };
        assert_eq!(endpoint_id.to_z32(), eid);
        assert!(inner_cidr.is_none());
    }

    #[test]
    fn parse_dial_target_accepts_endpoint_plus_cidr() {
        let eid = a_valid_endpoint_id();
        let uri = format!("wg-over-iroh://{eid}/10.42.0.0/16");
        let target = parse_dial_target(&uri).expect("valid endpoint + cidr URI");
        let DialTarget::WgOverIroh {
            endpoint_id,
            inner_cidr,
        } = target
        else {
            panic!("expected WgOverIroh variant, got {target:?}");
        };
        assert_eq!(endpoint_id.to_z32(), eid);
        let cidr = inner_cidr.expect("cidr parsed");
        assert_eq!(cidr.addr, Ipv4Addr::new(10, 42, 0, 0));
        assert_eq!(cidr.prefix_len, 16);
    }

    #[test]
    fn parse_dial_target_rejects_wrong_scheme() {
        // Vanilla WG scheme — not us.
        assert!(parse_dial_target("wireguard://YWJjZA").is_none());
        // Sibling iroh scheme — not us.
        assert!(parse_dial_target("iroh://abc").is_none());
        // Bare nonsense.
        assert!(parse_dial_target("garbage-not-a-uri").is_none());
        // Empty string is trivially not our scheme.
        assert!(parse_dial_target("").is_none());
        // Scheme prefix with no endpoint id is also declined.
        assert!(parse_dial_target("wg-over-iroh://").is_none());
    }

    #[test]
    fn parse_dial_target_rejects_malformed_endpoint_id() {
        // Right prefix, non-key trailing string.
        assert!(parse_dial_target("wg-over-iroh://not-a-real-endpoint-id").is_none());
        // Right prefix, short z-base32.
        assert!(parse_dial_target("wg-over-iroh://ca6ymqebbnp").is_none());
        // Right prefix, valid endpoint id, malformed CIDR.
        let eid = a_valid_endpoint_id();
        assert!(parse_dial_target(&format!("wg-over-iroh://{eid}/not-a-cidr")).is_none());
        assert!(parse_dial_target(&format!("wg-over-iroh://{eid}/10.0.0.0/99")).is_none());
    }

    #[test]
    fn ipv4_cidr_hit_and_miss() {
        let cidr = Ipv4Cidr {
            addr: Ipv4Addr::new(10, 42, 0, 0),
            prefix_len: 16,
        };
        assert!(cidr.contains(Ipv4Addr::new(10, 42, 3, 5)));
        assert!(!cidr.contains(Ipv4Addr::new(10, 43, 0, 1)));
        assert!(cidr.contains_ip(IpAddr::V4(Ipv4Addr::new(10, 42, 255, 255))));
        assert!(!cidr.contains_ip(IpAddr::V4(Ipv4Addr::new(192, 168, 0, 1))));
        assert!(!cidr.contains_ip(IpAddr::V6(std::net::Ipv6Addr::LOCALHOST)));
    }

    #[test]
    fn ipv4_cidr_slash_32_requires_exact_match() {
        let cidr = Ipv4Cidr {
            addr: Ipv4Addr::new(10, 0, 0, 1),
            prefix_len: 32,
        };
        assert!(cidr.contains(Ipv4Addr::new(10, 0, 0, 1)));
        assert!(!cidr.contains(Ipv4Addr::new(10, 0, 0, 2)));
    }

    #[test]
    fn ipv4_cidr_slash_0_matches_everything() {
        let cidr = Ipv4Cidr {
            addr: Ipv4Addr::UNSPECIFIED,
            prefix_len: 0,
        };
        assert!(cidr.contains(Ipv4Addr::new(0, 0, 0, 0)));
        assert!(cidr.contains(Ipv4Addr::new(255, 255, 255, 255)));
        assert!(cidr.contains(Ipv4Addr::new(1, 2, 3, 4)));
    }

    #[test]
    fn ipv4_cidr_rejects_out_of_range_prefix() {
        let cidr = Ipv4Cidr {
            addr: Ipv4Addr::new(10, 0, 0, 0),
            prefix_len: 33,
        };
        assert!(!cidr.contains(Ipv4Addr::new(10, 0, 0, 0)));
    }

    /// Deterministic WG static private for provider construction — a
    /// second fixed seed distinct from `a_valid_endpoint_id`'s so
    /// operator-side output does not accidentally collide.
    fn a_valid_static_secret() -> x25519::StaticSecret {
        x25519::StaticSecret::from([13u8; 32])
    }

    /// Build a bound iroh Endpoint for tests. Uses the `Minimal`
    /// preset which sets only the mandatory crypto provider — no DNS
    /// address-lookup service, no n0 DERP contact — so the bind is
    /// fully local and does not touch the internet.
    async fn build_test_endpoint() -> iroh::Endpoint {
        iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
            .alpns(vec![WG_OVER_IROH_ALPN.to_vec()])
            .bind()
            .await
            .expect("bind local test endpoint")
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn identity_roundtrips_through_parse_dial_target() {
        let endpoint = build_test_endpoint().await;
        let provider = WireguardOverIrohTransportProvider::new(
            endpoint.clone(),
            a_valid_static_secret(),
        );
        let id = provider.identity();
        assert!(
            id.starts_with(WG_OVER_IROH_URI_SCHEME_WITH_SLASHES),
            "identity must start with the URI scheme; got {id}"
        );
        let target = parse_dial_target(&id).expect("identity URI parses");
        let DialTarget::WgOverIroh {
            endpoint_id,
            inner_cidr,
        } = target
        else {
            panic!("expected WgOverIroh variant, got {target:?}");
        };
        assert_eq!(endpoint_id, endpoint.id());
        assert!(inner_cidr.is_none());
        // Explicitly close so the test doesn't leak an accept loop.
        endpoint.close().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn add_and_list_peer_roundtrips() {
        let endpoint = build_test_endpoint().await;
        let provider = WireguardOverIrohTransportProvider::new(
            endpoint.clone(),
            a_valid_static_secret(),
        );
        // Fresh peer identity — a distinct endpoint just to source a
        // valid `EndpointId`; not actually dialled by this test.
        let peer_endpoint = iroh::SecretKey::from_bytes(&[42u8; 32]).public();
        let peer_static = x25519::StaticSecret::from([99u8; 32]);
        provider.add_peer(WireguardOverIrohPeer {
            endpoint_id: peer_endpoint,
            public_key: x25519::PublicKey::from(&peer_static),
            allowed_ips: vec![Ipv4Cidr {
                addr: Ipv4Addr::new(10, 0, 0, 0),
                prefix_len: 24,
            }],
        });
        let listed = provider.peer_endpoint_ids();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0], peer_endpoint);
        // Idempotent re-add.
        provider.add_peer(WireguardOverIrohPeer {
            endpoint_id: peer_endpoint,
            public_key: x25519::PublicKey::from(&peer_static),
            allowed_ips: vec![],
        });
        assert_eq!(provider.peer_endpoint_ids().len(), 1);
        // Remove.
        provider.remove_peer(&peer_endpoint);
        assert!(provider.peer_endpoint_ids().is_empty());
        endpoint.close().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dial_unknown_peer_returns_transport_error() {
        let endpoint = build_test_endpoint().await;
        let provider = WireguardOverIrohTransportProvider::new(
            endpoint.clone(),
            a_valid_static_secret(),
        );
        // A well-formed URI targeting an endpoint we never registered.
        let unknown = iroh::SecretKey::from_bytes(&[7u8; 32]).public().to_z32();
        let uri = format!("wg-over-iroh://{unknown}");
        let outcome = provider.dial(&uri, "any/1").await;
        // BoxConnection is a trait object without Debug, so pattern-
        // match the Ok arm out into a stable placeholder before formatting.
        let outcome_shape = match &outcome {
            None => "None",
            Some(Ok(_)) => "Some(Ok(_))",
            Some(Err(_)) => "Some(Err(_))",
        };
        let Some(Err(NetworkError::Transport(msg))) = outcome else {
            panic!("expected Some(Err(Transport(_))), got {outcome_shape}");
        };
        assert!(
            msg.contains("wg-over-iroh: unknown peer"),
            "error must name the unknown-peer condition; got: {msg}"
        );
        endpoint.close().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dial_wrong_scheme_declines_so_registry_falls_through() {
        let endpoint = build_test_endpoint().await;
        let provider = WireguardOverIrohTransportProvider::new(
            endpoint.clone(),
            a_valid_static_secret(),
        );
        let outcome = provider.dial("wireguard://not-mine", "any/1").await;
        let outcome_shape = match &outcome {
            None => "None",
            Some(Ok(_)) => "Some(Ok(_))",
            Some(Err(_)) => "Some(Err(_))",
        };
        assert!(
            outcome.is_none(),
            "unrelated scheme must decline (None) so registry falls through; got {outcome_shape}"
        );
        endpoint.close().await;
    }

    // ---- ADR-0025 §S8 real IPv4+UDP framing tests ----

    #[test]
    fn parse_dial_target_accepts_wg_over_iroh_udp() {
        let eid = a_valid_endpoint_id();
        let uri = format!("wg-over-iroh-udp://{eid}/10.0.0.5:8080");
        let target = parse_dial_target(&uri).expect("valid wg-over-iroh-udp URI");
        let DialTarget::WgOverIrohUdp {
            endpoint_id,
            target_ip,
            target_port,
        } = target
        else {
            panic!("expected WgOverIrohUdp variant, got {target:?}");
        };
        assert_eq!(endpoint_id.to_z32(), eid);
        assert_eq!(target_ip, Ipv4Addr::new(10, 0, 0, 5));
        assert_eq!(target_port, 8080);
    }

    #[test]
    fn parse_dial_target_rejects_udp_form_without_port() {
        let eid = a_valid_endpoint_id();
        let uri = format!("wg-over-iroh-udp://{eid}/10.0.0.5");
        assert!(
            parse_dial_target(&uri).is_none(),
            "UDP form must reject missing :port"
        );
    }

    #[test]
    fn parse_dial_target_rejects_udp_form_with_v6_target() {
        let eid = a_valid_endpoint_id();
        let uri = format!("wg-over-iroh-udp://{eid}/[::1]:8080");
        assert!(
            parse_dial_target(&uri).is_none(),
            "UDP form must reject IPv6 target"
        );
    }

    #[test]
    fn parse_dial_target_rejects_udp_form_with_no_target() {
        let eid = a_valid_endpoint_id();
        let uri = format!("wg-over-iroh-udp://{eid}");
        // No `/target` — reject with None.
        assert!(parse_dial_target(&uri).is_none());
    }

    #[test]
    fn udp_over_ipv4_round_trip_and_checksums_verify() {
        let payload = b"hello wg-over-iroh-udp";
        let framed_len = IPV4_HEADER_LEN + UDP_HEADER_LEN + payload.len();
        let mut framed = vec![0u8; framed_len];
        let src_ip = Ipv4Addr::new(10, 0, 0, 1);
        let dst_ip = Ipv4Addr::new(10, 0, 0, 5);
        let sport = 49_152u16;
        let dport = 8_080u16;
        write_udp_over_ipv4(&mut framed, src_ip, dst_ip, sport, dport, payload);

        // Round-trip: parse must return the same fields.
        let (r_src, r_dst, r_sport, r_dport, r_payload) =
            parse_udp_over_ipv4(&framed).expect("parses");
        assert_eq!(r_src, src_ip);
        assert_eq!(r_dst, dst_ip);
        assert_eq!(r_sport, sport);
        assert_eq!(r_dport, dport);
        assert_eq!(r_payload, payload);

        // IPv4 header checksum must sum to zero (a valid header
        // checksums to `!0` in ones-complement, which folds to 0
        // when re-verified).
        let hdr_sum = checksum_accumulate(&framed[..IPV4_HEADER_LEN], 0);
        assert_eq!(
            checksum_finalize(hdr_sum),
            0,
            "IPv4 header checksum must verify"
        );

        // UDP checksum must verify over pseudo-header + UDP header +
        // payload.
        let udp_len = UDP_HEADER_LEN + payload.len();
        let mut pseudo = [0u8; 12];
        pseudo[0..4].copy_from_slice(&src_ip.octets());
        pseudo[4..8].copy_from_slice(&dst_ip.octets());
        pseudo[8] = 0;
        pseudo[9] = IP_PROTO_UDP;
        pseudo[10..12].copy_from_slice(&(udp_len as u16).to_be_bytes());
        let mut udp_sum = checksum_accumulate(&pseudo, 0);
        udp_sum = checksum_accumulate(&framed[IPV4_HEADER_LEN..], udp_sum);
        assert_eq!(
            checksum_finalize(udp_sum),
            0,
            "UDP checksum must verify over pseudo-header + UDP header + payload"
        );
    }

    #[test]
    fn parse_udp_over_ipv4_rejects_non_udp() {
        // Craft an IPv4 packet with protocol=99 (WG internal shim
        // marker) — parse_udp_over_ipv4 must decline.
        let mut buf = vec![0u8; IPV4_HEADER_LEN + UDP_HEADER_LEN + 4];
        buf[0] = 0x45;
        let total = (IPV4_HEADER_LEN + UDP_HEADER_LEN + 4) as u16;
        buf[2..4].copy_from_slice(&total.to_be_bytes());
        buf[8] = 64;
        buf[9] = 99; // not UDP
        assert!(parse_udp_over_ipv4(&buf).is_none());
    }

    #[test]
    fn parse_udp_over_ipv4_rejects_truncated() {
        // Below the IPv4+UDP header floor.
        assert!(parse_udp_over_ipv4(&[0u8; 20]).is_none());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn wg_over_iroh_udp_dial_without_local_ip_errors() {
        let endpoint = build_test_endpoint().await;
        // Provider constructed WITHOUT with_local_ip — local_ip stays
        // Ipv4Addr::UNSPECIFIED. Dialing wg-over-iroh-udp:// must
        // error clearly rather than send packets with a bogus src.
        let provider = WireguardOverIrohTransportProvider::new(
            endpoint.clone(),
            a_valid_static_secret(),
        );
        // Register a peer so the "unknown peer" branch does not
        // pre-empt the local_ip check.
        let peer_endpoint = iroh::SecretKey::from_bytes(&[71u8; 32]).public();
        provider.add_peer(WireguardOverIrohPeer {
            endpoint_id: peer_endpoint,
            public_key: x25519::PublicKey::from(&x25519::StaticSecret::from([72u8; 32])),
            allowed_ips: vec![],
        });
        let uri = format!("wg-over-iroh-udp://{}/10.0.0.5:8080", peer_endpoint.to_z32());
        let outcome = provider.dial(&uri, "any/1").await;
        let outcome_shape = match &outcome {
            None => "None",
            Some(Ok(_)) => "Some(Ok(_))",
            Some(Err(_)) => "Some(Err(_))",
        };
        let Some(Err(NetworkError::Transport(msg))) = outcome else {
            panic!("expected Some(Err(Transport(_))), got {outcome_shape}");
        };
        assert!(
            msg.contains("no local_ip configured"),
            "error must name the missing local_ip; got: {msg}"
        );
        endpoint.close().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn wg_over_iroh_udp_dial_rejects_target_outside_allowed_ips() {
        let endpoint = build_test_endpoint().await;
        let provider = WireguardOverIrohTransportProvider::new(
            endpoint.clone(),
            a_valid_static_secret(),
        )
        .with_local_ip(Ipv4Addr::new(10, 0, 0, 1));
        // Peer's cryptokey routing covers 10.42.0.0/16 only.
        let peer_endpoint = iroh::SecretKey::from_bytes(&[73u8; 32]).public();
        provider.add_peer(WireguardOverIrohPeer {
            endpoint_id: peer_endpoint,
            public_key: x25519::PublicKey::from(&x25519::StaticSecret::from([74u8; 32])),
            allowed_ips: vec![Ipv4Cidr {
                addr: Ipv4Addr::new(10, 42, 0, 0),
                prefix_len: 16,
            }],
        });
        // Target outside the peer's allowed_ips — must reject.
        let uri = format!(
            "wg-over-iroh-udp://{}/192.168.1.1:9000",
            peer_endpoint.to_z32()
        );
        let outcome = provider.dial(&uri, "any/1").await;
        let outcome_shape = match &outcome {
            None => "None",
            Some(Ok(_)) => "Some(Ok(_))",
            Some(Err(_)) => "Some(Err(_))",
        };
        let Some(Err(NetworkError::Transport(msg))) = outcome else {
            panic!("expected Some(Err(Transport(_))), got {outcome_shape}");
        };
        assert!(
            msg.contains("does not cover target IP"),
            "error must name the cryptokey-routing rejection; got: {msg}"
        );
        endpoint.close().await;
    }

    #[test]
    fn ipv4_header_shape_matches_internal_shim() {
        let mut buf = [0u8; IPV4_HEADER_LEN + 8];
        write_ipv4_header(&mut buf[..IPV4_HEADER_LEN], 8);
        assert_eq!(buf[0], 0x45, "version=4 IHL=5");
        assert_eq!(
            u16::from_be_bytes([buf[2], buf[3]]),
            (IPV4_HEADER_LEN + 8) as u16,
            "total length"
        );
        assert_eq!(buf[8], 64, "TTL");
        assert_eq!(buf[9], WASMOS_BYTESTREAM_IP_PROTOCOL);
    }
}
