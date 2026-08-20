# ADR 0025 — Identity-addressed transport with iroh as first non-HTTP provider

- **Status:** Accepted (S1-S3, S6, S7, S8 landed per body; S4 continuity uplift + S5 browser lane pending on external substrates)
- **Date:** 2026-08-07
- **Supersedes:** —
- **Superseded by:** —
- **Related docs (this repo):**
  `docs/adr/ADR-0004-portable-adapter-owns-capability-semantics.md` (Layer-1 uniform `wasmos:host/*` — the discipline this ADR extends with a new primitive),
  `docs/adr/ADR-0012-capability-naming-grammar.md` (cap-string grammar that gives us the "identity" half of identity-addressed transport),
  `docs/adr/ADR-0022-cm-linker-sharing.md` (the wiring path any new Layer-1 cap must ride through; this ADR is gated on it),
  `docs/adr/ADR-0018-wasmos-host-invocation-context.md` (per-invocation identity + grants the transport will authenticate against),
  `wit/deps/wasmos-host/http.wit` + `wit/deps/wasmos-host/websocket.wit` + `wit/deps/wasmos-host/kv.wit` (the sibling Layer-1 interfaces this one joins),
  `crates/wasmos-chronos-openraft-store/Cargo.toml` (the isolated-workspace pattern the new transport crate must copy)
- **Related memory:** `wasmos-portability-pillar`

## Context

Every network primitive `wasmos:host/*` exposes today
(`http`, `websocket`, `kv`) is **location-addressed**: the guest hands
the host a URL, a socket address, or a bucket path, and the host
dials that specific endpoint. Two initiatives on the roadmap break
that model:

- **Continuity migration.** A running actor moves from node A to node
  B; the client's outstanding handle points at A's IP. Every
  location-addressed transport must invalidate + redial. There is no
  primitive that lets the client say "wherever this actor lives now."
- **The browser lane.** Browser-hosted wasmos instances have no
  stable IP, no inbound port, no NAT traversal. HTTP and WebSocket
  work only as client-initiated flows against a public endpoint. A
  browser cannot be `connect()`ed to today.

The cap-string grammar (ADR-0012) already gives us the vocabulary for
the identity side — `wasmos:actor/customer-123/cart` is a
well-formed cap-string, but nothing at the transport layer knows what
to do with it. Every existing host cap ends up decoding cap-strings
back to an origin-shaped tuple.

The obvious general shape is a **transport-agnostic host cap** that
takes an identity, resolves it via a pluggable provider, and returns
a byte-stream channel. iroh
(`https://iroh.computer`, `https://github.com/n0-computer/iroh`)
implements exactly that shape at the transport layer:
`NodeId → endpoint discovery → direct encrypted QUIC connection`,
with DERP relay fallback for the NAT/browser case. It is the first
credible non-HTTP transport that matches the wasmos capability
worldview end-to-end.

The failure mode to avoid is the mirror image: **iroh-shaped WIT**.
If `wasmos:host/network` mentions `node-id`, `derp`, or `alpn`, we
have baked one library's naming into the host boundary and violated
ADR-0004 — the guest becomes non-portable across transports. The
right shape is transport-agnostic verbs (`connect-by-identity`,
`send`, `recv`) with iroh living behind the trait as one provider
among several.

Three known options:

- **(A) Ship iroh-native WIT.** `wasmos:iroh/node` with `node-id`,
  `connect`, `send`, `recv`. Rejected — see §Rejected alternatives.
- **(B) Extend `wasmos:host/http` with an identity-URL scheme**
  (`iroh://<nodeid>/…`). Reuses the http surface; hides iroh under
  URL parsing. Viable but conflates request/response with byte-stream
  semantics.
- **(C) New `wasmos:host/network` cap** with identity-addressed
  connect + byte-stream verbs; iroh is the first provider under it.

## Decision

**Adopt Option (C).** Introduce `wasmos:host/network` as a new
Layer-1 host capability defining transport-agnostic
connect-by-identity + byte-stream verbs. Land iroh as the first
non-HTTP provider in a new isolated crate,
`wasmos-transport-iroh`, kept out of `cargo check --workspace` on
the `wasmos-chronos-openraft-store` pattern.

Concretely, the WIT surface (sketch):

