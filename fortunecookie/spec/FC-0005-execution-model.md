# FC-0005 — Execution Model

- **Status:** Draft
- **Version:** 0.1
- **Depends on:** FC-0001, FC-0002, FC-0003, FC-0004
- **Enables:** FC-0007, FC-0010

## Abstract

This document normatively defines what a FortuneCookie runtime does when it
verifies an artifact: the eight-phase lifecycle, how components are
scheduled, how attributes are accumulated, how per-component decisions are
aggregated into a final decision, and how failures propagate.

## Verification lifecycle

Verification proceeds through eight phases. Later phases MAY fail; failures
in earlier phases SHALL prevent later phases from executing.

```
┌────────────────────────────────────────────────────────────────┐
│  Phase 1  Load artifact                                        │
│  Phase 2  Validate manifest signature                          │
│  Phase 3  Resolve referenced components                        │
│  Phase 4  Instantiate WebAssembly Components                   │
│  Phase 5  Provide execution context                            │
│  Phase 6  Execute the authorization graph                      │
│  Phase 7  Aggregate results                                    │
│  Phase 8  Return the authorization decision                    │
└────────────────────────────────────────────────────────────────┘
```

### Phase 1 — Load artifact

Parse the `.fc` envelope per FC-0002. Enforce configured size limits
before touching the manifest. On any framing failure (bad magic, unknown
envelope version, malformed CBOR, extra top-level items, canonical-encoding
violations, oversized element), the runtime SHALL reject with a
`framing-error`. Framing errors are **not** policy outcomes: they SHALL
NOT be reported as `deny`.

### Phase 2 — Validate manifest signature

Extract the `COSE_Sign_Tagged` structure. Verify signatures per FC-0006.
On failure, reject with `signature-error`. As with framing, this is not a
policy outcome.

If more than one signature is present, the runtime evaluates each per its
configured trust policy (FC-0006). At least one signature SHALL validate
under a trusted signer for the artifact to advance. Multi-signer AND
semantics are optional and configured out-of-band; version `0.1` requires
only OR semantics as the default.

Also validated in this phase:

- `manifest.version` is recognised.
- `manifest.issued` is not in the future by more than the configured skew.
- `manifest.not-before` (if set) is not in the future.
- `manifest.expires` (if set) is not in the past.

Failure at any of these is a `manifest-error`.

### Phase 3 — Resolve referenced components

For each `component-decl.source` that is not `"embedded"`, fetch the
component bytes per FC-0008. For each `"embedded"` component, look up the
bytes in the envelope's component bag (FC-0002).

For every component:

- Compute SHA-256 of the fetched bytes.
- Compare against `component-decl.id`.
- On mismatch, reject with `integrity-error`.

Referenced components MAY be cached. Cache hits SHALL still perform the
hash comparison; cache correctness is content-addressed but hosts
occasionally corrupt caches.

### Phase 4 — Instantiate WebAssembly Components

Instantiate each component against the `fortunecookie:core/verifier`
world (FC-0004). For each component:

- The runtime SHALL provide only those capability interfaces declared in
  `component-decl.imports`. Requesting an undeclared capability at
  instantiation is an `instantiation-error`.
- Instance memory limits, table limits, and stack limits SHALL be set to
  the runtime's configured values before instantiation. Recommended
  defaults: 32 MiB memory, 4 MiB stack, 100 ms CPU budget per invocation.
- Component instantiation SHALL be sandboxed. No host stdio, no
  environment variables, no filesystem, no networking except through the
  capability interfaces of FC-0009.

Instantiation is memoised by `component-decl.id`. Two components with the
same id share a compiled module even if they carry different
`component-decl.config`.

### Phase 5 — Provide execution context

For each component invocation, construct a `ctx` resource (FC-0004
§Context). The `ctx.now()` value SHALL be sampled **once**, at the start
of Phase 5, and reused for every component invocation in this
verification. Constraint components thus observe a fixed clock; without
this rule, a time-window check and a subsequent explain component might
disagree on `now`.

The runtime also seeds the attribute bag with any **framing attributes**
it chooses to inject (see below). Framing attributes are visible via
`ctx.get` and `ctx.all` from the first Phase 6 invocation.

