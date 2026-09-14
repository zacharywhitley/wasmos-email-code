# FC-0016 — Broker Registry Reflection

- **Status:** Draft, pending real-user validation (see [spec/README.md § RFC status designations](README.md#rfc-status-designations))
- **Version:** 0.1
- **Depends on:** FC-0010, FC-0015
- **Enables:** FC-0012 (phase 6 broker discovery)

## Abstract

This document specifies the **guest-visible broker registry reflection
interface**: a WIT surface, `fortunecookie:broker/registry@0.1.0`, that
lets a guest component ask two questions of the runtime it is running
under:

1. Which broker-owned interfaces has the runtime been configured with?
2. Is a specific interface-id currently owned by a broker?

FC-0015 formalised the embedder-facing `BrokerRegistry` — the
`interface-id → Arc<dyn Broker>` map that answers "which broker owns
this interface?" on the host side. FC-0016 exposes the same lookup
surface to the guest, read-only, so broker availability becomes part
of the observable capability surface a component can reason about.

The interface is deliberately narrow: it says which brokers exist, not
what any of them will authorise. Whether a specific grant materialises
is still FC-0010's job.

## Motivation

Without reflection, a guest that wants to adapt to the brokers it has
been wired with has two options, both awkward:

- **Try-and-catch dynamic lookups.** The guest calls
  `broker::request(session, req)` for every interface it might want,
  and treats the `not-available` error variant as "the runtime does
  not have that broker wired up". This works but it is chatty (one
  round-trip per candidate interface), it produces an audit event per
  probe (FC-0010 § Audit records every materialisation attempt), and
  it conflates "no broker registered" with "broker registered but the
  cookie does not authorise this interface".
- **Ask the embedder to inject broker metadata by hand.** The guest
  imports a bespoke, embedder-specific interface that lists what is
  available. This works too, but it externalises a piece of runtime
  state that every embedder ends up re-implementing, and it makes
  cross-runtime portability harder — a guest built against embedder A
  cannot ask embedder B the same question.

Neither option scales as the ecosystem grows past the FC-0011 standard
vocabulary. A component that wants to run under both a runtime with
`wasi:sockets` and one without needs to know which world it is in;
FC-0016 makes that question answerable with one call, without a probe
loop and without embedder-specific glue.

Reflection also closes a documented loop in FC-0015 § Open questions:
"A dedicated WIT interface that exposes `known_interfaces()` to
guests… would let guests reason about the authority available to them
without a probing loop. Deferred to a follow-on RFC once the concrete
guest ergonomics are understood." This RFC is that follow-on.

## Interface

The normative WIT surface is
`fortunecookie:broker/registry@0.1.0`. This section describes the
interface shape; the reference runtime's `Host` implementation lives
under `runtime/crates/fc-runtime-wasmtime/`, wired from the
FC-0015 `BrokerRegistry`.

```wit
package fortunecookie:broker@0.1.0;

/// Guest-visible reflection over the runtime's broker registry.
///
/// Read-only surface: guests can observe which brokers are wired up,
/// but they cannot register, replace, or unregister brokers. The
/// registry itself is populated by the runtime's start-up code per
/// FC-0015.
///
/// Normative reference: FC-0016.
interface registry {
    use fortunecookie:authorization/grants@0.1.0.{interface-id};

    /// Return every interface-id currently owned by a registered
    /// broker. The list is sorted by canonical rendering (see
    /// § Ordering / stability guarantees) so callers can rely on a
    /// stable comparison across calls and runs.
    list-interfaces: func() -> list<interface-id>;

    /// Return `true` iff a broker is registered for `iface`. This is
    /// a pointwise membership check that does not enumerate the full
    /// set — cheaper than `list-interfaces` when the guest only cares
    /// about one interface.
    has: func(iface: interface-id) -> bool;
}
```

The interface takes no `session` and returns no grant material: it
reports the registry's shape, nothing about what any specific cookie
is authorised to do. Answering "is this cookie allowed to materialise
this interface?" remains FC-0010's job (`broker::request` on the
session).