```wit
// wit/deps/wasmos-host/network.wit
package wasmos:host;

interface network {
    /// Cap-string per ADR-0012. Format policing lives in the
    /// authority, not in guest-visible types.
    type identity = string;

    /// Transport-opaque handle. The host chooses which provider
    /// resolves `peer`; the guest never learns which.
    resource connection {
        send: func(data: list<u8>) -> result<_, network-error>;
        recv: func() -> result<list<u8>, network-error>;
        close: func();
    }

    variant network-error {
        unresolved,          // no provider claimed this identity
        unauthorized,        // grant missing or revoked
        transport(string),   // provider-level failure, opaque
        closed,
    }

    connect: func(peer: identity, protocol: string)
        -> result<connection, network-error>;
}
```

`protocol` is a free-form label the guest and its peer agree on
(`"chronos.replay/1"`, `"kv.stream/1"`). It is not a URL scheme; the
transport provider chooses whether to map it (e.g. iroh ALPN,
zenoh keyexpr) or ignore it.

The resolver seam lives host-side:

```rust
// crates/wasmos-runtime/src/net/registry.rs (sketch)
pub trait TransportProvider: Send + Sync + 'static {
    /// Return `Some(conn)` if this provider claims the identity,
    /// `None` to fall through to the next registered provider.
    fn dial(&self, peer: &str, protocol: &str)
        -> Option<Pin<Box<dyn Future<Output = Result<Connection, Error>> + Send>>>;
}
```

`RuntimeLinkerBuilder` (per ADR-0022) registers
`wasmos:host/network` and injects a `TransportRegistry` populated by
the bootstrap. The registry consults providers in order — iroh,
zenoh, wireguard, an HTTP-tunnel fallback — first match wins.

## Rationale

**Identity/location split falls out for free.** The guest hands the
host a cap-string. The registry resolves it however it likes today
(iroh direct connection) and however it likes after Continuity
migration (fresh endpoint, same identity). The guest never sees the
change. This is the primitive Continuity has been missing.

**No iroh vocabulary leaks into WIT.** Guests never see `node-id`,
`derp`, `alpn`, or `quic`. Replacing iroh with a hypothetical future
transport (`libp2p`, `pigeon`, an in-cluster shortcut) is a
provider-crate swap, not a WIT change or a guest recompile.
ADR-0004's Layer-1 discipline holds.

**Browser lane becomes coherent.** A browser-hosted wasmos instance
registers an iroh identity, joins the DERP mesh, and becomes
dialable by cap-string. Nothing about `wasmos:host/network`'s guest
API changes between native and browser lanes.

**Existing caps stay.** `wasmos:host/http` is not deprecated — HTTP is
still the right shape for request/response against public endpoints,
and it stays the right shape for external services. `network` is for
peer-to-peer + intra-fabric addressing where the URL model doesn't
fit.

**Iroh dep graph stays out of the workspace hot path.** iroh pulls
`quinn`, `rustls`, `iroh-net`, `iroh-relay`, and the DERP client;
that graph should never inflate `cargo check --workspace` for
someone editing `src/sql.rs`. The `wasmos-chronos-openraft-store`
pattern applies verbatim: isolated workspace-root exclude in the
top-level `Cargo.toml`, linked as a path dep by opt-in embedders.

### Pros and cons summary

| | Option A (iroh-native WIT) | Option B (URL scheme on http) | Option C (new `network` cap) |
|---|---|---|---|
| Portable across transports | No — locks WIT to iroh | Partial — URL parsing is a leaky abstraction | Yes |
| Continuity migration story | Only if you're on iroh | Only if you're on http+iroh | Yes, uniform |
| Refactor scope | Small (one WIT + one crate) | Small (extend http) | Medium (new WIT, new crate, new registry) |
| Guest surface bloat | +1 iroh-specific cap | 0 | +1 primitive cap |
| Provider-swap cost | Rewrite guests | Rewrite URL scheme | Config change |
| Adheres to ADR-0004 | No | Partial | Yes |

## Consequences

**New crate: `crates/wasmos-transport-iroh`.**
- Isolated workspace root — its own `[workspace]` block; excluded from
  the top-level `Cargo.toml` `[workspace] exclude` list on the
  `wasmos-chronos-openraft-store` model. Rationale documented in the
  exclude entry.
- Exposes one type — `IrohTransportProvider` — implementing
  `TransportProvider`. Owns the iroh endpoint lifecycle, DERP relay
  wiring, and cap-string ↔ `NodeId` mapping.
