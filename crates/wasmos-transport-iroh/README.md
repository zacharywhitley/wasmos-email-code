# wasmos-transport-iroh

ADR-0025 §Rollout **S2 landing** + **S5 browser lane** — the first
non-HTTP `TransportProvider` implementation for the identity-
addressed `wasmos:host/network` Layer-1 host capability, now
building for both native and `wasm32-unknown-unknown`.

Wraps [`iroh`](https://github.com/n0-computer/iroh) — n0's QUIC-over-
UDP dialable-by-public-key transport — so a guest calling
`wasmos:host/network.connect("iroh://<endpoint-id>", "<protocol>")`
reaches the peer through iroh's hole-punched direct connection (with
DERP relay fallback for NAT / browser cases). The guest never sees
iroh vocabulary: `EndpointId`, ALPN, and QUIC stream types stay
host-side per ADR-0004's Layer-1 uniform discipline.

## Crate layout

- `src/lib.rs` — target-split entrypoint. Native (`cfg(not(target_
  family = "wasm"))`) re-exports `IrohTransportProvider` +
  `IrohConnection` from `src/native.rs`; wasm re-exports the same
  names from `src/wasm.rs`. The URI-scheme constants and recv-
  chunk cap are shared.
- `src/native.rs` — native lane. Owns an `iroh::Endpoint` bound to
  a real UDP socket; implements
  `wasmos_runtime::host_network::TransportProvider` directly.
  Uses `tokio::sync::Mutex` for stream halves.
- `src/wasm.rs` — browser lane. Same struct/method shape as
  native but implements the shim trait from `src/wasm_shim.rs`
  (see below). Uses `RefCell` (single-threaded wasm) instead of
  `tokio::sync::Mutex`.
- `src/wasm_shim.rs` — local mirror of
  `wasmos_runtime::host_network::{TransportProvider, Connection,
  BoxConnection, NetworkError}`. Needed because `wasmos-runtime`
  transitively pulls wasmtime, tokio-net, duckdb, object_store,
  reqwest, tungstenite, and other native-only substrates that do
  not build for `wasm32-unknown-unknown`. See §Browser-lane
  design notes below.
- `tests/roundtrip.rs` — native smoke test: two endpoints in one
  process, shared `MemoryLookup` for offline address resolution,
  byte roundtrip via `provider.dial(...)`.
- `tests/browser_roundtrip.rs` — wasm smoke test:
  `#[wasm_bindgen_test]` shape-parity assertions (identity parse,
  URI-scheme constants, trait object-safety). Real DERP-relay
  byte-roundtrip fixture is deferred — see §Deferred below.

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

Note: the **native lane** DOES depend on `wasmos-runtime` (path dep
back into the outer workspace root) because it implements
`wasmos-runtime::host_network::TransportProvider` directly. The
runtime's compile cost pays only when someone runs `cargo check`
inside this crate — the top-level workspace walk continues to see
neither iroh nor this crate. The **wasm lane** target-gates that
dep off (`wasmos-runtime` does not build for
`wasm32-unknown-unknown`) and uses local shim types from
`src/wasm_shim.rs` — see §Browser-lane design notes below.

Deliberately depends on `iroh` (client surface), NOT `iroh-relay`.
The S7 wasm-hosted iroh relay lives in a separate crate per
ADR-0025 §Wasm-hosted relay and takes `iroh-relay` (server-only)
directly.

## Browser-lane design notes (S5)

**iroh's browser story is real, not spinner-only.** iroh 1.0.3 sets
a `wasm_browser` cfg alias in its `build.rs`
(`all(target_family = "wasm", target_os = "unknown")`) and gates
every native-only code path behind `#[cfg(not(wasm_browser))]`. On
wasm, `Endpoint::builder(presets::N0)` swaps the native direct-QUIC
socket for a PkarrResolver + n0 relay mesh (DERP-only). The
`Endpoint::connect` / `Connection::open_bi` / `SendStream::write_
all` / `RecvStream::read` surface stays identical across targets —
this crate's browser-lane provider just calls the same iroh methods
the native lane does.

**The one hard mismatch:** `wasmos-runtime` — the crate that
defines the native `TransportProvider` trait — does not build for
`wasm32-unknown-unknown`. Its transitive graph pulls wasmtime,
tokio-net, duckdb, object_store, reqwest, tungstenite, and a full
native wasi runtime. Every one is a hard blocker on wasm.

**Interim shape (S5):** `src/wasm_shim.rs` defines a byte-for-byte
mirror of `TransportProvider` / `Connection` / `BoxConnection` /
`NetworkError` locally. The wasm-lane `IrohTransportProvider`
implements this mirror trait. Downstream browser embedders link
the shim types directly for now.

**Follow-up:** ADR-0025 §Consequences already contemplates
extracting the trait into a standalone lightweight crate
(`wasmos-host-network-types` or similar). Once that lands, this
crate drops `src/wasm_shim.rs` and re-points the wasm lane at the
shared crate. No behavioural change — the shim's variant names and
method signatures already match the native trait exactly so the
migration is a mechanical import swap.

### Host-toolchain requirements

The wasm lane pulls `ring` (via `rustls` via `iroh`) which C-
compiles a handful of ASM-free crypto sources into a wasm32
target. That step needs a `clang` with wasm32 backend support. On
macOS the default `/usr/bin/clang` (Xcode's Apple clang) refuses
`--target=wasm32-unknown-unknown`; install Homebrew's LLVM
(`brew install llvm`) and point cc-rs at it:

```
export CC_wasm32_unknown_unknown=/opt/homebrew/opt/llvm/bin/clang
export AR_wasm32_unknown_unknown=/opt/homebrew/opt/llvm/bin/llvm-ar
```

Linux distributions ship a clang with wasm32 backend by default —
no env-var wrangling needed there. The `--cfg
getrandom_backend="wasm_js"` rustflag every wasm consumer of
`getrandom` 0.3 needs is set automatically by this crate's
`.cargo/config.toml`; a bare `cargo check --target
wasm32-unknown-unknown` from inside the crate directory picks it
up.

## Running the smoke tests

**Native (loopback, `#[ignore]`d):**

```
cd crates/wasmos-transport-iroh
cargo test --test roundtrip -- --ignored --nocapture
```

**Browser (wasm-pack + headless Firefox):**

```
cd crates/wasmos-transport-iroh
wasm-pack test --headless --firefox --release
```

The compile-clean check that lands S5:

```
cd crates/wasmos-transport-iroh
cargo check --target wasm32-unknown-unknown
```

The native test is `#[ignore]`d by default because it binds real
UDP sockets on loopback. The browser test suite runs only under
`--target wasm32-unknown-unknown` and asserts shape parity (identity
parse, URI-scheme constants, trait object-safety). A real
DERP-relay byte-roundtrip fixture inside a headless browser is
deferred — see §Deferred.

## Deferred (see ADR-0025 §Open questions)

- **Browser-lane end-to-end fixture.** ADR-0025 §Rollout S5 also
  names "End-to-end fixture: browser tab dials a native peer by
  cap-string" as part of the S5 slice. Landing that inside a
  `wasm_bindgen_test --headless` runner requires either a
  Testcontainers-orchestrated n0 relay + a native peer subprocess
  the wasm test can dial, or a mocked in-memory
  `iroh::address_lookup::MemoryLookup` shared between a wasm
  client and a native server across process boundaries — both are
  fixture-orchestration slices sequenced after this compile-clean
  landing.
- **Shared trait crate.** See §Browser-lane design notes — the
  wasm-lane shim types collapse into a single shared crate once
  the trait extraction ADR-0025 §Consequences contemplates lands.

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
