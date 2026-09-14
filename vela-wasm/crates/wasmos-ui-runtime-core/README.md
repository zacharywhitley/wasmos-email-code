# wasmos-ui-runtime-core

Shared substrate for `wasmos:ui` hosts. Extracted from
[`wasmos-ui-runtime`] per [D-008 §3][d-008] so a process co-hosting
the session actor and the SSR render actor pays wasmtime engine
startup exactly once and shares one compiled-component cache.

Two crates depend on this one today:

* [`wasmos-ui-runtime`] — session-actor runtime for interactive views.
* [`wasmos-ui-ssr`] — one-shot render actor for pre-hydration HTML.

Both go through the same `EngineBuilder`, `LinkerBuilder`,
`ComponentCache`, `ComponentResolver`, and `CapabilityChecker` seams
so any future config change (memory limits, epoch interruption,
resource tables, ...) lives in one place.

## What lives here

* The `wasmtime::component::bindgen!` invocation for the `browser-ui`
  world and re-exports of every wire type. Both consumers speak the
  same WIT surface; extracting the bindgen keeps them in lockstep.
* `HostState` — the per-`Store` bag of host data (capability grant
  today, resource tables later).
* `EngineBuilder` / `LinkerBuilder` — construct a wasmtime `Engine`
  and `Linker<HostState>` with the component-model +
  component-model-async flags we require.