The `interface-id` record is imported from
`fortunecookie:authorization/grants@0.1.0` and matches the record used
throughout FC-0009, FC-0010, and FC-0015. Its canonical rendering is
`namespace:package/interface@version` (e.g.
`fortunecookie:authorization/grants@0.1.0`); FC-0016 makes no
statement about the canonical rendering beyond referencing FC-0009.

## Ordering / stability guarantees

FC-0016 makes two guarantees that mirror FC-0015 § Ordering
guarantees, so that guest code depending on reflection sees the same
determinism the host-side registry offers:

- **`list-interfaces` returns a sorted set.** The returned
  `list<interface-id>` is bytewise-sorted by canonical rendering.
  Two calls made against the same registry state SHALL produce the
  same list. This is the property downstream diagnostics rely on: a
  guest can hash the list, compare it across calls, or diff it
  against an expected set without worrying about map iteration
  order.
- **`has` is a pointwise lookup.** `has` returns membership only.
  It makes no ordering promise — it never needs to, since the answer
  is a single boolean. Implementations SHOULD back `has` with the
  same underlying map as `list-interfaces` (per FC-0015 § Threading)
  rather than by iterating the sorted vector; a hash-map lookup and
  a bytewise-sorted vector both satisfy the observable contract.

Because the registry is populated at start-up and not mutated after
(FC-0015 § Threading), guests can treat both calls as time-invariant
within a single runtime instance. A runtime that hot-reloads its
registry per FC-0015 § Threading SHALL keep the swap atomic from the
guest's viewpoint — the `Arc`-swap pattern FC-0015 recommends
satisfies this.

## Interaction with FC-0015

FC-0015 defines the embedder-facing `BrokerRegistry` — the type an
embedder builds at start-up, hands to the runtime, and never touches
again. FC-0016 exposes the same registry to guests, read-only.

Concretely, the mapping is:

| FC-0015 host-side call            | FC-0016 guest-side call |
| --------------------------------- | ----------------------- |
| `BrokerRegistry::known_interfaces()` | `registry.list-interfaces()` |
| `BrokerRegistry::get(iface).is_some()` | `registry.has(iface)` |

There is no guest-side analogue of `register` or `get_or_error`:

- **Registration is not exposed.** FC-0015 § Security considerations
  is explicit that "Guest code SHALL NOT be able to reach the
  `register` operation." FC-0016 upholds that constraint by omission
  — the WIT interface has no mutating function. A runtime cannot
  weaken this by adding a `register` extension to
  `fortunecookie:broker/registry@0.1.0` without violating FC-0016
  conformance.
- **`get_or_error` is not exposed.** The host-side error carries the
  sorted list of every registered interface as its diagnostic
  payload; guests can already assemble the same diagnostic from
  `list-interfaces()` when they need to render one, and `has`
  handles the fast pointwise case. Reproducing `get_or_error`'s
  error shape in WIT would either double-serialise the registry on
  every miss or expose a variant with two failure modes for one
  logical question ("is this owned?"). Neither is desirable.

Reflection is therefore a **strict subset** of the FC-0015 lookup
surface. A conforming FC-0016 implementation can be written as two
thin adapters over the same `BrokerRegistry` the runtime already
holds; no state is duplicated.

## Read-only by construction

FC-0016 is read-only, and this is a construction property, not just a
policy statement:

- The WIT interface exposes only `list-interfaces` and `has`. There
  is no function that takes an `interface-id` and mutates the
  registry.
- The reflection interface takes no `session` and returns no `borrow`
  handles to any typed broker. It cannot become a back-door
  materialisation path.
- The audit surface (FC-0010 § Audit) is unaffected: reflection
  neither materialises grants nor triggers a broker request, so no
  audit event is emitted on `list-interfaces` or `has`. Runtimes that
  want a debug-level counter of reflection calls SHOULD route it
  through their trace channel rather than the audit sink.

