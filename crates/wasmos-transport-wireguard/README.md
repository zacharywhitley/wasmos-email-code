# wasmos-transport-wireguard

ADR-0025 §Rollout **S6 landing** — a userspace-WireGuard
`TransportProvider` implementation for the identity-addressed
`wasmos:host/network` Layer-1 host capability.

Wraps [`boringtun`](https://github.com/cloudflare/boringtun) —
Cloudflare's userspace WireGuard — so a guest calling
`wasmos:host/network.connect("wireguard://<base64-pubkey>", "<protocol>")`
reaches the peer through a boringtun-driven noise tunnel over an
outer UDP socket. The guest never sees WireGuard vocabulary: peer
public keys, the noise state machine, and outer UDP frames all stay
host-side per ADR-0004's Layer-1 uniform discipline.

**Kernel-free by design.** No dependency on the Linux `wireguard`
kernel module, on `wg-quick`, or on the `wg` netlink surface. The
tunnel is a pure userspace state machine driven from the crate's own
`tokio::net::UdpSocket`, so a browser tab, edge worker, or any
wasmos embedder without `CAP_NET_ADMIN` can host it unchanged.

## Crate layout

- `src/lib.rs` — `WireguardTransportProvider` + `WireguardPeer` +
  `WireguardConnection`. The provider owns the local static private
  key + a peer table (public-key -> outer UDP endpoint); each
  connection wraps one `boringtun::noise::Tunn` + one UDP socket
  bound at dial time.
- `tests/roundtrip.rs` — smoke test: two providers in one process
  each register the other as a peer, one dials the other by cap-
  string, both sides drive the handshake to completion and pass a
  byte payload through the encapsulated tunnel.

## Identity mapping (S6)

The ADR-0012 cap-string grammar is transport-agnostic; individual
providers pick a URI-scheme sub-space they own. This crate claims
`wireguard://`:

```text
wireguard://<base64-pubkey>    # 32-byte x25519 static public key,
                               #   URL-safe base64 (`STANDARD_NO_PAD`
                               #   — the same alphabet `wg pubkey`
                               #   emits, without trailing `=`)
```

Anything that does not parse (missing `wireguard://` prefix, bad
base64, wrong key length) returns `None` from
`TransportProvider::dial`, so the `TransportRegistry` falls through
to the next registered provider (iroh, zenoh, http-tunnel-fallback,
...). A well-formed pubkey that this provider has never had
registered as a peer surfaces as
`NetworkError::Transport("wireguard: unknown peer <pubkey>")` — the
registry short-circuits at that point per ADR-0025 §Decision (the
pubkey is a claim on the identity, and no other provider is going to
satisfy a WG-shaped dial).

## Wiring recipe

Downstream embedders that want WireGuard add this crate as a path
dep and register a `WireguardTransportProvider` on their
`TransportRegistry` at bootstrap, along with the peer table the
embedder can dial:

```rust,ignore
use std::sync::Arc;
use boringtun::x25519::{PublicKey, StaticSecret};
use wasmos_runtime::host_network::TransportRegistry;
use wasmos_transport_wireguard::{
    WireguardPeer, WireguardTransportProvider,
};

let registry = TransportRegistry::new();

// 1. Our-side static private key. Persist this in the embedder's
//    secret store (`~/.wasmos/wg.key`, HSM, etc.) so peers dialling
//    us by our public key hit the same identity across restarts.
let our_secret: StaticSecret = load_or_generate_wg_secret()?;

let provider = WireguardTransportProvider::new(our_secret);
println!("dial me at {}", provider.identity()); // "wireguard://<base64-pubkey>"

// 2. Peer table. Every peer we want to be able to dial gets one
//    row: public key + current outer UDP endpoint + advertised
//    allowed-IPs (parity with wg-quick; enforcement is a follow-up,
//    see §Framing below).
provider.add_peer(WireguardPeer {
    public_key: peer_pubkey,
    endpoint:   "203.0.113.7:51820".parse()?,
    allowed_ips: vec!["10.99.0.2".parse()?],
});

registry.register(Arc::new(provider));
```

The registry then plugs into `HostState::with_host_network(...)` on
the runtime side (per ADR-0025 §Consequences); wiring the boot-
config to a specific provider list is a separate slice — this crate
is opt-in purely by whether the embedder path-deps it.

## Framing — byte-stream over an IP-packet substrate

**This is the design decision the ADR-0025 S6 reality-check flagged
in the task brief.** WireGuard is packet-oriented:
`boringtun::noise::Tunn` exposes `encapsulate(payload, dst)` /
`decapsulate(src_addr, datagram, dst)`, and the decapsulator
explicitly validates that every decrypted payload parses as an IPv4
or IPv6 packet (see `Tunn::validate_decapsulated_packet` — non-IP
payloads return `WireGuardError::InvalidPacket`).

The runtime-side `Connection` trait, on the other hand, is byte-
stream shaped: `send(&[u8]) -> Result<()>` /
`recv() -> Result<Vec<u8>>`. Bridging the two requires a framing
layer.

### S6 choice

Each `Connection::send(bytes)` synthesises a minimal 20-byte IPv4
header covering exactly `bytes.len() + 20` total bytes:

- Version = 4, IHL = 5 (no options — flat 20-byte header)
- Total length = 20 + `bytes.len()`, big-endian
- TTL = 64
- Protocol = **99** (IANA-reserved for "any private encryption
  scheme" — see [IANA IP protocol
  numbers](https://www.iana.org/assignments/protocol-numbers/))
- Src / Dst = `0.0.0.0` (allowed-IPs would refuse a real routing
  attempt; for the wasmos-internal byte-stream substrate that is the
  point — see below)
- Header checksum = 0 (boringtun does not validate IPv4 header
  checksums in `validate_decapsulated_packet`)

Each `Connection::recv()` strips the leading 20 bytes and returns
the remainder to the guest. Two peers using this provider on both
sides see the guest's byte payload as-is.

### Consequence: wasmos-internal only

This transport is **wasmos-internal only** at S6. A peer running
stock `wg` / `wg-quick` will treat our datagrams as IP protocol 99
with src/dst `0.0.0.0` and drop them at the allowed-IPs check. That
is fine — this is an identity-addressed transport across trusted
wasmos embedders, not a general-purpose WireGuard mesh member.

A follow-up sub-slice can decide whether to lift this to real IP
packet routing (a `wasmos:host/tun` cap the guest can emit true IP
packets through) or keep the current wasmos-internal shape and mint
a distinct URI scheme (`wg-internal://`) to signal the incompat
loudly.

### Alternative rejected

An alternative would have been "just don't call `decapsulate` and
route boringtun's session ciphers directly." That works but bypasses
boringtun's rate limiter, timer wheel, and session-rotation logic —
losing every reason we picked boringtun over rolling our own noise
state machine. The IPv4-header wrapper is the smallest change that
keeps the boringtun surface intact.

## Isolation rationale

Own `[workspace]` block + top-level `exclude` — same discipline
`wasmos-chronos-openraft-store` / `wasmos-transport-iroh` use.
`boringtun` transitively pulls `x25519-dalek`,
`chacha20poly1305`, `blake2`, `ring`, `ip_network_table`, and a
tokio-independent atomics graph. Letting that into `cargo check
--workspace` would balloon the top-level walk for anyone editing
`src/sql.rs` who neither wants nor imports the transport. Downstream
embedders that DO want WireGuard link this crate as a normal path
dep + register the provider at bootstrap.

Note: this crate DOES depend on `wasmos-runtime` (path dep back
into the outer workspace root) because it implements
`wasmos-runtime::host_network::TransportProvider` directly — same
arrow `wasmos-transport-iroh` uses. The runtime's compile cost
lands only on `cargo check` inside this crate; the top-level
workspace walk continues to see neither boringtun nor this crate.

Deliberately depends on `boringtun` (userspace WireGuard). Kernel-
WG (`wireguard` module + `wg` netlink) is out of scope — a hosted-
in-a-browser wasmos instance has no kernel WG surface, and the
whole point of ADR-0025's browser lane (§Rollout S5) is that
transports must run unmodified there.

## Running the smoke test

```
cd crates/wasmos-transport-wireguard
cargo test --test roundtrip -- --ignored --nocapture
```

The test is `#[ignore]`d by default because it binds two real UDP
sockets on loopback, which is fine for local runs but not something
CI should pay for on every workspace check.

## Deferred (see ADR-0025 §Open questions)

- **Real IP-packet routing.** The §Framing punt above wraps every
  send in a synthetic IPv4 header pointing at `0.0.0.0`. A follow-
  up slice that adds TUN-device egress or in-guest IP-packet
  routing would lift the framing to a proper `wasmos:host/tun`
  cap.
- **Peer discovery + roaming.** Peers are registered at bootstrap
  via `WireguardTransportProvider::add_peer` today; a peer whose
  outer UDP endpoint changes needs a fresh call. A follow-up wires
  in-band roaming updates (the responder observes the initiator's
  source IP + auto-updates its endpoint).
- **Persistent keepalive scheduling.** `Tunn::new` accepts a
  `persistent_keepalive` hint that boringtun surfaces via a timer
  event; the S6 slice passes `None` and does not run the timer
  wheel. Long-lived tunnels crossing stateful NATs will need a
  keepalive driver.
- **Rate-limiter sharing.** boringtun's `RateLimiter` can be shared
  across many `Tunn`s so a public-facing endpoint under handshake
  spam does not exhaust CPU. The S6 slice constructs a per-tunnel
  limiter by default. Follow-up plumbs a per-provider shared
  limiter.
- **Multi-stream framing.** WireGuard datagrams are single-stream;
  the `protocol` argument to `dial` is accepted and ignored today.
  Lifting multi-stream to the WIT (a `stream` sub-resource on
  `connection`) waits for a real consumer — same posture as
  wasmos-transport-iroh S2.
- **Identity revocation.** A cap-string that resolves to a peer
  pubkey today may be revoked tomorrow. A follow-up ties this into
  ADR-0011's grant-revocation semantics.