- Configured via a bootstrap JSON entry (`network.providers[]`),
  mirroring the `providers` array Task-22 already consumes for
  platform crates.

**Runtime side.**
- `crates/wasmos-runtime/src/net/` grows the `TransportRegistry` +
  `TransportProvider` trait + `wasmos:host/network` linker
  registration. `RuntimeLinkerBuilder` (ADR-0022) picks it up.
- No dep on `wasmos-transport-iroh` from `wasmos-runtime`.
  Embedders that want iroh add `wasmos-transport-iroh` as a path
  dep and register the provider at bootstrap.

**Capability authority.**
- New capability id `wasmos:host-network/connect` (ADR-0012 grammar-
  compliant), scoped by two named `Constraint` entries —
  `identity-pattern` (cap-string glob, `wasmos:actor/*/cart` etc.) and
  `protocol` (literal-or-`*`). Encoded as capability+constraints
  rather than a single scope token so the authority's existing
  `Constraint { key, value }` shape carries the pattern with no
  schema change.
- `CapabilityAuthority::check_network_connect(principal, peer,
  protocol)` walks matching grants (applying the standard
  revoke/expire filters) and returns a `Decision`. Called from the
  host impl, NOT from the registry — the registry stays a pure I/O
  seam with no `InvocationScope` or authority handle.
- **S3 extension.** Two sibling capability ids
  `wasmos:host-network/send` and `wasmos:host-network/recv` gate
  the per-op verbs on the `connection` resource. Same
  `identity-pattern` + `protocol` constraint keys — a well-formed
  grant on any of the three carries the same pair — so grant
  authors write the same scope they already wrote for connect,
  under a distinct capability id. Distinct ids let operators
  grant "may open" independently from "may write" or "may read"
  (a chatty write-only telemetry stream, an audit-log reader that
  never sends, etc.). Consumers call the specialised
  `check_network_send` / `check_network_recv` methods on the
  authority; the underlying walker is shared with
  `check_network_connect` so pattern matching, revoke / expire
  filtering, and deny-reason shape stay identical.

**Check-site (S3 as landed).**
- `network_wit::Host::connect` on `HostState` reads the ambient
  [`InvocationScope`] to derive the caller `Principal` (ADR-0018
  `producer` → `PrincipalKind::Component`; empty producer falls back
  to `Service("wasmos-runtime")`), consults the authority, then dials
  through the registry on `Decision::Permit`. This deviates from the
  original sketch (§Decision) that placed the check inside
  `TransportRegistry::dial`; the registry has no access to the
  ambient scope, so the check moved up one layer to the host impl,
  which already borrows `&mut self`.
- **Per-op checks on `send` / `recv` landed as the S3 extension.**
  The `HostConnection` impl in `src/host_network.rs` snapshots
  `peer` + `protocol` + `principal` + the authority + the audit
  sink onto the `HostNetworkConnection` resource at connect time.
  The first `send` (or `recv`) on that resource consults the
  authority via `check_network_send` (or `check_network_recv`);
  the decision — permit OR deny — is cached on the resource under
  a per-verb `Mutex<Option<Result<(), String>>>` and reused for
  every subsequent verb on the same connection. That keeps the
  authority round-trip off the hot path on a chatty exchange.

  The caching contract is deliberate on both axes:

  - **Revocation is not observed mid-connection.** A revoke
    landing on the send or recv grant while a connection is live
    is not seen until the connection is torn down + re-opened.
    This matches how most networking stacks treat capability
    revocation on a byte-stream API (TLS session tickets, SSH
    channels, etc.); re-authorising per byte-stream verb would
    turn every send/recv into an authority RPC. Operators that
    need immediate revocation drive it through the connection
    lifecycle (close the connection; the next `connect` will
    hit the revoked grant on the connect gate).
  - **Audit frequency splits by outcome.** The first check that
    seeds the cache emits one `wasmos.host.network.send` /
    `wasmos.host.network.recv` `Success` audit; subsequent cache
    hits emit nothing (a chatty session would otherwise flood the
    log). Denied outcomes emit on every attempt — a denied recv
    against a live connection means an attacker is probing, and
    the log wants the trail. This asymmetry is the same policy
    ADR-0016 §Emission cadence recommends for high-frequency
    verbs elsewhere in the stack.

