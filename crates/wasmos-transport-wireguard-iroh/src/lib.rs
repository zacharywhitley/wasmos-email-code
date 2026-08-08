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
//! This module is the scaffold — public URI constants + module
//! docs — and lands *before* the code that consumes them so the
//! `[workspace]` isolation entry can go on main first. The
//! `WireguardOverIrohTransportProvider` struct, iroh handshake +
//! boringtun handshake composition, datagram send/recv loop, and
//! loopback smoke test land in the follow-up commit. See
//! `docs/adr/0025-identity-addressed-transport.md` §Rollout §S8 for
//! the full landed-vs-follow-up split.
//!
//! [`wasmos:host-network/connect`]: https://
//! [`wasmos-transport-iroh`]: https://
//! [`wasmos-transport-wireguard`]: https://

#![warn(missing_docs)]
#![warn(clippy::pedantic)]
#![forbid(unsafe_code)]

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
