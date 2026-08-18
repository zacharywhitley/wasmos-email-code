# `wasmos-transport-iroh-relay`

ADR-0025 §Wasm-hosted relay / §Rollout S7 scaffold: a `wasm32-wasip2`
cdylib that (eventually) implements the iroh DERP relay protocol as
an ordinary wasmos guest.

Runs on any wasmos instance the fabric elects — browser tabs, edge
nodes, or dedicated relay nodes — so the mesh's relay tier is itself
a wasmos scheduling problem rather than an infrastructure one. See
[`docs/adr/ADR-0025-identity-addressed-transport.md`](../../docs/adr/ADR-0025-identity-addressed-transport.md)
§Wasm-hosted relay for the full rationale.

## Where it fits

Just another guest component:

- **Same substrate.** Chronos schedules it. ADR-0016 audits it.
  ADR-0012 cap-strings identify it. Same deploy, same observability,
  same identity story as every other wasmos workload.
- **Browser lane closes cleanly.** A browser tab hosting a wasmos
  instance can serve as a fallback relay for other browser tabs on
  the same DERP mesh, without any native process in the loop.
- **Elastic relay tier.** Chronos spins relays up on nodes with
  spare capacity and reaps them under load. The relay tier is a
  wasmos scheduling problem, not an infrastructure one.

Deployment shape: a node opts into being a relay by listing this
workload in its boot JSON `deployments[]` alongside any other guest
workloads. Nothing runtime-side knows about relays specifically —
they are workloads that happen to speak DERP.

## Component world

```wit
world iroh-relay {
    import wasmos:host/network;   // to accept inbound peer streams
    import wasmos:host/timers;    // for connection keepalives
    import wasi:sockets/tcp;      // fallback for pure-TCP DERP peers
    export wasmos:transport/relay-control;
}
```

Exact source: [`wit/world.wit`](wit/world.wit). Import interfaces
vendored under [`wit/deps/`](wit/deps/). The exported
`wasmos:transport/relay-control` interface is authored fresh in this
crate — see
[`wit/deps/wasmos-transport/relay-control.wit`](wit/deps/wasmos-transport/relay-control.wit).

## S7 status: shape only

This landing is deliberately **scaffold-only**. The Cargo manifest,
WIT world, exported interface, and Rust module layout are in place;
the actual DERP forwarding logic is stubbed (`todo!()` at every
wire-facing entry point).

**What compiles.** `cargo check` (native) compiles the scaffold — the
native-only [`RelayCore`](src/lib.rs) type wired around the
(deferred) `iroh-relay` server handle.

**What does NOT compile (or is deferred).**

- `wit_bindgen::generate!` — NOT invoked. The world imports
  `wasi:sockets/tcp`, and the full `wasi-sockets` vendor tree is not
  under [`wit/deps/`](wit/deps/) in this landing. Bindgen would
  refuse to resolve the import.
- `cargo check --target wasm32-wasip2` — compiles the crate's empty
  wasm module, but does NOT link any real relay logic. See §S7
  blockers.
- `iroh-relay` on wasm — its transitive graph (`quinn`, `rustls`,
  `tokio` multi-thread + net) does not build for `wasm32-wasip2`
  today.

## S7 blockers

Concrete gaps that keep the guest logic from being real:

1. **`iroh-relay` transitive graph.** The crate pulls `quinn`
   (assumes UDP socket API WASI does not expose), `rustls`
   (requires `ring`/`aws-lc-rs` ISA intrinsics missing on wasm),
   and `tokio` with `rt-multi-thread` + `net` (WASI has no true
   epoll primitive). Landing a wasm-safe build requires either a
   platform gap close (WASI Preview 3 wasi-net + threads) or a
   forked `iroh-relay-core` that swaps `quinn` for a WASI-safe QUIC
   or drops QUIC entirely in favor of DERP-over-`wasmos:host/network`.
2. **Upstream TCP-fallback entry point.** `iroh-relay`'s
   `server::Server` owns its own listeners; there is no public API
   that lets an external `wasi:sockets/tcp` accept loop hand raw
   bytes into the relay's protocol state machine. Pure-TCP DERP
   peers therefore land on
   [`RelayCore::accept_tcp_fallback`](src/lib.rs) → returns
   `RelayError::TcpFallbackUnsupported`. Fixing this needs an
   upstream PR exposing a `spawn_from_stream(stream)`-style entry
   point (or a wasmos fork of iroh-relay that carries the patch).
3. **`wit/deps/wasi/sockets/` vendor tree missing.** The world
   declares `import wasi:sockets/tcp` but the vendor tree is not
   present, so `wit_bindgen::generate!` is deferred. Follow-up: add
   the vendored `wasi:sockets@0.2.x` WIT package (small, standard
   interface) and flip the `component` module to invoke bindgen in
   the shape [`crates/wasmos-chronos-guest`](../wasmos-chronos-guest)
   already uses.

## Build

Once the blockers close:

```sh
cargo build \
    --manifest-path crates/wasmos-transport-iroh-relay/Cargo.toml \
    --target wasm32-wasip2 \
    --release
```

Would produce `target/wasm32-wasip2/release/wasmos_transport_iroh_relay.wasm`.
Wrap into a component with `wasm-tools component new` before deploy.

Today `cargo check --target wasm32-wasip2` succeeds at the crate
scaffold level (empty cdylib) but does not link any real relay
logic — see §S7 blockers for what makes the difference.

## Isolation pattern

Own `[workspace]` root — excluded from the top-level
`wasmos-runtime` workspace's `members = ["crates/*"]` walk (see the
top-level `Cargo.toml` `[workspace.exclude]`). Same discipline as:

- `crates/wasmos-audit-provider/` — a `wasm32-wasip2` cdylib.
- `crates/wasmos-chronos-guest/` — a `wasm32-wasip2` cdylib.
- `crates/wasmos-chronos-openraft-store/` — an isolated crate whose
  sibling git deps would balloon `cargo check --workspace`.

Deliberately does NOT depend on `wasmos-runtime` — pulling it in
would trigger a workspace-wide rebuild every time this crate
compiles. Chronos-scheduler style: the crate is a leaf, and the
downstream embedder (whatever node hosts the relay) references it
by path.

## Dependency shape

Depends on `iroh-relay` (server-only surface) — **NOT** on `iroh`
(client surface). Per ADR-0025 §Wasm-hosted relay §Dependency shape:
a relay's job is bounded (accept, forward, ping); it never dials
peers, never hole-punches, never carries an `iroh-net` NodeId of its
own. Keeping the graph strictly server-only means the wasm build (once
platform gaps close) is a proper subset of the sibling
`wasmos-transport-iroh` client provider's build.

`iroh-relay` itself is currently declared under
`[target.'cfg(not(target_family = "wasm"))'.dependencies]` so
`cargo check --target wasm32-wasip2` does not trip on its transitive
graph before it can even parse this crate's own source. Flip it back
to unconditional `[dependencies]` when §S7 blockers §1 closes.

## Related

- [`docs/adr/ADR-0025-identity-addressed-transport.md`](../../docs/adr/ADR-0025-identity-addressed-transport.md) §Wasm-hosted relay + §Rollout S7 — the ADR this crate closes.
- `crates/wasmos-transport-iroh/` (not yet landed) — the S2 client-side provider, where `wasmos:host/network`'s `TransportProvider` implementation ships. This relay crate is its server-tier peer.
- `wit/deps/wasmos-host/network.wit` — the identity-addressed transport WIT this workload accepts peer streams on.
