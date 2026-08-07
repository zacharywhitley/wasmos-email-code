# wasmos-transport-http-tunnel

ADR-0025 §Rollout **S6 landing** (fallback provider) — WebSocket-over-
HTTPS implementation of the `TransportProvider` trait behind the
identity-addressed `wasmos:host/network` Layer-1 host capability.

Wraps [`tokio-tungstenite`](https://github.com/snapview/tokio-tungstenite)
so a guest calling
`wasmos:host/network.connect("wss://relay.example.com/wasmos-tunnel/<cap-string>", "<protocol>")`
reaches the peer through a WebSocket over TLS. The guest never sees
WebSocket vocabulary: upgrade handshakes, frame kinds, and TLS stay
host-side per ADR-0004's Layer-1 uniform discipline.

## Why a WebSocket fallback exists alongside iroh

iroh (S2) is the primary transport, but its `noq` QUIC-over-UDP wire
is blocked in a large fraction of production environments — corporate
proxies, hotel Wi-Fi, restrictive NAT boxes, and browser sandboxes
that permit only HTTPS + WebSocket egress. This provider is the
"everyone can reach it" fallback: WebSocket-over-HTTPS survives every
network path where `curl https://example.com` succeeds. It is not a
replacement for iroh; it is a fallback for hostile network
environments.

Registry match order (per ADR-0025 §Decision) is bootstrap-declared:
an embedder that wants "iroh where it works, this fallback everywhere
else" registers `IrohTransportProvider` first and
`HttpTunnelTransportProvider` second — the registry falls through to
the tunnel provider when the identity does not parse as `iroh://…`.

## Crate layout

- `src/lib.rs` — `HttpTunnelTransportProvider` +
  `HttpTunnelConnection`. The provider owns the config (optional
  relay base URL); the connection wraps a single
  `WebSocketStream<MaybeTlsStream<TcpStream>>`, split into a send
  half + a recv half so the runtime-side `Connection` trait's `send`
  / `recv` / `close` verbs map through.
- `tests/roundtrip.rs` — hermetic smoke test: an in-process WebSocket
  echo server on a random loopback TCP port, dialled via the
  provider, byte-roundtripped, closed cleanly. No `#[ignore]` needed
  — the test is fully self-contained and does not touch the network.

## Identity mapping (S6)

The ADR-0012 cap-string grammar is transport-agnostic; individual
providers pick a URI-scheme sub-space they own. This crate claims
`wss://` (production) and `ws://` (loopback / test):

```text
wss://<host>[:<port>]/wasmos-tunnel/<cap-string>
                                      # dialed via connect_async against
                                      # the full URL as-is. The
                                      # `/wasmos-tunnel/` prefix is a
                                      # routing convention the relay
                                      # implements; this provider does
                                      # not police it — any well-formed
                                      # wss:// URL is dialed as given.

ws://<host>[:<port>]/<path>           # plain WebSocket, no TLS —
                                      # loopback + smoke-test use only,
                                      # never production.
```

Anything that does not parse as a `ws://` / `wss://` URL returns
`None` from `TransportProvider::dial`, so the `TransportRegistry`
falls through to the next registered provider. A well-formed URL that
then fails to connect surfaces as `NetworkError::Transport(<diagnostic>)`
— the registry short-circuits at that point per ADR-0025 §Decision.

## Protocol argument

The `protocol` argument to `wasmos:host/network.connect` is a free-
form label the guest and its peer agree on. This provider does NOT
map it into the WebSocket upgrade's `Sec-WebSocket-Protocol` header at
S6 — the tunnel relay is expected to route on the trailing cap-string
sub-path, and both peers see the guest's `protocol` label at the
application layer by convention. A follow-up sub-slice may hoist
`protocol` into the subprotocol header once a real consumer needs it.

## Wiring recipe

Downstream embedders that want the tunnel fallback add this crate as
a path dep and register the provider on their `TransportRegistry` at
bootstrap:

```rust,ignore
use std::sync::Arc;
use wasmos_runtime::host_network::TransportRegistry;
use wasmos_transport_http_tunnel::HttpTunnelTransportProvider;

let registry = TransportRegistry::new();

// If the embedder also wants iroh, register it FIRST so the tunnel
// only claims identities iroh declined:
// registry.register(Arc::new(wasmos_transport_iroh::IrohTransportProvider::bind().await?));

// Simplest path — no base URL. Every wss:// / ws:// cap-string
// dial is honoured; the identity carries the full WebSocket target.
let provider = HttpTunnelTransportProvider::new();
registry.register(Arc::new(provider));

// Or: record a relay endpoint for operator inspection. The base URL
// is not enforced against inbound identities at S6; it exists so an
// operator introspecting the provider knows which relay this instance
// is configured to prefer.
let provider = HttpTunnelTransportProvider::with_base_url(
    "https://relay.example.com/",
)?;
registry.register(Arc::new(provider));
```

The registry then plugs into `HostState::with_host_network(...)` on
the runtime side (per ADR-0025 §Consequences); wiring the boot config
to a specific provider list is a separate slice — this crate is opt-
in purely by whether the embedder path-deps it.

## Honest limitations

- **Requires a publicly-reachable HTTPS relay.** Unlike iroh, there
  is no hole-punching / DERP fallback baked in. The two peers must
  dial a mutually-visible endpoint the operator has stood up (or that
  a browser-lane embedder has already provisioned).
- **~50 ms latency penalty** relative to iroh's direct QUIC path,
  assuming a nearby relay. Two extra network hops (client → relay,
  relay → target) plus WebSocket framing overhead vs raw QUIC.
- **Message-framed, not byte-streamed.** WebSocket delivers whole
  messages, not byte streams — one `send` produces one binary frame
  the peer receives via one `recv`. The ADR-0025 `Connection` trait
  documents `recv` chunk boundaries as provider-defined, so this is
  contract-compliant, but a guest-side consumer expecting byte-stream
  semantics needs its own framing.
- **Fallback, not primary.** This is a `curl-can-reach-everything`
  path, not the fast path. Registry order should place it after
  every direct-path provider.
- **Grant check + audit** ride the runtime-side gate on `connect`
  (ADR-0025 §Rollout S3 landed in `src/host_network.rs`), NOT this
  crate. Any provider is only reached after the authority has issued
  `Decision::Permit`.

## Isolation rationale

Own `[workspace]` block + top-level `exclude` — same discipline
`wasmos-transport-iroh` / `wasmos-chronos-openraft-store` /
`wasmos-chronos-admin-client` use. `tokio-tungstenite` transitively
pulls `tungstenite`, `httparse`, `sha1`, `base64`, and (with the
`rustls-tls-webpki-roots` feature this crate enables so `wss://`
works out of the box) `rustls` + `webpki-roots`. Letting that graph
into `cargo check --workspace` would balloon the top-level walk for
anyone editing `src/sql.rs` who neither wants nor imports the
transport. Downstream embedders that DO want the tunnel fallback
link this crate as a normal path dep + register the provider at
bootstrap.

Note: this crate DOES depend on `wasmos-runtime` (path dep back into
the outer workspace root) because it implements
`wasmos-runtime::host_network::TransportProvider` directly. The
runtime's compile cost pays only when someone runs `cargo check`
inside this crate — the top-level workspace walk continues to see
neither tokio-tungstenite nor this crate.

## Running the smoke test

```
cd crates/wasmos-transport-http-tunnel
cargo test --test roundtrip
```

The test binds a random loopback TCP port and stands up an in-process
WebSocket echo server; no external network, no `#[ignore]`. Runs in
under a second.

## Deferred (see ADR-0025 §Open questions)

- **Multi-stream framing.** WebSocket carries one bidirectional
  message stream per connection; lifting multi-stream to the WIT (a
  `stream` sub-resource on `connection`) waits for a real consumer.
- **Relay-side implementation.** This crate is the dialer only; the
  relay endpoint (native Rust axum service, Cloudflare Workers
  script, or wasm-hosted guest workload) ships in a follow-up sub-
  slice.
- **Custom TLS trust anchors.** The `rustls-tls-webpki-roots`
  feature ships the Mozilla root set; overriding it needs a
  `Connector`-style seam plumbed through
  `connect_async_tls_with_config`. Not needed for public-relay
  fallback but useful for self-hosted relays behind a private CA.
