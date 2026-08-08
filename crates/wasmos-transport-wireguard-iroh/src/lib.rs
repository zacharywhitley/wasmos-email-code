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
//! ```text
//! wg-over-iroh://<iroh-endpoint-id>[/<allowed-ip-cidr>]
//! ```
//!
//! - `<iroh-endpoint-id>` — the peer's Ed25519 pubkey in iroh's
//!   canonical z-base32 encoding (52 chars). What iroh dials
//!   against + what the registry matches on.
//! - `<allowed-ip-cidr>` — optional inner IP scope the guest wants
//!   to reach through the peer's WG tunnel. If present, must fall
//!   inside one of the peer's `allowed_ips` CIDRs (WG's cryptokey
//!   routing filter). Reserved for the follow-up sub-slice that
//!   grows the full `wg-over-iroh://<endpoint>/<ipv4>:<port>` form
//!   real-IP shape — for the S8 first landing, presence is
//!   validated at parse time but not consulted at dial (the
//!   composition happens at the outer identity + WG peer level).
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
//! # Not yet wired (S8 first landing scope)
//!
//! This slice — the first of three commits — lands the type shells
//! only: [`Ipv4Cidr`], [`WireguardOverIrohPeer`], [`DialTarget`],
//! and [`parse_dial_target`]. The
//! `WireguardOverIrohTransportProvider` + boringtun handshake
//! composition + datagram send/recv loop land in the immediately
//! following commit; the loopback smoke test in the one after that.
//! See `docs/adr/0025-identity-addressed-transport.md` §Rollout §S8
//! for the full landed-vs-follow-up split.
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
    /// `wg-over-iroh://<endpoint-id>[/<allowed-ip-cidr>]` — carries the
    /// iroh peer's [`EndpointId`] and the optional inner CIDR the guest
    /// wants to reach through the tunnel. `inner_cidr` is parsed for
    /// validity but not consulted at dial time in the S8 first landing
    /// (see the crate-root docs for the follow-up split).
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
use wasmos_runtime::host_network::{
    BoxConnection, Connection, NetworkError, TransportProvider,
};

/// IP protocol number injected into the S8-first-landing internal-
/// shim IPv4 header wrapping each `Connection::send(bytes)`. `99`
/// is IANA-reserved for "any private encryption scheme" — the same
/// value the vanilla `wasmos-transport-wireguard` internal shim
/// uses so operators reading both cap tables see the same protocol
/// byte on the wire.
pub const WASMOS_BYTESTREAM_IP_PROTOCOL: u8 = 99;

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

/// Wall-clock timeout for the initial WG handshake. Mirrors the
/// vanilla `wasmos-transport-wireguard` timeout so peer operators
/// see consistent behavior across the two providers.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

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
            let DialTarget::WgOverIroh { endpoint_id, .. } = target;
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
    /// `boringtun::noise::Tunn::format_handshake_initiation` +
    /// `decapsulate`. Both must complete within [`HANDSHAKE_TIMEOUT`].
    async fn dial(
        endpoint: &iroh::Endpoint,
        static_private: x25519::StaticSecret,
        peer: WireguardOverIrohPeer,
        index: u32,
    ) -> Result<Self, NetworkError> {
        // (1) iroh QUIC transport handshake.
        let iroh_conn = time::timeout(
            HANDSHAKE_TIMEOUT,
            endpoint.connect(peer.endpoint_id, WG_OVER_IROH_ALPN),
        )
        .await
        .map_err(|_| {
            NetworkError::Transport("wg-over-iroh: iroh connect timed out".into())
        })?
        .map_err(|e| {
            NetworkError::Transport(format!("wg-over-iroh: iroh connect: {e}"))
        })?;

        // (2) WG Noise-IK handshake.
        let mut tunn = Tunn::new(
            static_private,
            peer.public_key,
            None, // no PSK
            None, // no persistent keepalive
            index,
            None, // no rate limiter — initiator role
        );

        // Format handshake init and send as one iroh datagram.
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

        // Await handshake response(s). boringtun's decapsulate may want
        // us to send a follow-up datagram (typically the initial keep-
        // alive); loop until it signals session established (the first
        // `WriteToNetwork` after our init is the response handler).
        let mut out_buf = vec![0u8; CIPHERTEXT_BUF_BYTES];
        let response_deadline = time::Instant::now() + HANDSHAKE_TIMEOUT;
        loop {
            let remaining = response_deadline
                .checked_duration_since(time::Instant::now())
                .ok_or_else(|| {
                    NetworkError::Transport("wg-over-iroh: handshake timed out".into())
                })?;
            let datagram = time::timeout(remaining, iroh_conn.read_datagram())
                .await
                .map_err(|_| {
                    NetworkError::Transport(
                        "wg-over-iroh: handshake response timeout".into(),
                    )
                })?
                .map_err(|e| {
                    NetworkError::Transport(format!("wg-over-iroh: read handshake: {e}"))
                })?;
            match tunn.decapsulate(None, &datagram, &mut out_buf) {
                TunnResult::WriteToNetwork(reply) => {
                    let reply_bytes = Bytes::copy_from_slice(reply);
                    iroh_conn.send_datagram(reply_bytes).map_err(|e| {
                        NetworkError::Transport(format!(
                            "wg-over-iroh: send handshake reply: {e}"
                        ))
                    })?;
                    // Session established — the first WriteToNetwork
                    // after our init is the response handler that also
                    // produced the initial keepalive.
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

        Ok(Self {
            tunn: Mutex::new(tunn),
            iroh_conn,
            target_endpoint: peer.endpoint_id,
        })
    }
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

/// Write a minimal 20-byte IPv4 header covering `payload_len` bytes of
/// payload into `dst`. Fields match the vanilla WG internal shim so
/// operators reading either provider's wire format see the same
/// structure. See `wasmos-transport-wireguard::write_ipv4_header` for
/// the field-by-field rationale (protocol = 99 IANA private-use,
/// src/dst = 0.0.0.0, zero header checksum — boringtun does NOT
/// validate IPv4 header checksums in `validate_decapsulated_packet`).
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
        } = target;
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
        } = target;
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
        } = target;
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