A future RFC that wants to add write operations (registration,
replacement) to the guest surface SHALL do so under a new interface
in a new WIT package version rather than extending
`fortunecookie:broker/registry@0.1.0`. That keeps the FC-0016
guarantee — "a guest holding
`fortunecookie:broker/registry@0.1.0` cannot mutate the registry" —
stable across the interface's lifetime.

## Conformance

A conforming FC-0016 implementation SHALL:

- Expose the WIT interface exactly as declared in § Interface — same
  package identity (`fortunecookie:broker@0.1.0`), same interface
  name (`registry`), same function signatures.
- Return every registered interface-id from `list-interfaces`, and
  no other, in bytewise-sorted canonical rendering.
- Return `true` from `has` iff `list-interfaces` would include the
  requested interface-id, and `false` otherwise.
- Not expose any mutating operation on
  `fortunecookie:broker/registry@0.1.0`.
- Not emit an audit event on reflection calls.

A conforming implementation MAY provide additional trace-level
telemetry (call counts, latency histograms) provided the audit sink
remains untouched.

## Security considerations

- **Reflection reveals the shape of the wired-up broker set.** A
  guest that holds `fortunecookie:broker/registry@0.1.0` can enumerate
  every interface-id the runtime has registered. This is treated as
  benign: FC-0015 § Security considerations already notes that
  "`known_interfaces()` is not confidential", and the embedder
  controls what registers in the first place, so leaking the list to
  a guest that could otherwise probe via `broker::request` reveals
  no new information — it only reveals it more cheaply.
- **Reflection does not reveal grants.** No grant material, no
  cookie ids, no session state travels across the interface. A guest
  observing that `wasi:filesystem/types@0.2.3` is registered learns
  that a broker exists for it; it does not learn whether its own
  cookie authorises use of that interface. FC-0010 § Audit records
  every actual materialisation, which is where the guest's
  interaction with the broker becomes observable.
- **Empty-view facade.** A security-sensitive deployment for which
  even the registry shape is confidential MAY wire an "empty view"
  facade — a `fortunecookie:broker/registry@0.1.0` implementation
  backed by an intentionally-empty view over the real registry, so
  `list-interfaces()` returns the empty list and `has()` always
  returns `false`. This is a conformant implementation, since it
  reports "no brokers" and the guest observes exactly that; any
  actual `broker::request` call still routes through the real
  registry and answers per FC-0010. Runtimes that ship this facade
  SHALL document it, since guests that rely on reflection for
  capability discovery will see a degraded view.
- **No amplification.** `list-interfaces` returns a set whose size is
  bounded by the number of brokers the embedder registered at
  start-up, which is bounded by the FC-0011 vocabulary plus a small
  embedder-specific tail. A guest that calls `list-interfaces` in a
  tight loop cannot amplify anything — the response size is bounded
  and the call has no host-side side effects.

## Open questions

- **Filtered views per cookie.** Should a runtime be able to expose
  a filtered `list-interfaces` view that only reports interfaces the
  session's cookie could plausibly materialise? Left out of 0.1: the
  filter would inherit the full grant-evaluation cost of
  `broker::request` without producing a resource, which trades one
  loop for a differently-shaped loop.
- **Broker metadata surface.** Guests might eventually want to ask
  "which version of the broker owns this interface?" or "does this
  broker support constraint X?". FC-0016 restricts itself to
  identity-only reflection so those questions can be answered by a
  future extension without renegotiating the FC-0016 semantics.
- **Reflection across delegation.** In the presence of delegated
  cookies (FC-0007), does reflection report the parent runtime's
  registry, the delegate's, or the intersection? Today the registry
  is a runtime-level singleton, so the question does not arise; if
  runtimes ever ship per-session registries the answer will need
  pinning.

## References

- FC-0009 — Capability Grant Model.
- FC-0010 — Runtime Capability Broker.
- FC-0011 — Standard Capability Vocabulary.
- FC-0012 — Reference Runtime (phase 6 broker discovery).
- FC-0015 — Broker Registry.
- WIT surface: `wit/broker/` (`fortunecookie:broker@0.1.0`).