Recommended framing attributes (all in the `fc.` reverse-DNS namespace):

| Key                      | Value                                             |
| ------------------------ | ------------------------------------------------- |
| `fc.cookie.id`           | Cookie id (bytes)                                 |
| `fc.cookie.issuer`       | Serialised issuer principal (string)              |
| `fc.cookie.issued`       | `posix-time`                                      |
| `fc.cookie.expires`      | `posix-time` (only if set)                        |
| `fc.audience`            | Runtime-configured audience label (string)        |
| `fc.subject`             | Runtime-configured subject label (string)         |

Applications MAY inject additional attributes; those SHOULD use
application-specific namespaces.

### Phase 6 — Execute the authorization graph

See also: FC-0018 — Phase 6 Role Exports, which formalises the opt-in
`produce`, `explain`, and `delegate` role exports and their advisory
aggregation surfaces on the runtime result.

The runtime executes components according to the graph derived from
either the manifest's explicit `graph` field or the implicit
provides/consumes inference (see §Graph construction). The runtime MAY
invoke independent components concurrently, subject to per-runtime
concurrency limits.

Rules:

- A component executes at most once per verification.
- A component runs only after all attributes it declares in
  `component-decl.consumes` are available (i.e. every producer that
  provides one of those attributes has completed).
- A `verify` component that returns `deny(_)` short-circuits the graph:
  no further `verify` component is executed. `produce` and `explain`
  components already in flight run to completion; results and side
  effects from post-short-circuit `produce` calls are discarded.
- A component invocation that traps, exceeds its CPU budget, or exhausts
  its memory is treated as an `execution-error` for that component (see
  §Failure semantics).

### Phase 7 — Aggregate results

The runtime aggregates the per-component `verify` decisions per the
aggregation rules (§Decision aggregation) into a single final decision.

Then, if the runtime supports explanation output and the artifact
contains `explain` components, they run against the completed attribute
bag and their results are collected into a single `explanation`. Order
follows the graph's topological order; unordered explain components are
ordered by manifest declaration order.

### Phase 8 — Return the authorization decision

Yield the final decision (§Decision aggregation) and, optionally, the
aggregated explanation. The application layer decides what to do with
them.

## Graph construction

### Explicit graph

If the manifest supplies `graph`, the runtime uses it directly:

- `graph.verify` names the ordered set of constraint components to
  aggregate. Any component named here whose role is not `verify` is a
  `manifest-error`.
- `graph.edges` declares data dependencies. Each edge names two
  components by manifest `name`.
- The graph MUST be acyclic. A cycle is a `manifest-error`.

### Implicit graph

If `graph` is absent, the runtime constructs the graph from each
component's `provides` and `consumes` lists:

- For every attribute key `k` in `component-decl.consumes`, add an edge
  from every producer whose `provides` includes `k` to the consumer.
- If more than one producer provides the same key, this is a
  `manifest-error`. Rationale: attribute-name shadowing between
  producers hides intent; issuers must be explicit (add a `graph` block
  or rename the attribute).
- If a consumer names an attribute that no producer provides, the
  runtime SHALL still schedule the consumer; the missing attribute is
  the consumer's problem to handle via `ctx.get() -> none`.

## Attribute-bag semantics

- **Immutable within a verification.** Once written, an attribute value
  is fixed for the remainder of the run. This write-once (first-writer-
  wins) rule applies uniformly to every writer within a single
  verification pass: writes from inside a single component, writes
  across multiple `verify` components, and writes emitted by Phase 6
  `produce` role guests as they are merged into
  `RuntimeResult.produced_attributes`. See FC-0018 § Aggregation
  semantics for the Phase 6 aggregation surface that mirrors this rule
  across `produce` guests.
- **First writer wins is invalid.** If two producers attempt to write
  the same key, this is a `producer-conflict-error` — unlike a manifest
  cycle, this is a runtime error rather than a manifest error, because
  producers may emit unexpected attributes at runtime. The first
  writer's value remains the only value observable in the attribute
  bag for the rest of the verification; the second write raises the
  runtime error rather than silently overwriting.