**Continuity.**
- Continuity-migrated actors keep their cap-string identity. Clients
  reconnecting after a migration hit the same
  `network.connect(peer, protocol)` call site; the registry
  transparently dials the new location. Continuity does not need a
  network-aware layer of its own — the primitive absorbs the
  concern.

**Audit.**
- Every `network.connect` call emits exactly one
  `wasmos.host.network.connect` audit event (per ADR-0016) with
  `Outcome::Success` (accepted — stamped with peer, protocol,
  provider name(s), and matched grant id), `Outcome::Denied` (grant
  missing/revoked — emitted before the registry is touched, no
  provider info), or `Outcome::Failure` (post-permit transport error
  — stamped with the ADR-0025 `NetworkError` variant bucket, never
  the provider-internal diagnostic string).
- **S3 extension.** `send` and `recv` emit `wasmos.host.network.send`
  / `.recv` audit events with `Outcome::Success` on the first check
  that seeds the per-connection cache (fields: `peer`, `protocol`,
  `bytes`) and `Outcome::Denied` on every attempt against a missing
  or wrong-shaped grant (adds a `reason` field). The one-success-
  per-connection cadence is deliberate — a chatty exchange would
  otherwise flood the log; denied attempts stay unbatched because
  they are attacker signal. See "Check-site" for the reasoning.

**Browser lane.**
- `wasmos-transport-iroh` builds for `wasm32-unknown-unknown` (iroh
  1.0.3 sets a `wasm_browser` cfg alias in its `build.rs` and gates
  every native-only path behind it; `presets::N0` on wasm swaps
  direct-QUIC for PkarrResolver + n0 DERP mesh — real browser
  support, not a stub). Because `wasmos-runtime` itself doesn't
  build for `wasm32-unknown-unknown` (wasmtime + tokio-net + duckdb),
  the wasm lane vendors byte-for-byte shim types for
  `TransportProvider` / `Connection` / `NetworkError` in
  `src/wasm_shim.rs`; ADR-0025 §Consequences already contemplates
  the eventual trait-crate extraction. Host toolchain caveat on
  macOS: the wasm build needs Homebrew LLVM clang for `ring`'s C
  sources (`CC_wasm32_unknown_unknown=/opt/homebrew/opt/llvm/bin/clang`).

**S5/S6 API deviations landed on top of the guest-visible WIT.** The
WIT surface stays clean across providers, but each provider's own
config surface exposes real differences worth documenting so
consumers don't hit surprises:

- **`wasmos-transport-zenoh`** — the `protocol` argument on
  `connect(peer, protocol)` is ignored. Zenoh has no per-session
  protocol handshake (no ALPN analog); providers that need protocol
  gating must layer it above the byte stream. Byte-stream semantics
  are synthesised over pub/sub by declaring `<keyexpr>/c2s`
  (dialer→peer publish) + `<keyexpr>/s2c` (peer→dialer subscribe);
  peer must mirror. `Connection::close` is a no-op because the
  underlying zenoh session is shared across every connection the
  provider handed out.
