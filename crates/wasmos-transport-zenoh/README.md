# wasmos-transport-zenoh

ADR-0025 §Rollout **S6 landing** — a zenoh-backed
`TransportProvider` implementation for the identity-addressed
`wasmos:host/network` Layer-1 host capability. Sibling to
`wasmos-transport-iroh`; both crates implement the same
`wasmos_runtime::host_network::TransportProvider` trait and can be
registered side-by-side on a `TransportRegistry` at bootstrap.

Wraps [`zenoh`](https://zenoh.io) — Eclipse's zero-overhead
pub/sub/query protocol — so a guest calling
`wasmos:host/network.connect("zenoh://<keyexpr>", "<protocol>")`
reaches the peer through zenoh's routed key-expression addressing.
The guest never sees zenoh vocabulary: `KeyExpr`, `Session`, and
the pub/sub primitives stay host-side per ADR-0004's Layer-1
uniform discipline.

## Crate layout

- `src/lib.rs` — `ZenohTransportProvider` + `ZenohConnection`. The
  provider owns an `Arc<zenoh::Session>`; the connection wraps one
  publisher key-expression + one subscriber pair so the runtime-
  side `Connection` trait's `send` / `recv` / `close` verbs map
  through.
- `tests/roundtrip.rs` — smoke test: two zenoh peer sessions in
  one process, byte roundtrip via `provider.dial(...)`. Marked
  `#[ignore]` — see [Running the smoke test](#running-the-smoke-test).

## Identity mapping (S6)

The ADR-0012 cap-string grammar is transport-agnostic; individual
providers pick a URI-scheme sub-space they own. This crate claims
`zenoh://`:

```text
zenoh://<keyexpr>       # the substring after `zenoh://` is handed
                        #   to `zenoh::key_expr::KeyExpr::try_from`
                        #   verbatim; base for both send and recv
                        #   sub-keyexprs
```

Anything that does not parse (missing `zenoh://` prefix, malformed
key-expression) returns `None` from `TransportProvider::dial`, so
the `TransportRegistry` falls through to the next registered
provider (iroh, wireguard, http-tunnel-fallback, ...). A
well-formed identity whose subscriber declaration then fails
surfaces as `NetworkError::Transport(<diagnostic>)` — the registry
short-circuits at that point per ADR-0025 §Decision.

## Byte-stream mapping

Zenoh is natively pub/sub + query, not byte-stream. To satisfy the
ADR-0025 `Connection` trait's bidirectional send / recv verbs this
provider carves the base key-expression into two sub-keyexprs:

```text
<keyexpr>/c2s        # dialer → peer; dialer PUBLISHES here
<keyexpr>/s2c        # peer → dialer; dialer SUBSCRIBES here
```

The peer on the other side is expected to mirror the mapping
(subscribe on `.../c2s`, publish on `.../s2c`); the smoke test at
`tests/roundtrip.rs` demonstrates the pattern. This is a
provider-owned convention — the ADR-0025 WIT surface never
mentions either sub-keyexpr, and a follow-up may lift the split to
a configurable strategy if a real consumer needs it (see ADR-0025
§Open questions).

## Protocol argument

The `protocol` argument to `wasmos:host/network.connect` is
**currently ignored** by this provider. Zenoh has no direct
ALPN-style per-session protocol handshake. A follow-up may thread
`protocol` into the keyexpr suffix (`<keyexpr>/c2s/<protocol>`) or
a zenoh attachment; deferred to avoid picking a wire shape before
a real consumer surfaces. Peers relying on protocol-level
discrimination today should encode it in the base cap-string.

## Wiring recipe

Downstream embedders that want zenoh add this crate as a path dep
and register the provider on their `TransportRegistry` at
bootstrap:

```rust,ignore
use std::sync::Arc;
use wasmos_runtime::host_network::TransportRegistry;
use wasmos_transport_zenoh::ZenohTransportProvider;

let registry = TransportRegistry::new();

// Simplest path — open a peer-mode session with zenoh defaults.
let provider = ZenohTransportProvider::open().await?;
registry.register(Arc::new(provider));

// Or: hand a fully-configured session the embedder built itself,
// so it can pick its own mode / endpoints / discovery.
let session: Arc<zenoh::Session> =
    Arc::new(zenoh::open(my_config).await?);
registry.register(Arc::new(ZenohTransportProvider::new(session)));
```

The registry then plugs into `HostState::with_host_network(...)`
on the runtime side (per ADR-0025 §Consequences). Wiring the boot-
config to a specific provider list is a separate slice — this
crate is opt-in purely by whether the embedder path-deps it.

## Isolation rationale

Own `[workspace]` block + top-level `exclude` — same discipline
`wasmos-chronos-openraft-store` / `wasmos-chronos-admin-client` /
`wasmos-chronos-girder-dispatcher` / `wasmos-transport-iroh` use.
`zenoh` transitively pulls the full `zenoh-transport` stack
(tokio, quinn, futures, socket2), `flume`, `serde_json`, and a
large graph of internal `zenoh-*` crates. Letting that graph into
`cargo check --workspace` would balloon the top-level walk for
anyone editing `src/sql.rs` who neither wants nor imports the
transport. Downstream node / daemon embedders that DO want zenoh
link this crate as a normal path dep + register the provider at
bootstrap.

Note: this crate DOES depend on `wasmos-runtime` (path dep back
into the outer workspace root) because it implements
`wasmos-runtime::host_network::TransportProvider` directly. The
runtime's compile cost pays only when someone runs `cargo check`
inside this crate — the top-level workspace walk continues to see
neither zenoh nor this crate.

Sibling crate `wasmos-chronos-zenoh-workers` also depends on
zenoh, but for a different purpose (worker discovery /
`MachineGraph`-driven placement) and uses a path dep into the
sibling `~/git/zenoh-wasm/upstream/zenoh` submodule rather than
crates.io. This transport-provider crate uses the crates.io
release (`zenoh = "1"`) directly per ADR-0025 §Rollout S6 — the
two crates are independent workspace roots and their zenoh
choices do not need to unify.

## Running the smoke test

```
cd crates/wasmos-transport-zenoh
cargo test --test roundtrip -- --ignored --nocapture
```

The test is `#[ignore]`d by default because zenoh's default peer-
mode discovery uses UDP multicast + gossip. Two peer sessions in
one process usually discover each other via loopback multicast on
a developer workstation, but CI environments and container
sandboxes frequently block it. Keeping the test `#[ignore]`d
keeps CI green while still leaving the assertion available for
local runs.

## Deferred (see ADR-0025 §Open questions)

- **Protocol argument threading.** Currently ignored; a follow-up
  may thread `protocol` into a keyexpr suffix or a zenoh
  attachment.
- **Multi-stream framing.** S6 uses a single c2s / s2c pair per
  dial; lifting multi-stream to the WIT waits for a real consumer.
- **Configurable c2s / s2c split.** The `/c2s` and `/s2c` suffix
  convention is provider-hard-coded; a follow-up may allow an
  embedder to pick their own suffix pair.
- **Session-shared close semantics.** `Connection::close` is a
  no-op today (subscriber undeclare fires on Drop). A follow-up
  may add a per-channel close signal via a dedicated "close"
  keyexpr.