- **Attributes are scoped to one verification.** They SHALL NOT persist
  across verifications and SHALL NOT be reachable from a second cookie
  evaluation, even if the runtime memoises component instantiation.

## Decision aggregation and grant integration

Version `0.1` defines a single, non-configurable aggregation function
that combines two independent output streams into a single result:

- **decision stream** — every `verify` component's output.
- **grant stream** — every `authorize` component's output (FC-0009).

Let `V₁ … Vₙ` be the outputs of every `verify` component in
`graph.verify` (or, absent an explicit graph, every component whose
role is `verify`), taken in graph order.

Let `A₁ … Aₘ` be the outputs of every `authorize` component
(FC-0009 §Grant-producing interface), taken in graph order.

For aggregation purposes, an `authorize` output of
`deny(explanation)` is projected to a synthetic verify output
`deny(deny-reason)` where:

- `code    = "fc.authz.authorizer-denied"`,
- `message = explanation.summary`.

The runtime aggregates over the concatenation `[V₁ … Vₙ, projected(A₁)
… projected(Aₘ)]` — call it `D₁ … Dₖ` — in the order given.

The final decision is:

- **`deny(reason)`** if any `Dᵢ = deny(reason)`. The reason is the
  first observed `deny` in aggregation order. Ties in a concurrent
  runtime are broken by the order the component was scheduled to
  start.
- **`challenge(request)`** if no `deny` is present and any
  `Dᵢ = challenge(request)`. The request is the first observed in
  aggregation order. Multiple concurrent challenges are collected only
  when the runtime is configured to gather all challenges; the default
  is first-wins.
- **`allow`** if no `deny` and no `challenge` is present and at least
  one `Dᵢ = allow`.
- **`abstain`** if every `Dᵢ = abstain`. This is the identity element:
  an all-abstain cookie is treated by the application as inconclusive.

This is a strict conjunction — every `verify` and `authorize`
component must agree to `allow` (or `abstain`) for the final decision
to be `allow`. Richer algebras (weighted, m-of-n) are deferred to a
future RFC.

### Grant integration