- **`wasmos-transport-wireguard`** — the S6 landing wraps every
  payload in a minimal 20-byte IPv4 header (protocol=99, IANA
  private-use) so boringtun's mandatory packet validation passes.
  This is **wasmos-internal only** — a stock `wg-quick` peer drops
  the datagrams at the allowed-IPs check. The provider now offers
  two coexisting URI schemes so operators can pick the semantics
  they want per-peer:

  1. **`wireguard://<base64-pubkey>`** — the S6 internal shim.
     Byte-stream in, byte-stream out; framing is opaque; peer
     identity is the pubkey. Kept for wasmos-to-wasmos meshes where
     both ends run this provider and no external WG peer is in the
     path. No routing table lookup — the pubkey names the peer
     directly.
  2. **`wg-udp://<ipv4>:<port>`** — real IP-packet routing over
     UDP. The URI IS a real reachable address on the WG tunnel's
     inner network; the provider (a) resolves target IP → peer via
     cryptokey routing (`WireguardPeer.allowed_ips` CIDR match,
     longest-prefix-wins), (b) frames each `send(bytes)` as a real
     IPv4+UDP packet with `src=local_ip`, `dst=target_ip`,
     `dport=target_port`, and an ephemeral source port claimed
     once per connection, (c) computes real IPv4 + UDP checksums.
     A stock `wg-quick` peer on the other end sees a normal UDP
     datagram and delivers it to whatever userspace listener bound
     `<target_ip>:<port>` on the peer's TUN device.

  The two schemes register on the same
  `WireguardTransportProvider`; the URI parser dispatches by
  scheme prefix, and the `Connection` implementation is
  `enum WireguardConnection { Internal(...), UdpFlow(...) }` under
  one boringtun tunnel per peer. `WireguardTransportProvider::new`
  grows a required `local_ip: Ipv4Addr` field naming the
  provider's own address on the tunnel network (what stock WG
  calls the interface's IP); a wasmos-internal-only deployment
  can pass `Ipv4Addr::UNSPECIFIED` and never use `wg-udp://`, so
  the migration to a `local_ip`-carrying config is opt-in.

  Kernel-free by design (no `wg` netlink) so the browser lane
  works unchanged; on the browser lane `wg-udp://` is available
  provided the embedder supplies a `local_ip` (browser lanes
  typically bootstrap `local_ip` from the same config JSON that
  registers peers).

  **What `wg-udp://` does NOT do today.** No TCP support — a
  `wg-tcp://` sibling would need a userspace TCP stack (smoltcp
  is the natural pick) to synthesise the SYN/ACK/retransmit
  choreography inside the WG tunnel. Deferred to a follow-up
  slice; nothing in `wg-udp://`'s framing precludes the addition,
  and the cryptokey-routing peer-lookup logic is shared. No path
  MTU discovery — a payload > 1400 bytes returns
  `NetworkError::Transport("wireguard: payload N bytes exceeds
  single-datagram cap")` and guests are expected to shard. No
  ICMP forwarding — the provider only recognises UDP payloads on
  the recv side; a WG peer that responds with an ICMP
  unreachable is dropped silently. All three are deliberately
  scoped out to keep the framing slice small.
- **`wasmos-transport-http-tunnel`** — the identity is the direct
  `wss://<host>/wasmos-tunnel/<cap-string>` URL. No cap-string ↔
  URL translation table lives on the provider; the URL IS the cap-
  string. This is a fallback path for hostile network environments
  (corporate proxies, restrictive NAT, browser sandboxes) where
  iroh's QUIC-over-UDP is blocked — not a primary transport.

None of these leak into the guest WIT; they are all provider-side
choices under the uniform `wasmos:host/network` seam.

## Rollout

- **S1 — WIT + registry skeleton.** Add
  `wit/deps/wasmos-host/network.wit`. Land `TransportRegistry` +
  `TransportProvider` trait + a `NullTransport` provider that always
  returns `unresolved`. Wire it through `RuntimeLinkerBuilder`
  behind an off-by-default `network` feature. Gated on ADR-0022
  landing.
- **S2 — iroh provider (real).** New crate
  `wasmos-transport-iroh`; isolated workspace root. Implements
  `TransportProvider` against `iroh::Endpoint`. Ships a smoke test
  that dials from one process to another on loopback DERP.
- **S3 — grant scope + audit.** Extend capability authority with the
  `network.connect(identity-pattern, protocol)` scope. Every
  connect + send/recv passes through the authority; audit emits
  match ADR-0016. **Landed** — connect gate first, per-op send/recv
  gate + per-connection decision cache in the S3 extension. See
  §Consequences "Check-site" for the cache semantics + audit-
  frequency policy the extension carries.
- **S4 — Continuity uplift.** Continuity docs (out of tree today)
  reference `wasmos:host/network` as the migration-safe transport.
  A migrated actor's cap-string identity survives the move; clients
  observe zero API change.
- **S5 — browser lane.** `wasmos-transport-iroh` builds
  `wasm32-unknown-unknown` with DERP-only relay. Browser embedder
  registers the provider. End-to-end fixture: browser tab dials a
  native peer by cap-string.
- **S6 — additional providers.** zenoh, wireguard, http-tunnel-
  fallback as follow-up providers. No WIT change; each is a new
  isolated crate implementing `TransportProvider`. **Landed.**
  See §Consequences "S5/S6 API deviations" for the provider-side
  choices each surfaced (zenoh ignores `protocol`; wireguard uses
  a wasmos-internal IPv4 shim over boringtun; http-tunnel maps
  cap-string directly to a `wss://` URL).
