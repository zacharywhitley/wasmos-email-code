# FC-0018 — Phase 6 Role Exports

- **Status:** Draft
- **Version:** 0.2
- **Depends on:** FC-0004, FC-0005, FC-0007, FC-0009
- **Enables:** Extension APIs for guest-computed attributes and
  structured post-verify diagnostics.

## Change Log

- **0.2** (2026-07-18) — Reconciles the v0.1 open question on
  `produce` aggregation. The `produced_attributes` surface now follows
  **first-writer-wins** on duplicate keys, matching FC-0005
  § Attribute-bag semantics. Prose update to § Aggregation semantics
  and removal of the corresponding entry from § Open questions. No
  changes to `RuntimeResult.explanations` or
  `RuntimeResult.delegations`, and no changes to the advisory-failure
  contract.
- **0.1** — Initial draft: `produce`, `explain`, and `delegate` role
  exports; `execute_produce` / `execute_explain` / `execute_delegate`
  runtime primitives; `RuntimeResult.produced_attributes`,
  `RuntimeResult.explanations`, and `RuntimeResult.delegations`
  aggregation surfaces; advisory-failure semantics and interaction
  with FC-0007 issuance.

## Abstract

This document formalises the three **opt-in role exports** a guest
component may declare in addition to `verify`:

- **`produce`** — emit attributes into the runtime's attribute bag.
- **`explain`** — emit a human-readable rationale into the audit
  pipeline.
- **`delegate`** — emit a delegation intent (a `delegation-result`)
  describing how a child cookie SHOULD be attenuated.

Every role beyond `verify` is **advisory**. A Phase 6 failure on any
of `produce`, `explain`, or `delegate` SHALL NEVER promote a
successful `verify` into a `deny` or otherwise mutate the aggregated
[`fc_context::Decision`]. Advisory failures surface as structured
diagnostics on the runtime result; they do not travel through the
error channel that framing, signature, or manifest failures use.

FC-0018 is the RFC-level formalisation of what FC-0005 § Phase 6 has
always sketched: a guest exports whichever roles it opts into, the
runtime asks for each role individually, and the runtime treats a
missing export as `Ok(None)` rather than as a compile-time capability
error.

## Motivation

`verify` alone answers exactly one question: *is this cookie allowed
against this policy?* That is the load-bearing question for
authorization, but it is not the only question a guest is well placed
to answer:

- A guest that has already computed a risk score or resolved a subject
  identity from `ctx.get(...)` is the natural place to publish that
  attribute for downstream policy — *without* packing all logic into
  `verify` and encoding the side effect out of band.
- An operator staring at an audit stream after a denial needs the
  guest's own rationale, not just the runtime's aggregated
  `deny-reason`. A `verify` that returns `deny("code")` tells the
  operator that policy said no; an `explain` that returns a structured
  `explanation` tells the operator *why*.
- A holder that wants to attenuate a cookie should describe the
  attenuation declaratively rather than mint a new cookie by hand.
  FC-0007 already carries the wire shape (`delegation-result`); this
  RFC pins how a guest surfaces one and how the runtime consumes it.

Without an explicit split, embedders would have to pack all three of
these into `verify` — mixing "answer the yes/no" with "emit
attributes", "emit diagnostics", and "declare attenuation intent" in
one function. That mixing has two costs: it forces embedders to encode
side effects through the `explanation` string channel, and it makes
`verify` output impossible to reason about in isolation. The Phase 6
role exports separate the four concerns so a guest can opt into
whichever ones it participates in and the runtime can pipeline each
independently.

## Interface

The normative WIT surface lives in
[`wit/core/produce.wit`](../wit/core/produce.wit),
[`wit/core/explain.wit`](../wit/core/explain.wit), and
[`wit/core/delegate.wit`](../wit/core/delegate.wit). The `verifier`
world in [`wit/core/world.wit`](../wit/core/world.wit) declares each
role as an `export` so a guest MAY opt into any subset.