The `authorize` components' *positive* outputs (`ok(list<requested-
grant>)`) are unioned into the **effective grant set** **only if** the
final decision is `allow`. On `deny`, `challenge`, or `abstain`, all
requested grants are discarded and no capability is materialised.

The union rule:

- Grants for distinct `interface-id` values are kept as separate
  effective grants.
- Grants that share an `interface-id` are merged by taking the
  **intersection** of their operation and constraint sets — the more
  restrictive interpretation wins. This ensures grant conjunction
  cannot silently widen authority when two authorizers request
  overlapping interfaces with different narrowings.
- If two grants for the same interface disagree on a constraint whose
  narrowing predicate has no lower bound (e.g., mutually exclusive
  `authority` lists), the merge yields a grant with an empty
  operation set and the runtime discards it, logging an
  `authorizer-conflict` audit event.

Grants that survive union are passed to the broker (FC-0010) as the
effective grant set for the target component instantiation.

## Determinism

A verification is deterministic if:

- `ctx.now()` is fixed (§Phase 5).
- No capability introducing nondeterminism is imported by any executing
  component, or the runtime is configured to seed such capabilities
  deterministically.
- Component instantiation memoisation does not carry state across
  verifications (§Attribute-bag semantics).

Runtimes SHOULD provide a "deterministic mode" that:

- Rejects capabilities that introduce nondeterminism (`http`,
  `identity`, live TPM measurement, `random`) unless replaced by a
  seeded variant.
- Serialises component execution in graph-topological order rather
  than running eligible nodes concurrently.

Determinism is required for offline audit, formal verification, and
replay.

## Failure semantics

Errors are classified so that the runtime never conflates a framing
problem with a policy denial:

| Class                        | Origin                                       | Reported as    |
| ---------------------------- | -------------------------------------------- | -------------- |
| `framing-error`              | Bad envelope (FC-0002)                       | Not a decision |
| `signature-error`            | COSE signature invalid                       | Not a decision |
| `manifest-error`             | Schema violation, expiry, graph cycle        | Not a decision |
| `integrity-error`            | Component hash mismatch                      | Not a decision |
| `resolution-error`           | Referenced component fetch fails             | Not a decision |
| `instantiation-error`        | Undeclared capability, module rejected       | Not a decision |
| `execution-error`            | Trap, timeout, memory exhaustion             | See below      |
| `producer-conflict-error`    | Two producers wrote the same attribute       | See below      |

For `execution-error` and `producer-conflict-error`, the runtime SHALL
choose one of two behaviours based on its configuration:

- **Strict** (default): the whole verification fails; no decision is
  produced. This is safe for high-stakes deployments where any
  execution anomaly should surface loudly.
- **Fail-closed policy**: the failing component is treated as if it had
  returned `deny(reason)` where `code = "fc.runtime.execution-error"`
  and `message` describes the failure. This lets a cookie survive a
  buggy component at the cost of masking bugs.

The default is **strict**. `fail-closed policy` is opt-in per
deployment.

Runtimes SHALL surface all non-decision failures to the caller
distinctly from a `deny` — for example, via a separate error channel or a
tagged union in the runtime API. Applications MUST NOT rely on parsing
error messages to distinguish "policy said no" from "verifier could
not execute".

## Resource limits

The runtime SHALL enforce:

- Per-instance memory cap (recommended default 32 MiB).
- Per-invocation CPU budget (recommended default 100 ms).
- Per-verification total CPU budget (recommended default 1 s).
- Per-verification concurrency cap (recommended default 8).

Exceeding any of these is an `execution-error`. The specific values are
configuration, not specification; recommended defaults exist to keep
independent implementations broadly interoperable.

## Ordering of `produce`, `verify`, `authorize`, and `explain`

Within a single verification:

1. `produce` components run first, subject to graph dependencies.
2. `verify` and `authorize` components run once their consumed
   attributes are ready. They may run concurrently with one another —
   they have no data dependency between them.
3. Aggregation (§Decision aggregation and grant integration) combines
   the outputs.
4. `explain` components run after aggregation, against the completed
   attribute bag.

`delegate` components (FC-0007) are invoked only when a delegation is
being issued, on a separate path from the verification pipeline; they
do not participate in the ordering above.

An `explain` component that reads `fc.decision.final` (see below)
receives the final decision as an attribute. The runtime SHALL inject:

- `fc.decision.final` — the final decision variant tag as a string
  (`"allow"`, `"deny"`, `"abstain"`, `"challenge"`).
- `fc.decision.code` — for `deny` and `challenge`, the corresponding
  `code` string.
- `fc.grants.count` — the number of effective grants materialised for
  the target component instantiation (u64, string-encoded).

into the attribute bag before invoking `explain` components.

## Interaction with delegation

When a cookie carries a `delegation` record (FC-0003), the runtime SHALL:

1. Resolve the parent cookie (by cookie id) from a runtime-configured
   registry or from a bundled parent.
2. Verify the parent cookie recursively.
3. Reject if the parent is expired even when the delegate is not.
4. Compose components as specified in FC-0007.

The runtime SHALL enforce a configured maximum delegation depth
(recommended default: 8). Chains deeper than the limit are a
`manifest-error`.

## Observability

Runtimes SHOULD expose the following per verification:

- The list of components executed, with wall-clock and CPU-time.
- The per-component decision, if any.
- The final decision.
- The aggregated explanation, if produced.
- Any non-decision error class.

Observability output SHALL NOT include component memory dumps or the
contents of secrets fetched via capability interfaces without explicit
opt-in.

## Open questions

- **Decision algebra configurability.** Should the aggregation function
  be swappable per verifier (allow "any allow permits"), or fixed?
- **Streaming decisions.** Long-running attribute producers might
  benefit from streaming partial attributes; today they are one-shot.
- **Concurrent explain output.** Should `explain` components run in
  parallel with `verify` for latency, at the risk of racing against
  the final-decision injection?

## References

- FC-0002 — Artifact Format.
- FC-0003 — Manifest Schema.
- FC-0004 — Standard WIT Interfaces.
- FC-0006 — Trust and Signature Model.
- FC-0007 — Delegation Semantics.
- FC-0009 — Standard Capability Interfaces.