- **S8 — WireGuard-over-iroh composition provider.** **Landed.**
  Isolated crate `wasmos-transport-wireguard-iroh` stacks the
  boringtun state machine on top of an iroh QUIC datagram substrate
  (not a stream — see below). Two coexisting URI schemes ship in
  the first landing:
  - `wg-over-iroh://<endpoint-id>` — internal-shim byte-stream form
    (protocol=99 synthetic IPv4 header; wasmos-internal only).
  - `wg-over-iroh-udp://<endpoint-id>/<ipv4>:<port>` — real IPv4+UDP
    form with proper header + pseudo-header checksums; a stock
    `wg-quick` peer accepts and routes it out its TUN device.

  Both share the outer iroh identity + WG Noise-IK handshake +
  boringtun state machine; only the guest-visible framing differs.
  Loopback roundtrip test (two iroh endpoints on Minimal preset +
  shared `MemoryLookup`) proves the two-Noise composition
  establishes end-to-end (0.16s wall-clock). 22 unit tests + 1
  ignored roundtrip = full green.

  Delivers three composable wins
  no single provider carries alone:

  1. **Layered enforcement.** iroh's `EndpointId` gates *who you
     can reach*; WireGuard's cryptokey routing (peer pubkey →
     allowed IPs) gates *what IP ranges each peer may carry*.
     Two orthogonal enforcement layers with a single grant surface
     (`wasmos:host-network/connect` + `send` + `recv`, same as
     every other provider).
  2. **NAT traversal for WireGuard.** Vanilla WG has no
     hole-punching beyond keepalive; iroh has DERP. A WG peer
     behind CGNAT is reachable through the DERP fallback for free.
  3. **Composition-thesis demonstrator.** The whole point of the
     registry seam in ADR-0025 is that providers *compose*. S8 is
     the smallest layering exercise that produces a genuinely new
     capability (identity-addressed WG endpoints) — everything
     else so far has been "one provider does one substrate".

  **URI grammar.**
  `wg-over-iroh://<iroh-endpoint-id>[/<allowed-ip-cidr>]`. The
  iroh endpoint id (Ed25519 pubkey) is the *outer* address the
  registry matches on and iroh dials against; the optional
  `allowed-ip-cidr` is the *inner* address a downstream WG peer
  will filter on via cryptokey routing. Grant matching on
  `identity-pattern` matches the whole URI as one cap-string per
  ADR-0012 grammar (segment-wise glob), so a policy like
  `wg-over-iroh://*/10.0.0.0/8` reads naturally.

  **Registry ordering rule.** First-match-wins by URI scheme
  prefix: `iroh://` → iroh, `wg://` → vanilla wireguard,
  `wg-over-iroh://` → this composition provider. Bootstrap
  registers them in whatever order the embedder cares about;
  distinct scheme prefixes mean the ordering only matters when
  two providers *both* claim a scheme, which is not the case
  here. This preserves the S1 "first match wins" contract without
  a scoring/negotiation layer (ADR-0025 §Open questions punts
  scoring until two providers claim the same scheme).

  **Substrate choice — datagram, not stream.** WireGuard expects
  an unreliable/reorderable substrate: its 64-bit counter in the
  data-frame header does its own anti-replay + reorder handling,
  and its cookie / handshake exchange assumes packets can drop.
  Layering WG frames on top of iroh's QUIC *stream* would double-
  pay for reliability — QUIC retransmits, then WG's counter
  rejects late arrivals as anti-replay. Iroh exposes 0-RTT
  unreliable datagrams (`Connection::send_datagram` /
  `read_datagram` on QUIC transport parameters
  `max_datagram_frame_size > 0`); those match UDP semantics
  exactly and are what S8 uses. Datagram MTU is bounded by the
  QUIC path MTU minus framing; the S8 provider surfaces MTU
  discovery back to the boringtun state machine so a
  guest-visible `NetworkError::PacketTooLarge` variant can fall
  out when the encapsulated payload overshoots.

  **Double-Noise cost.** iroh's transport does its own Noise
  handshake (X25519 ephemeral + long-term key), and WG does its
  own Noise handshake (Noise IK). Stacking them means both fire
  on each new session — a real ~1 RTT + crypto cost each. This
  is acceptable because (a) WG's Noise IK is the *authorization*
  layer S8 is buying, not redundant with iroh's transport auth,
  and (b) both handshakes amortise across a session's lifetime.
  Documented here so it does not surprise a benchmarker; not a
  reason to skip S8.

  **MTU stacking.** IP-over-WG-over-iroh-datagram-over-UDP shaves
  ~50 bytes off effective payload compared to bare UDP:
  - WG data frame: 32 bytes overhead.
  - iroh QUIC datagram: 3-9 bytes (short-header + connection id
    if the peer advertised one).
  - UDP+IP: ~28 bytes (v4) / ~48 bytes (v6).

  With a path MTU of 1500, the guest sees ~1420 bytes of useful
  payload per datagram. This is worse than vanilla WG-over-UDP
  (~1440) but not dramatically so; workloads that push near the
  MTU should be aware.

  **Interaction with the wg-internal:// framing decision.** The
  vanilla WG provider's open framing question (real IP routing
  vs the `wg-internal://` URI shim) is orthogonal — that's about
  how the WG provider surfaces its *own* addressing to guests.
  S8 sidesteps it for the wg-over-iroh composition: the outer
  URI is identity-addressed, and WG's cryptokey routing does its
  usual job on the inner address without needing a wasmos-facing
  IP-namespace decision. If real-IP routing lands later, S8
  gains a natural sibling URI (`wg-over-iroh://<ep>/<real-ip>`)
  without a schema change.