```wit
package fortunecookie:core@0.1.0;

// wit/core/produce.wit
interface produce {
    use types.{attribute, explanation};
    use context.{ctx};

    produce: func(c: borrow<ctx>) -> result<list<attribute>, explanation>;
}

// wit/core/explain.wit
interface explain {
    use types.{explanation};
    use context.{ctx};

    explain: func(c: borrow<ctx>) -> result<explanation, explanation>;
}

// wit/core/delegate.wit — see FC-0007 v0.2 for the record shape.
interface delegate {
    use types.{explanation, component-id, attribute-value, posix-time};
    use context.{ctx};

    delegate: func(c: borrow<ctx>) -> result<delegation-result, explanation>;
}
```

Each role takes a single `borrow<ctx>` — the same context handle a
`verify` export receives — and returns a `result<T, explanation>`.
The `err` branch is a first-class outcome for the guest: it carries a
structured `explanation` so the runtime can surface a diagnostic
without a naked trap.

The world's export block (per `wit/core/world.wit` § `verifier`)
declares every role at the world level so a single guest binary MAY
declare `export verify;`, `export produce;`, `export explain;`, and
`export delegate;` — in any subset — without a per-guest world
variant.

## Runtime surface

The reference runtime realises each role as a one-guest primitive on
[`WasmtimeExecutor`](../runtime/crates/fc-runtime-wasmtime/):

- `WasmtimeExecutor::execute_produce(&self, envelope: &[u8]) ->
  Result<Option<Vec<Attribute>>, WasmtimeExecutorError>`
- `WasmtimeExecutor::execute_explain(&self, envelope: &[u8]) ->
  Result<Option<Explanation>, WasmtimeExecutorError>`
- `WasmtimeExecutor::execute_delegate(&self, envelope: &[u8]) ->
  Result<Option<DelegationResult>, WasmtimeExecutorError>`

Each method instantiates the component, checks for the specific
per-interface export, and dispatches:

- **Guest did not export the role.** The method returns `Ok(None)`.
  This is the "no-op if not exported" contract — the runtime asks,
  the guest does not appear, and the executor does NOT trap. There is
  no compile-time capability sniffing on the wire (a guest and the
  runtime agree only that the world *permits* each export, not that
  either side actually implements it).
- **Guest returned `result::ok(payload)`.** The method returns
  `Ok(Some(payload))` — an attribute list for `produce`, an
  `Explanation` for `explain`, a `DelegationResult` for `delegate`.
- **Guest returned `result::err(explanation)`.** The method returns
  `Err(WasmtimeExecutorError::GuestExplanation(explanation))`. This
  is the "advisory failure" contract: an `err` from a `produce`,
  `explain`, or `delegate` guest MUST NOT be projected onto the
  authorization decision. The aggregation layer catches this error,
  appends the carried `Explanation` to `RuntimeResult.explanations`,
  and continues.
- **Wasmtime, component-parse, or trap failure.** The method returns
  the corresponding `WasmtimeExecutorError` variant. These are the
  same classes the existing `verify` path uses; classification is
  shared.

Alongside the three primitives, `WasmtimeExecutor::execute` threads
the Phase 6 role exports into
[`fc_runtime::RuntimeResult`](../runtime/crates/fc-runtime/) after
the verify pass. Concretely, `execute` walks the manifest's
component graph, dispatches every `verify` component, aggregates the
decision, and — regardless of whether the aggregated decision is
`allow` or a non-allow variant — invokes `produce`, `explain`, and
`delegate` on every component that opted in. Advisory failures
observed during this pass populate the diagnostic vectors below; they
do not change `RuntimeResult.decision`.

## Aggregation semantics

`RuntimeResult` carries three role-specific aggregation surfaces
alongside `decision` and `grants`:

