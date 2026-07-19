# FC-0015 — Broker Registry

- **Status:** Draft, pending real-user validation (see [spec/README.md § RFC status designations](README.md#rfc-status-designations))
- **Version:** 0.1
- **Depends on:** FC-0010, FC-0011
- **Enables:** FC-0012 (phase 6 broker discovery)

## Abstract

This document specifies the **broker registry**: a runtime-side index
that maps a WIT interface identity (`interface-id`) to the concrete
broker implementation (`Arc<dyn Broker>`) that materialises grants for
that interface.

FC-0010 § Root interface calls for the runtime to answer, at every
authorised grant materialisation, the question "which broker owns this
interface-id?". FC-0015 formalises the small data structure that
answers it: a fail-fast `interface-id → Arc<dyn Broker>` map with
structured lookup errors and deterministic diagnostics.

The registry deliberately says nothing about *how* the broker
materialises the interface — that is FC-0010 § Typed brokers plus
FC-0011 vocabulary. It only fixes the shape of the lookup surface.

## Motivation

The reference runtime's current start-up code hand-instantiates each
broker and hard-codes the `interface-id → broker` mapping inline. That
was fine while the set of shipping brokers was small and fixed
(`fc-broker-fs`, `fc-broker-http`, `fc-broker-attenuation`), but the
shape hits three walls as the ecosystem grows:

- **Embedder extensibility.** A runtime embedder that wants to ship a
  broker for `wasi:sockets` (or a proprietary interface not in the
  FC-0011 catalogue) currently has to fork the runtime. A registry
  makes broker injection a data operation — build a `BrokerRegistry`,
  hand it to the runtime.
- **Unit-testing broker lookup.** Today the lookup logic and the
  broker construction are fused in one function; a test that just
  wants to verify "unknown interface returns a structured error" has
  to build every broker's real dependencies. Splitting lookup out
  makes it independently testable.
- **Guest-side discovery.** FC-0010 § Root interface envisions guests
  eventually querying which brokers are wired up (for capability
  reflection). That needs a first-class "known interfaces" surface.
  The registry provides it.

The registry itself is not novel — Component Model runtimes routinely
build such maps. FC-0015 pins the shape so it is one thing across
FortuneCookie runtimes rather than every runtime's private detail.

## Interface

The normative Rust implementation is
`runtime/crates/fc-broker-registry`. This section describes the
observable interface — the type shapes an FC-0015-conforming
implementation exposes, regardless of language.

### `Broker`

A minimal marker trait: a broker is anything that can name the
interface it owns.

```rust
pub trait Broker: Send + Sync + 'static {
    fn interface_id(&self) -> &InterfaceId;
}
```

The trait is deliberately narrow. Richer per-interface contracts
(`filesystem-broker::grant-directory`, `http-broker::grant-outgoing-http`,
...) live in their own traits per FC-0010 § Typed brokers; the
registry only needs to answer "who owns this interface?". A real
broker implementation will typically implement both this trait and the
richer typed-broker contract for its interface.

The `Send + Sync + 'static` bounds are load-bearing: the registry
stores `Arc<dyn Broker>` and is designed to be shared across threads
on the runtime's hot request path.

### `BrokerRegistry`

An index from `InterfaceId` to `Arc<dyn Broker>` with three operations:

```rust
impl BrokerRegistry {
    pub fn new() -> Self;
    pub fn register(&mut self, broker: Arc<dyn Broker>) -> Result<(), RegistryError>;
    pub fn get(&self, iface: &InterfaceId) -> Option<Arc<dyn Broker>>;
    pub fn get_or_error(&self, iface: &InterfaceId) -> Result<Arc<dyn Broker>, RegistryError>;
    pub fn known_interfaces(&self) -> Vec<InterfaceId>;
}
```

- `register` inserts a broker under its declared `interface_id()`.
  Registration is **fail-fast**: a second registration under the same
  canonical interface-id returns
  `RegistryError::DuplicateInterface` and leaves the incumbent
  registration untouched. A caller that legitimately wants to replace
  a broker must drop and rebuild the registry.
- `get` returns `Option<Arc<dyn Broker>>` for the fast path where a
  missing broker is a legitimate soft outcome (probing, capability
  reflection).
- `get_or_error` returns `Result<Arc<dyn Broker>, RegistryError>` for
  the strict path where a missing broker is a diagnostic-worthy
  failure. The `UnknownInterface` variant carries both the
  interface-id that was requested and every interface-id currently
  known to the registry, so a single call surfaces the full error
  message with no additional round-trip.
- `known_interfaces` returns every registered interface-id in
  bytewise-sorted order of its canonical rendering.

Interface identity is compared by the canonical
`namespace:package/interface@version` string. This matches how the
runtime and the audit trail already index brokers, and it avoids any
ambiguity about `PartialEq` or `Hash` semantics on the interface-id
struct.

### `RegistryError`

```rust
pub enum RegistryError {
    DuplicateInterface(InterfaceId),
    UnknownInterface {
        requested: InterfaceId,
        known: Vec<InterfaceId>,
    },
}
```

- `DuplicateInterface` carries the offending id so the error message
  is self-contained.
- `UnknownInterface` carries the requested id **and** the sorted list
  of every registered interface — enough for the error to render as
  "no broker registered for interface X; known interfaces: [A, B, C]"
  without a second call to the registry. The list is sorted (see
  § Ordering guarantees) so the message is deterministic across
  runs.

Both variants implement `Display` such that stringifying the error
produces a message operators can copy into a bug report.

## Ordering guarantees

FC-0015 makes two ordering guarantees so downstream code
(diagnostics, tests, audit log renderers) can rely on them:

- **`known_interfaces()` is sorted.** The returned `Vec<InterfaceId>`
  is bytewise-sorted by canonical rendering. Two runs of the same
  program against the same registry SHALL produce the same vector.
- **`UnknownInterface { known, .. }` is sorted.** The `known` list is
  the same vector `known_interfaces()` would return; specifically it
  is sorted by canonical rendering.

Registration order itself is not observable — `get` and `get_or_error`
answer only "is this interface owned, and by whom?", not "in what
order was it registered?".

## Fail-fast registration

`register` is fail-fast: a second registration under the same
canonical interface-id returns `DuplicateInterface`, and the first
registration remains in place. FortuneCookie runtimes MUST NOT
silently replace an incumbent broker — silent shadowing would mean a
mis-configured start-up could redirect capability materialisation to
an attacker-controlled broker without a diagnostic.

A caller that legitimately needs to swap a broker (e.g., a test that
substitutes an in-memory backend) SHALL either build a fresh registry
or expose an explicit `unregister` extension outside FC-0015. This
RFC leaves such an extension deliberately unspecified: replacement is
a code-path outside of runtime start-up, and the RFC treats it as
worth a separate design pass.

## Interaction with FC-0010 § Root interface

FC-0010 § Root interface describes a runtime that "looks up the broker
for an interface-id" without pinning the shape of the lookup. The
broker registry is the concrete backing for that operation: an
`interface-id → Arc<dyn Broker>` map that answers `session.request`
and static-instantiation lookups with one contract.

Concretely, the FC-0010 flow

```
broker.request(session, req) → typed broker for req.interface → resource
```

is implemented as

```
registry.get_or_error(&req.interface)? → Arc<dyn Broker> → typed materialisation
```

The registry does not itself take a `session` — session-level policy
(is this cookie authorised to request this interface at all?) is
FC-0010's job. The registry only names the concrete broker; the
runtime then hands that broker the `session` and `effective-grant`
per FC-0010 § Typed brokers.

Guest-side reflection ("which brokers does this runtime advertise?")
maps naturally onto `known_interfaces()` — the sorted list is exactly
what a `list-interfaces` guest call would return.

## Migration

The current reference runtime (`fc-runtime-wasmtime`) constructs
brokers inline in its start-up code and threads them individually into
the wasmtime `Store`. This RFC does **not** require that runtime to
change immediately.

A future runtime revision (out of scope for FC-0015) is expected to:

1. Build a `BrokerRegistry` at start-up, registering each broker
   under its `interface_id()`.
2. Wrap the registry in `Arc<BrokerRegistry>` and thread that single
   Arc into the wasmtime `Store` instead of the current per-broker
   handles.
3. Route both static instantiation and dynamic-acquisition lookups
   through `BrokerRegistry::get_or_error`.
4. Emit a startup log line naming every registered interface, taken
   from `known_interfaces()`, so operators can confirm the wired-up
   surface matches the deployed policy.

Steps (1)-(4) are additive: a runtime revision that lands them can
delete the hard-coded broker lookup without changing the observable
guest-facing behaviour, other than upgrading the "unknown broker"
diagnostic from an ad-hoc `Result::Err` to a structured
`UnknownInterface { requested, known }`.

## Threading

`BrokerRegistry` is `Send + Sync` and is designed to be constructed
once at runtime start-up and then shared, immutably, for the lifetime
of the runtime. Registration happens during setup; lookups happen on
every dynamic-acquisition call.

The reference implementation stores its inner map as a plain
`HashMap` — no interior mutability is required because the registry
is not mutated after start-up. A runtime that wants to reload
brokers at runtime (e.g., in response to a policy hot-reload) SHALL
build a fresh registry and swap the shared `Arc` rather than mutating
the existing map. This is a deliberate simplification: swapping
`Arc`s is a well-understood pattern and it avoids inflicting a
`RwLock` on every request-path lookup.

## Conformance

A conforming broker-registry implementation SHALL:

- Reject a second registration under the same canonical interface-id
  with a `DuplicateInterface` error and leave the incumbent
  registration in place.
- Return a `UnknownInterface { requested, known }` error from
  `get_or_error` when no broker is registered under the requested
  interface-id.
- Return `known_interfaces()` sorted by canonical rendering.
- Compare interface identity by canonical rendering, not by any
  language-specific `Eq`/`Hash` shortcut.

A conforming implementation MAY provide additional operations
(e.g., `unregister`, `replace`, `iter`), provided they preserve the
guarantees above.

## Security considerations

- **Registration is trusted.** The registry has no notion of who is
  registering a broker; it is populated by the runtime's start-up
  code, which is inside the TCB per FC-0010 § Security
  considerations. Guest code SHALL NOT be able to reach the
  `register` operation.
- **Lookup is read-only.** `get`, `get_or_error`, and
  `known_interfaces` do not mutate the registry. They can safely be
  called from any thread that holds an `Arc<BrokerRegistry>`.
- **`DuplicateInterface` prevents silent shadowing.** A start-up
  sequence that accidentally registers two brokers for the same
  interface fails fast rather than routing every future
  materialisation to whichever registration happened last. That
  matters because a silent shadowing bug in a broker for, say,
  `wasi:filesystem/types` could route every filesystem grant to a
  broker without the FC-0011 constraint enforcement, weakening
  security invariants the guest is entitled to rely on.
- **`known_interfaces()` is not confidential.** The list is intended
  for diagnostics and guest-side reflection; the registry does not
  attempt to hide it. Runtimes that want to hide the shape of the
  advertised surface from a specific guest SHALL layer a filtering
  view on top of the registry rather than rely on the registry to
  gate visibility.

## Open questions

- **Guest-visible reflection interface.** A dedicated WIT interface
  that exposes `known_interfaces()` to guests (rather than to the
  runtime's logging surface only) would let guests reason about the
  authority available to them without a probing loop. Deferred to a
  follow-on RFC once the concrete guest ergonomics are understood.
- **Replacement semantics.** Explicit `unregister` / `replace`
  operations may become useful for testing rigs and hot-reload
  scenarios. Left deliberately outside FC-0015 to keep the initial
  contract minimal.
- **Composite brokers.** A single interface backed by multiple
  brokers (e.g., a filesystem interface with per-mount brokers under
  it) is an FC-0010 open question. FC-0015 does not preempt it: a
  composite would register a single dispatcher broker that
  internally routes.

## References

- FC-0010 — Runtime Capability Broker.
- FC-0011 — Standard Capability Vocabulary.
- FC-0012 — Reference Runtime (phase 6 broker discovery).
- Reference implementation: `runtime/crates/fc-broker-registry`.