- **S7 — wasm-hosted iroh relay.** Ship a wasm component
  (`wasmos-transport-iroh-relay`) that implements the iroh DERP
  relay protocol as a guest workload. Runs on any wasmos instance
  the fabric elects — browser tabs, edge nodes, or dedicated
  relays — so the mesh's relay tier is itself a wasmos workload
  rather than an external service. See §Wasm-hosted relay.
  **Landed as native path + wasm-guest scaffold.** With
  `iroh-relay 1.0.3` on main, the earlier native-compile blocker
  (`curve25519-dalek 5.0.0-pre.1` → `digest::crypto_common` missing)
  is gone. `RelayCore::run(http_bind_addr)` now spawns a real
  `iroh_relay::server::Server`, stamps `started_monotonic_ns` on
  the stats snapshot, and races the supervisor's `join()` against
  a `tokio::sync::Notify` shutdown signal via `tokio::select!`.
  Two in-process smoke tests exercise spawn+shutdown and idempotent
  shutdown on a random loopback port. Feature stays off-by-default
  so a plain `cargo check --workspace` does not drag in the
  ~200-crate quinn/rustls/tokio dep graph the `server` feature
  pulls; embedders that actually run a relay enable
  `--features iroh-relay`.

  The wasm-guest path stays gated by the second blocker: the
  `quinn` + `rustls` + `tokio` multi-thread + `net` graph iroh-relay
  pulls does not build for `wasm32-wasip2`. Fix path: `wasi:sockets`
  maturation + a wasm-friendly QUIC stack, or a fork of
  `iroh-relay`'s server surface swapping out the tokio-mt runtime
  for a single-threaded wasi-compatible one. When that clears the
  guest module can call the same `RelayCore` verbatim — the
  spawn/select shape is portable.

## Wasm-hosted relay

iroh's DERP relay is a lightweight TCP+TLS server that (a) helps
peers discover each other and (b) forwards packets when direct
hole-punched connections fail. Every production iroh deployment
needs one somewhere. The natural place for it in wasmos is **as a
wasm workload**, not as a separate external service:

- **Same substrate.** The relay is just another guest component
  scheduled by chronos and audited by ADR-0016. No new operational
  surface — same deploy, same observability, same identity story as
  every other wasmos workload.
- **Browser lane closes cleanly.** A browser tab hosting a wasmos
  instance can serve as a fallback relay for other browser tabs on
  the same DERP mesh, without any native process in the loop. This
  is not achievable with a native-Rust iroh relay.
- **Elastic relay tier.** Chronos can spin relays up on nodes with
  spare capacity and reap them under load. The relay tier becomes a
  wasmos scheduling problem, not an infrastructure one.

**Shape.** New workload crate `wasmos-transport-iroh-relay` that
compiles to a component with the world:

```wit
world iroh-relay {
    import wasmos:host/network;   // to accept inbound peer streams
    import wasmos:host/timers;    // for connection keepalives
    import wasi:sockets/tcp;      // fallback for pure-TCP DERP peers
    export wasmos:transport/relay-control;
}
```

The relay component listens on the network cap for peer streams
carrying DERP framing, forwards them per the DERP wire protocol,
and exposes `relay-control` for the runtime to query relay stats,
signal shutdown, and coordinate handoff during migration.