- **`RuntimeResult.produced_attributes`** — every guest's `produce`
  output, merged into a single ordered attribute list. Merges follow
  the component's position in verify-order. Multiple `produce`
  guests MAY emit the same attribute key; when they do, the
  **first writer wins**. This is the same write-once rule FC-0005
  § Attribute-bag semantics applies within a single verification's
  attribute bag, extended here to the runtime-side aggregation
  surface that `execute` returns: a `produce` guest earlier in
  verify-order has priority for a given key, and a later guest's
  attempt to emit the same key is dropped from the aggregated
  surface. A policy author reading a produced attribute can therefore
  reason about provenance from graph order alone, without enumerating
  every downstream contributor. Framing attributes and per-guest
  intra-run writes are unaffected. See FC-0005 § Attribute-bag
  semantics for the normative rule. The legacy
  `RuntimeResult.attributes` flat bag — retained pre-FC-0018 for
  runtime-side observation of producer output — is **deprecated as
  of 2026-07-18** (wave 15 in the reference runtime) and scheduled
  for removal on the next major version bump. Both executors have
  left the field empty since wave 15; new consumers MUST read
  producer output through `produced_attributes` and MUST read
  manifest-declared attributes through `manifest.attributes`.
- **`RuntimeResult.explanations`** — every guest's `explain` output,
  appended in verify-order. Advisory failures (a `produce`,
  `explain`, or `delegate` guest returning `result::err`) are
  appended here as well, with the carried `Explanation` unchanged,
  so operators see one diagnostic vector regardless of which role
  produced the diagnostic.
- **`RuntimeResult.delegations`** — every guest's `delegate` output,
  appended in verify-order. Each entry is a full
  `DelegationResult` record (FC-0007 v0.2 § Delegation-result
  record) describing what attenuation the guest requested. The
  runtime does not act on these entries synchronously — see the
  next section.

None of these vectors influence `RuntimeResult.decision`. A Phase 6
error is advisory by construction; a runtime that observes only
advisory failures reports the same aggregated decision it would have
reported without a Phase 6 pass at all.

## Interaction with FC-0007 (Delegation)

The `delegate` export returns a `DelegationResult`, but issuing the
child cookie is **not** a Phase 6 responsibility. A runtime that
observes a `DelegationResult` on `RuntimeResult.delegations` MAY:

- Ignore it — the delegation is advisory, and a runtime that does not
  offer child-cookie issuance is conformant to FC-0018 by leaving the
  vector untouched by any issuance path.
- Defer the actual issuance to an FC-0011 `attenuation-broker`-style
  broker. The broker inspects the `DelegationResult`, applies FC-0007
  v0.2 § Grant intersection, clamps `expires-at` per FC-0007 v0.2
  § Delegation timing, and mints the child cookie on a separate
  pipeline.
- Persist the `DelegationResult` for later issuance out of band. The
  wire shape is stable (FC-0007 v0.2 § Delegation-result record) and
  a `DelegationResult` MAY be handed to a broker at a later time
  without a re-run of `execute`.

The strict separation between "guest declares attenuation intent" and
"runtime issues the child cookie" is deliberate. A guest cannot mint
a signed child cookie by any Phase 6 path — the signing key is a
runtime-side capability and the FC-0007 v0.2 § Component-driven
issuance rules apply regardless. See FC-0007 v0.2 § Delegation-result
record and FC-0011 § Attenuation broker for the normative issuance
path.

## Security considerations

- **`produce` emits attributes visible to downstream policy.** A
  `produce` guest can inject an attribute into the runtime's
  attribute bag that a later `verify` guest consumes. This is a
  controlled channel by design: guests are host-admitted (FC-0004
  § World baseline; FC-0008 § Component distribution) and every
  emitted attribute name is visible in the manifest's
  `component-decl.provides` list. Embedders that need stronger
  isolation SHOULD use FC-0005 § Explicit graph to pin producer
  identity to attribute name rather than rely on implicit
  provides/consumes inference.