* `ComponentCache` — miss-coalescing cache over
  [`ComponentImplementation`](#the-componentimplementation-abstraction)
  values, keyed by resolver-ident string.
* `ComponentResolver` / `FilesystemResolver` — resolve an ident to
  `.wasm` bytes. Feeds the `Wasm` variant.
* `CapabilityChecker` / `AllowAll` / `CapabilityGrant` — mount-time
  authority gate.
* `RevocationChannel` / `RevocationSignal` / `RevocationReason` /
  `SessionId` / `NodeId` — the D-013 §Follows-from revocation channel
  (a `tokio::sync::watch` broadcast, one per `UiRuntime`, every session
  actor subscribes and filters by `SessionId`). See the
  [Revocation transport](#revocation-transport) section for the
  cross-node scaffolding that composes on top.
* `transport::RevocationTransport` / `InProcessRevocationTransport` —
  the transport-agnostic seam a Phase-5+ WasmOS-side broadcast overlay
  implements, plus a reference `tokio::mpsc`-backed pair for tests.
  See below.
* Error types shared across both consumers: `BuildError`,
  `ResolveError`, `DenialReason`, `RuntimeError`, `ShutdownError`,
  `TransportError` / `TransportErrorKind` (revocation-transport
  failures).

## The `ComponentImplementation` abstraction

[D-019] says WIT is the contract; WebAssembly is one implementation
strategy among several. Post-D-019 the registry the two consumer
crates share (`ComponentCache`) holds a polymorphic
`ComponentImplementation` value, not a raw compiled Wasm component:

```rust
pub enum ComponentImplementation {
    /// Portable Wasm Component Model artefact.
    Wasm(Arc<wasmtime::component::Component>),
    /// Rust host implementation dispatched by direct trait call.
    Host(Arc<dyn HostComponent>),
    /// Remote implementation reached over a transport (placeholder).
    Remote(Arc<dyn RemoteComponent>),
}
```

The three variants mirror the JS-side union in
`packages/host-component/src/types.ts`. A consumer that asks the
registry for `wasmos:log/log@0.1.0` doesn't know or care which of
the three answers.

* **`Wasm`** is the status-quo path since Phase 1 — a
  `wasmtime::component::Component` instantiated on the shared
  engine. Both `wasmos-ui-runtime`'s session actor and
  `wasmos-ui-ssr`'s render actor use exactly this path; behaviour is
  byte-identical to the pre-D-019 shape.
* **`Host`** is a Rust struct implementing `HostComponent` that
  answers WIT calls directly in the runtime process. **Not
  JavaScript** — a JS-shaped Vela extension lives on the JS side
  (`@wasmos/host-component`). A future "run JS in a Rust process"
  story would use componentize-js as a wasm sidecar and surface as
  another `Wasm` variant, not `Host`.
* **`Remote`** is a placeholder — trait declaration + no-op test-only
  impl. The Phase-4+ transport landing will decide the wire and fill
  in the invoke surface.

The invocation surface for `HostComponent` is a small value shape
that pulls no new dependencies:

```rust
pub enum HostValue {
    Null,
    Bool(bool),
    S64(i64),
    F64(f64),
    Str(String),
    List(Vec<HostValue>),
    Record(Vec<(String, HostValue)>),
}

pub enum ComponentError {
    MethodNotFound(String),
    InvalidArgs { method: String, reason: String },
    Internal(String),
    Transport(String),
}
```

A future generator target with richer WIT-value fidelity can adapt
its own value type to `HostValue` or use its own seam directly; this
shape is what the abstraction ships with by default.

### Registering + resolving

```rust
use std::sync::Arc;
use wasmos_ui_runtime_core::{ComponentCache, HostComponent};

let cache = ComponentCache::new();

// Pre-register a Host-variant implementation:
let my_host: Arc<dyn HostComponent> = /* ... */;
cache.register_host("wasmos:log/log@0.1.0", my_host).await;

// Resolve the polymorphic value:
let impl_ = cache.resolve(&engine, &resolver, "wasmos:log/log@0.1.0").await?;

match &*impl_ {
    ComponentImplementation::Wasm(component) => { /* wasmtime path */ }
    ComponentImplementation::Host(host) => { /* trait dispatch */ }
    ComponentImplementation::Remote(remote) => { /* transport dispatch */ }
}
```

Pre-registered `Host` / `Remote` entries short-circuit the resolver;
missing idents fall through to `resolver` and produce a `Wasm`
variant on successful compile. `get_or_compile` (returning
`Arc<Component>`) is preserved for pre-D-019 callers and surfaces a
clear, variant-named error if a caller has pre-registered a non-Wasm
variant under the same ident.

### Dispatching in the two consumer crates

Today the session actor (`wasmos-ui-runtime`) and the render actor
(`wasmos-ui-ssr`) both dispatch on the variant:

* `Wasm` — exactly the pre-D-019 path: `linker.instantiate_pre` on
  the compiled component, spawn the session / render actor.
* `Host` — surface a `RuntimeError::internal` naming the trait's
  identifier. The seam is present so a Phase-4+ dispatcher can wire
  through without reshaping the public API.
* `Remote` — same, plus the endpoint.

The dispatch match is where the Phase-4+ story lands — either
teaching the existing actors to invoke `HostComponent::invoke`
alongside their wasmtime calls, or spinning up a parallel actor for
the `Host` / `Remote` variants and demultiplexing at the runtime
level. Neither shape is committed to today.

## Revocation transport

D-013 §Follows-from's revocation channel is a **single-process** bus —
a `tokio::sync::watch` inside one `UiRuntime` that every session actor
subscribes to. Multi-node revocation composes on top via a transport-
agnostic seam that lives here as [`transport::RevocationTransport`],
plus an in-process reference implementation
[`transport::InProcessRevocationTransport`] used by tests.

```rust
use std::sync::Arc;
use wasmos_ui_runtime_core::{
    InProcessRevocationTransport, RevocationTransport,
};

// Two runtimes on the same "cluster" (in-process reference impl —
// swap for a real overlay in a production embed):
let (side_a, side_b) = InProcessRevocationTransport::pair();
let transport_a: Arc<dyn RevocationTransport> = Arc::new(side_a);
let transport_b: Arc<dyn RevocationTransport> = Arc::new(side_b);
// ... hand each to a `UiRuntimeBuilder::with_revocation_transport(...)`.
```

The trait surface is deliberately small — three async methods on top
of `Send + Sync` bounds, with no `zenoh` / `tokio::net` / `hyper`
dependency at this layer:

* `publish(signal)` — the runtime calls this on every LOCAL revocation
  (fire-and-forget; failure logs via the audit sink and does NOT
  block the local bus).
* `subscribe_inbound(channel)` — spawned once at runtime construction;
  the transport injects peer-relayed signals back onto the local bus
  via `channel.revoke_with_origin(session_id, reason, Some(peer_id))`.
* `local_node_id()` — the `NodeId` used to stamp `origin` on outbound
  signals. Loop-detection rides on this: a signal that already
  carries an `origin` is NOT re-published by the runtime, so a
  two-node bus doesn't echo forever.

**Not shipped in this crate:** any real network-backed transport
(Zenoh pub/sub, gRPC stream, Redis channel are all valid backings and
all live cross-repo, Phase-5+); delivery guarantees beyond
"at-most-once, best-effort"; a WIT wire change (the wire's
`command-result::rejected(code, message)` variant already round-trips
the revocation code).

**Reference impl caveat:** `InProcessRevocationTransport` is NOT a
production transport. Its two-node topology, in-process addressability,
and unbounded `tokio::mpsc` queues are all wrong for a real cluster —
it exists to prove the trait shape is callable end-to-end and to give
downstream implementers a working template that spells out the
loop-detection wiring. See the module docs in
[`src/transport.rs`](./src/transport.rs) for the contract.

[d-008]: ../../docs/decisions.md#d-008
[D-019]: ../../docs/decisions.md#d-019
[`wasmos-ui-runtime`]: ../wasmos-ui-runtime
[`wasmos-ui-ssr`]: ../wasmos-ui-ssr