**Dependency shape.** `wasmos-transport-iroh-relay` depends on the
`iroh-relay` crate (server-only surface), NOT on `iroh` (client
surface). That means the relay workload's dep graph is *smaller*
than the client provider's — no `iroh-net` client, no
hole-punching state machine. Same isolated-workspace pattern as
`wasmos-transport-iroh`.

**Bootstrap wiring.** A node's boot JSON opts into being a relay by
listing the relay workload under its `deployments[]` alongside any
other guest workloads. Nothing runtime-side knows about relays
specifically — they are workloads that happen to speak DERP.

## Rejected alternatives

- **Option A — iroh-native WIT.** Rejected: bakes iroh's data model
  (`NodeId`, `alpn`, `derp`) into the host boundary. Every guest
  recompiles on transport swap. Direct violation of ADR-0004's
  uniform Layer-1 discipline.
- **Option B — iroh URLs on `wasmos:host/http`.** Rejected: conflates
  request/response with byte-stream. HTTP verbs (method, headers,
  status) are wrong for a persistent bidirectional channel; the
  translation layer inside the http host would end up either
  degenerate (`POST /connect`) or a second interface in disguise.
- **"Make iroh the network stack."** Rejected: same failure Cloudflare
  hit forcing everything through one worldview. The registry seam
  keeps iroh as one provider under a uniform host cap — swappable
  and composable with zenoh/wireguard/http.
- **Put iroh directly in `wasmos-runtime`.** Rejected: quinn +
  rustls + DERP would inflate every `cargo check --workspace`.
  Isolated crate + explicit embedder opt-in per the
  `wasmos-chronos-openraft-store` model.
- **S8 alternative — refactor `wasmos-transport-wireguard` to take
  a `Datagram` substrate parameter.** Would let the existing WG
  provider carry either UDP or iroh datagrams by config, instead
  of a distinct `wasmos-transport-wireguard-iroh` crate. Rejected
  for the same reason S6 chose per-substrate crates over a mega-
  provider: the composed dep graphs are different (WG-over-iroh
  drags iroh's ~200-crate transitive closure into the WG crate;
  vanilla WG stays UDP-only), and the isolated-workspace pattern
  the ADR mandates for opt-in transports would erode. First-match
  routing on distinct URI schemes gives operators the same power
  without the coupling.

## Open questions

- **Stream multiplexing.** iroh's `connection` supports multiple
  bidirectional streams; the sketch's `connection` resource
  presents a single-stream view. Do we lift multi-stream to the WIT
  (a `stream` sub-resource on `connection`), or hide it behind
  provider-specific framing? Recommendation: single-stream in S2,
  add multi-stream in a follow-up once a real consumer needs it
  (chronos replay is the likely first).
- **Provider match ordering.** Registry consults providers in
  bootstrap-declared order today. Do we want a scoring/negotiation
  layer (fastest wins, most-recently-successful wins)? Punt until
  two production providers are live.
- **Identity revocation.** A cap-string that resolves to an iroh
  `NodeId` today may be revoked tomorrow. Does the registry cache
  resolutions, and if so, how does revocation invalidate the cache?
  Ties into ADR-0011's grant-revocation semantics; not blocking S1.
- **Interaction with `wasmos:host/websocket`.** Once `network` ships,
  is `websocket` still needed? Argument for keeping it: browser
  interop with legacy HTTP servers. Argument for retiring it:
  everything websocket does, `network` does with a cleaner surface.
  Recommend keeping websocket through S5; revisit at S6.
- **Bootstrap JSON schema.** `network.providers[]` needs a stable
  shape before S2 wires config. Draft:
  `{name, kind: "iroh"|"zenoh"|…, config: {…}}`. Fold into the
  Task-22 providers array or keep separate? Recommend separate —
  `providers` today is platform-capability providers; `network`
  providers are a different axis.
- **S8 datagram MTU discovery surface.** Guest-visible signalling
  when the encapsulated WG payload overshoots the iroh-datagram
  path MTU. Options: (a) new `NetworkError::PacketTooLarge(usize)`
  variant carrying the observed MTU so the guest can shard;
  (b) silent drop matching UDP's traditional don't-fragment
  behaviour, relying on the guest's own MSS clamping;
  (c) auto-fragment inside the S8 provider with a reassembly
  buffer on the peer side. Recommendation: (a) — surface the
  hard-limit to the guest and let WG-native workloads set their
  MSS accordingly. Punt to S8 implementation, not blocking on
  the ADR.