- **`explain` content is NOT security-critical.** The `explanation`
  a guest returns from `explain` is advisory diagnostic text; it
  reaches the audit pipeline unchanged and MUST NOT influence the
  authorization decision. A hostile guest cannot mint a denial or a
  grant by returning a crafted `Explanation`. Operators inspecting
  explanations SHOULD treat them as guest-controlled strings — the
  same posture FC-0017 § Security considerations applies to audit
  `details` fields.
- **`delegate` is advisory; issuance is separate.** Because a
  `delegate` guest returns only a `DelegationResult` — not a
  signed child cookie — a broken or malicious guest cannot silently
  mint cookies. The worst a hostile guest can do is push a
  malformed `DelegationResult` onto `RuntimeResult.delegations`,
  which a runtime MAY reject at issuance time per FC-0007 v0.2
  § Grant intersection (an attenuation that widens authority is
  rejected before any signature is applied).
- **Advisory failure never blocks a successful verify.** A guest
  that returns `result::err` from `produce`, `explain`, or
  `delegate` cannot flip a `verify` from `allow` to `deny`. This
  matches FC-0005 § Failure semantics for advisory roles: a Phase 6
  failure is a runtime diagnostic, not a policy outcome.

## Conformance

A conforming runtime SHALL:

- Support `execute_verify` (the FC-0004 baseline; FC-0005 § Phase 6).
- Treat a guest that does not export a given role as producing
  `Ok(None)` for that role, returning the same result a runtime that
  omits Phase 6 support entirely would return. There is no
  compile-time capability sniffing on the wire — a runtime MUST NOT
  refuse to instantiate a guest that omits any subset of
  `{produce, explain, delegate}`, and it MUST NOT surface a distinct
  error class between "runtime does not support this role" and
  "guest did not export this role".

A conforming runtime MAY support one or more of `execute_produce`,
`execute_explain`, and `execute_delegate`. A runtime that does not
support a given role MUST return the same `Ok(None)` the supporting
runtime returns for a non-exporting guest. This guarantees a Phase 6
call has one observable shape independent of runtime-side capability.

A conforming runtime SHALL propagate advisory failures (a guest's
`result::err`) through the diagnostic vector on `RuntimeResult`
(§ Aggregation semantics) and SHALL NOT project them onto
`RuntimeResult.decision`.

## Open questions

- **Streaming Phase 6 output.** Long-running `produce` guests might
  benefit from streaming attributes; today each role is one-shot.
- **Runtime-wide Phase 6 disable.** A deployment that never runs any
  Phase 6 role currently pays no cost (the runtime asks, every
  guest returns `Ok(None)`), but a strict-mode flag that rejects
  guests declaring optional exports at manifest-load time might be
  useful for high-assurance deployments.

## References

- FC-0004 — Standard WIT Interfaces (world baseline; ctx shape).
- FC-0005 — Execution Model (Phase 6; Aggregation; Failure
  semantics). This RFC is the formalisation of FC-0005 § Phase 6.
- FC-0007 v0.2 — Delegation Semantics (`delegation-result` record;
  grant intersection; delegation timing).
- FC-0009 — Capability Grant Model (grant surface a `produce` guest
  MAY inspect via `ctx`).
- FC-0011 — Standard Capability Vocabulary (attenuation-broker path
  for `DelegationResult` issuance).
- WIT sources: `wit/core/produce.wit`, `wit/core/explain.wit`,
  `wit/core/delegate.wit`, `wit/core/world.wit`.
- Reference implementation: `runtime/crates/fc-runtime-wasmtime/`
  (`WasmtimeExecutor::execute_produce` / `execute_explain` /
  `execute_delegate` and the Phase 6 thread-through inside
  `WasmtimeExecutor::execute`);
  `runtime/crates/fc-runtime/` (`RuntimeResult.produced_attributes`,
  `RuntimeResult.explanations`, `RuntimeResult.delegations`).
