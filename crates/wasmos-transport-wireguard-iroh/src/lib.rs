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
}
