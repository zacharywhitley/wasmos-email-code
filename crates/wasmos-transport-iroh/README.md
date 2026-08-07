# wasmos-transport-iroh

ADR-0025 §Rollout **S2 landing** — the first non-HTTP
`TransportProvider` implementation for the identity-addressed
`wasmos:host/network` Layer-1 host capability.

Wraps [`iroh`](https://github.com/n0-computer/iroh) — n0's QUIC-over-
UDP dialable-by-public-key transport — so a guest calling
`wasmos:host/network.connect("iroh://<endpoint-id>", "<protocol>")`
reaches the peer through iroh's hole-punched direct connection (with
DERP relay fallback for NAT / browser cases). The guest never sees
iroh vocabulary: `EndpointId`, ALPN, and QUIC stream types stay
host-side per ADR-0004's Layer-1 uniform discipline.

## Crate layout

- `src/lib.rs` — `IrohTransportProvider` + `IrohConnection`. The
  provider owns an `iroh::Endpoint`; the connection wraps one
  bidirectional QUIC stream (`open_bi` / `accept_bi` yields a
  `(SendStream, RecvStream)` pair) so the runtime-side `Connection`
  trait's `send` / `recv` / `close` verbs map through.
- `tests/roundtrip.rs` — smoke test: two endpoints in one process,
  shared `MemoryLookup` for offline address resolution, byte
  roundtrip via `provider.dial(...)`.

## Identity mapping (S2)

The ADR-0012 cap-string grammar is transport-agnostic; individual
providers pick a URI-scheme sub-space they own. This crate claims
`iroh://`:

```text
iroh://<endpoint-id>          # dialed via EndpointId (hex or z-base-32
                              #   — whatever iroh::EndpointId::from_str
                              #   accepts)
iroh://<endpoint-id>/<path>   # `<path>` is ignored at S2 — reserved
                              #   for a multi-stream follow-up
                              #   (see ADR-0025 §Open questions)
```

Anything that does not parse (missing `iroh://` prefix, malformed
endpoint id) returns `None` from `TransportProvider::dial`, so the
`TransportRegistry` falls through to the next registered provider
(zenoh, wireguard, http-tunnel-fallback, ...). A well-formed
identity that iroh then fails to reach surfaces as
`NetworkError::Transport(<diagnostic>)` — the registry short-
circuits at that point per ADR-0025 §Decision.

## Protocol argument (ALPN mapping)

The `protocol` argument to `wasmos:host/network.connect` is a free-
form label the guest and its peer agree on (`"chronos.replay/1"`,
`"kv.stream/1"`, ...). This provider maps it directly to iroh's
ALPN — the bytes of the string become the ALPN wire value. Peers
using this provider on both sides see the guest's protocol label
as-is.

## Wiring recipe

Downstream embedders that want iroh add this crate as a path dep and
register the provider on their `TransportRegistry` at bootstrap:

```rust,ignore
use std::sync::Arc;
use wasmos_runtime::host_network::TransportRegistry;
use wasmos_transport_iroh::IrohTransportProvider;

let registry = TransportRegistry::new();

// Simplest path — bind an endpoint with the n0 defaults (DNS-based
// address lookup + n0 relays).
let provider = IrohTransportProvider::bind().await?;
println!("dial me at {}", provider.identity());  // "iroh://<endpoint-id>"
registry.register(Arc::new(provider));

// Or: hand a fully-configured endpoint the embedder built itself,
// so it can pick its own crypto provider, relays, address-lookup
// service, and inbound ALPN list.
let endpoint: iroh::Endpoint = build_my_endpoint().await?;
registry.register(Arc::new(IrohTransportProvider::new(endpoint)));
```

The registry then plugs into `HostState::with_host_network(...)` on
the runtime side (per ADR-0025 §Consequences); wiring the boot-
config to a specific provider list is a separate slice — this crate
is opt-in purely by whether the embedder path-deps it.

## Isolation rationale

Own `[workspace]` block + top-level `exclude` — same discipline
`wasmos-chronos-openraft-store` / `wasmos-chronos-admin-client` /
`wasmos-chronos-girder-dispatcher` use. `iroh` transitively pulls
`noq` (n0's QUIC fork), `rustls` + `aws-lc-rs` or `ring`,
`iroh-relay`, `iroh-dns`, `iroh-base`, and a full set of tokio
timer / net / rt features. Letting that graph into `cargo check
--workspace` would balloon the top-level walk for anyone editing
`src/sql.rs` who neither wants nor imports the transport.
Downstream Chronos / daemon / node embedders that DO want iroh link
this crate as a normal path dep + register the provider at
bootstrap.

Note: this crate DOES depend on `wasmos-runtime` (path dep back
into the outer workspace root) because it implements
`wasmos-runtime::host_network::TransportProvider` directly. The
runtime's compile cost pays only when someone runs `cargo check`
inside this crate — the top-level workspace walk continues to see
neither iroh nor this crate.

Deliberately depends on `iroh` (client surface), NOT `iroh-relay`.
The S7 wasm-hosted iroh relay lives in a separate crate per
ADR-0025 §Wasm-hosted relay and takes `iroh-relay` (server-only)
directly.

## Running the smoke test

```
cd crates/wasmos-transport-iroh
cargo test --test roundtrip -- --ignored --nocapture
```

The test is `#[ignore]`d by default because it binds real UDP
sockets on loopback (no external network / DERP), which is fine for
local runs but not something CI should pay for on every workspace
check.

## Deferred (see ADR-0025 §Open questions)

- **Multi-stream framing.** iroh's `Connection` supports many
  concurrent bidirectional streams; S2 uses a single `open_bi` per
  dial. Lifting multi-stream to the WIT (a `stream` sub-resource
  on `connection`) waits for a real consumer — chronos replay is
  the likely first.
- **Provider match ordering.** The registry consults providers in
  bootstrap-declared order today. A scoring / negotiation layer is
  punted until two production providers are live.
- **Identity revocation.** A cap-string that resolves to an
  `EndpointId` today may be revoked tomorrow. The registry does
  not cache resolutions in S2; a follow-up ties this into
  ADR-0011's grant-revocation semantics.
