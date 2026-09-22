# FC-0033 — Evidence Consistency and Attribute Revocation

- **Status:** Proposed
- **Version:** 0.1
- **Depends on:** FC-0001, FC-0004, FC-0006, FC-0009, FC-0013, FC-0024, FC-0029, FC-0031, FC-0032
- **Enables:** A generalized mechanism by which FortuneCookie policy can require mutable authorization evidence to be at least as fresh as some previously observed state, without introducing a global revision service and without requiring every attribute source to agree on a global time or revision. Turns *attribute revocation* — as distinct from capability revocation (FC-0013/FC-0024) and signature evidence (FC-0006) — into a first-class primitive.

## Change Log

- **0.1** (2026-09-22) — Initial. Introduces the *Evidence Bound* primitive (source-scoped, opaque revisions), a small WIT surface (`fortunecookie:evidence-bounds@0.1.0`) covering `source-id`, opaque `revision`, `consistency::{any, at-least}`, `evidence-query`, `evidence`, `unavailable-reason`, and `resolution`, an `evidence-source` interface with a single `resolve` verb, and a five-slice implementation sequence. Extends the evaluation result from `ALLOW | DENY` to `ALLOW | DENY | INDETERMINATE`, and pins attenuation-monotonicity for evidence bounds. Explicitly rejects a global FortuneCookie revision namespace.

## Metadata

- **Target:** WasmOS
- **Primary language:** Rust
- **Interface model:** WebAssembly Component Model / WIT
- **New WIT package:** `fortunecookie:evidence-bounds@0.1.0` (`wit/evidence-bounds/`)
- **New Rust crates:** `fc-evidence-bound`, `fc-evidence-resolver`

## Relationship to sibling specs

FC-0033 introduces a primitive that is orthogonal to every existing FortuneCookie mechanism:

- **FC-0006 (Signature and Evidence Model)** answers *"is the policy authentic?"* — cryptographic evidence bound to a decision. FC-0033 answers *"is the evidence used by that policy sufficiently fresh?"* Both are required for reliable authorization; neither substitutes for the other.
- **FC-0013 (Revocation Semantics)** and **FC-0024 (Revocation Transport and Cache)** govern *capability revocation* — "this FortuneCookie is no longer valid." FC-0033 governs *attribute revocation* — "this fact on which the FortuneCookie depends is no longer true." A cookie may remain perfectly valid while the attributes it appeals to have flipped; §22 makes this separation normative.
- **FC-0029 (Deferred Authorization)** owns the async/retry orchestration. FC-0033 does not invent a new retry mechanism: when a bound is unsatisfied the authorization engine returns `INDETERMINATE`, and orchestration decides whether to wait, poll, enqueue, or surface the failure. §16 pins this boundary.
- **FC-0031 (Application Security Model)** owns the predicate/attribute resolution seam that FC-0033 attaches to. FC-0033 is the concrete shape of the "leaf inputs" the FC-0031 registry today models as opaque predicates.
- **FC-0032 (Verified Authority)** owns the decision-evaluation path today. FC-0033's `ALLOW | DENY | INDETERMINATE` variant lands here.

FC-0033 does **not** replace any of the above. It fills a gap the existing model calls out but does not close: the Zanzibar-style *stale evidence problem*, solved without turning FortuneCookie into Zanzibar and without requiring FortuneCookie to own the underlying authorization database.

---

# 1. Problem

FortuneCookie authorization policy is cryptographically protected, but the facts consumed by that policy are not necessarily immutable.

A policy component may evaluate:

```text
employee(subject)
member(subject, project)
device_trusted(device)
resource_owner(subject, resource)
clearance(subject) >= SECRET
```

The FortuneCookie can establish exactly which signed policy is being executed, but the result remains dependent on the state observed by the attribute resolver.

The existing FortuneCookie design already identifies this boundary: eventually policy evaluation reaches leaf inputs such as identity, role, time, network state, and resource metadata, and those inputs must come from standardized interfaces or resolvers.

This creates a stale-evidence problem.

Consider:

```text
R100:
    member(alice, project-x) = true

R101:
    member(alice, project-x) = false

R102:
    sensitive resource created

R103:
    Alice presents FortuneCookie

Verifier:
    reads replica at R100
    member(alice, project-x) -> true

    ALLOW
```

The policy is authentic.

The FortuneCookie is authentic.

The verifier behaves correctly according to the state it observes.

The authorization result is nevertheless wrong because the evidence is stale.

This is analogous to Zanzibar's New Enemy Problem, but FortuneCookie cannot assume a single globally versioned authorization database. FortuneCookie policies may obtain evidence from arbitrary independent systems.

Therefore FortuneCookie requires a generalized mechanism for expressing:

> **The minimum acceptable freshness of mutable evidence used during authorization.**

This document calls that mechanism an **Evidence Bound**.

---

# 2. Design Goals

An implementation of this document MUST provide the following properties:

1. Policy can require evidence to be at least as fresh as some previously observed state.
2. Evidence freshness is scoped to the system that owns the evidence.
3. FortuneCookie does not require a global revision counter.
4. Revision identifiers are opaque to FortuneCookie.
5. Evidence sources define ordering semantics for their own revisions.
6. Attenuation may strengthen an evidence requirement but may never weaken one.
7. A verifier MUST NOT authorize when a required evidence bound cannot be satisfied.
8. Failure to obtain sufficiently fresh evidence MUST be distinguishable from authorization denial.
9. Evidence used for a decision can be retained for audit/attestation.
10. The mechanism must support both synchronous and asynchronous resolution.
11. Existing resolver implementations that do not support consistency tokens should remain usable where policy does not require bounded evidence.
12. FortuneCookie must not require Zanzibar, SpiceDB, a particular database, or any particular consistency implementation.

---

# 3. Non-goals

This mechanism does **not** provide globally linearizable authorization.

It does not require all attribute sources to agree on a global time or revision.

It does not solve malicious evidence providers.

It does not make arbitrary external data strongly consistent.

It does not automatically revoke an already-completed operation.

It does not require every authorization input to be versioned.

It does not replace policy signatures or capability attenuation.

The existing signature model (FC-0006) protects **policy integrity and provenance**.

Evidence bounds protect a different property:

```text
policy integrity     -> "Am I executing the intended rule?"

evidence consistency -> "Is the information used by that rule
                         sufficiently fresh?"
```

Both are required for reliable authorization.

---

# 4. Terminology

### Evidence

A fact supplied to policy evaluation.

Examples:

```text
member(alice, project-x) = true

department(alice) = engineering

resource-owner(document-7) = alice
```

### Evidence Source

The authoritative or delegated system responsible for resolving a class of evidence.

Examples might include:

```text
TegmentumIAM
HR
resource-store
device-trust-service
relationship-store
```

Each source has a stable `source-id`.

### Revision

An opaque value representing a source-specific consistency position.

Examples could internally be:

```text
database transaction ID
LSN
MVCC timestamp
Raft index
Zanzibar zookie
SpiceDB ZedToken
signed epoch
hash
version vector
```

FortuneCookie MUST NOT interpret the internal representation.

### Evidence Bound

A requirement constraining how fresh evidence must be.

Conceptually:

```text
source X must answer from state >= revision R
```

### Observation

Evidence actually used during authorization, including its source and revision.

---

# 5. Architectural Model

The authorization pipeline becomes:

```text
                    FortuneCookie
                         │
                         ▼
                 Policy Components
                         │
                         │ asks for
                         ▼
                 Evidence Resolver
                         │
                ┌────────┴────────┐
                │                 │
         Evidence Bound       Attribute Query
                │                 │
                └────────┬────────┘
                         ▼
                  Evidence Source
                         │
             ┌───────────┴───────────┐
             │                       │
      sufficiently fresh        too stale
             │                       │
             ▼                       ▼
       Evidence Value          UNSATISFIED
             │
             ▼
       Policy Evaluation
             │
       ┌─────┴─────┐
       │           │
      true        false
       │           │
       ▼           ▼
     ALLOW        DENY
```

There are consequently at least three semantically distinct outcomes:

```text
ALLOW
DENY
INDETERMINATE
```

`INDETERMINATE` means:

> The verifier could not establish whether the policy evaluates true or false under the required evidence constraints.

It MUST NOT be interpreted as `ALLOW`.

---

# 6. Source-Scoped Revisions

There MUST NOT be a FortuneCookie-global revision namespace.

This is invalid:

```text
minimum-revision = 193829
```

because FortuneCookie cannot know what system owns `193829`.

Instead:

```text
evidence-bound {
    source: "tegmentum:iam"
    revision: <opaque bytes>
}
```

Conceptually, a revision is therefore:

```text
(source-id, opaque-token)
```

The `source-id` determines how the token is interpreted and compared.

Two revisions from different sources MUST NOT be compared.

For example:

```text
TegmentumIAM:R100
ResourceStore:R500
```

Neither is globally before or after the other.

They define independent partial orders.

---

# 7. WIT Model

The initial interface is deliberately small. It lives in a new package `fortunecookie:evidence-bounds@0.1.0`, on disk at `wit/evidence-bounds/`.

```wit
package fortunecookie:evidence-bounds@0.1.0;

record source-id {
    namespace: string,
    name: string,
}

record revision {
    source: source-id,
    token: list<u8>,
}

variant consistency {
    any,
    at-least(revision),
}

record evidence-query {
    namespace: string,
    name: string,
    arguments: list<u8>,
    consistency: consistency,
}

record evidence {
    value: list<u8>,
    revision: option<revision>,
}

variant unavailable-reason {
    source-unavailable,
    insufficient-freshness(option<revision>),
    unsupported-consistency,
    timeout,
    invalid-request,
}

variant resolution {
    resolved(evidence),
    unavailable(unavailable-reason),
}

interface evidence-source {
    resolve: func(query: evidence-query) -> resolution;
}
```

This is intentionally generic.

The actual typed resolver APIs sit above this primitive.

---

# 8. Why Only `any` and `at-least` Initially

The consistency variant deliberately does **not** begin with:

```text
exact
latest
linearizable
bounded-staleness
snapshot
eventual
causal
```

unless implementation experience demonstrates a requirement.

The security property FortuneCookie currently needs is:

```text
any
```

or:

```text
at-least(R)
```

`at-least(R)` captures the important revocation case.

It means:

> Do not authorize using evidence representing state older than R.

This also maps cleanly onto systems such as Zanzibar.

Additional consistency modes can be introduced later without changing the core model — the variant is extensible.

---

# 9. Resolver Contract

A resolver receiving:

```text
query:
    member(alice, project-x)

consistency:
    at-least(R100)
```

MUST produce one of:

```text
RESOLVED(value, revision >= R100)

UNAVAILABLE(insufficient-freshness)

UNAVAILABLE(source-unavailable)

UNAVAILABLE(unsupported-consistency)

...
```

It MUST NOT return evidence from `R99` as though the request succeeded.

This is the critical invariant.

---

# 10. Opaque Revision Ordering

FortuneCookie itself MUST NOT implement:

```text
revision_a >= revision_b
```

The source adapter owns that operation.

The source-side interface signature is exactly:

```wit
interface evidence-source {
    resolve: func(query: evidence-query) -> resolution;
}
```

The resolver implementation interprets its revision representation.

For example, a PostgreSQL-backed implementation might map the opaque value onto an LSN or application revision.

A Zanzibar adapter could map it onto a zookie.

A SpiceDB adapter could map it onto a ZedToken.

FortuneCookie sees only:

```text
opaque bytes
```

This preserves backend independence.

---

# 11. Capturing Evidence Bounds

Evidence bounds arise when a trusted operation observes authorization state that subsequent authorization must not precede.

Consider:

```text
R100  Alice is project member

R101  Alice removed

R102  Secret created
```

When the resource is created, the application obtains the relevant consistency position:

```text
relationship-store:R101
```

The resulting resource, capability, or operation can carry:

```text
minimum-evidence:
    relationship-store >= R101
```

Later authorization cannot use R100.

This establishes the causal relationship:

```text
revocation
    ↓
R101
    ↓
resource creation
    ↓
bound >= R101
    ↓
future authorization
```

---

# 12. Evidence Bound Set

Because FortuneCookie can depend upon multiple systems, a single authorization operation may carry several bounds:

```text
EvidenceBounds {
    TegmentumIAM     >= A83F...
    RelationshipDB   >= 19C1...
    ResourceStore    >= 7D22...
}
```

The set represents a vector of independent source-specific lower bounds.

It is **not** a vector clock.

FortuneCookie does not infer causal relationships between the sources.

It merely preserves independent minimum observations.

---

# 13. Bound Composition

This is where the mechanism becomes particularly important for delegation.

Suppose capability C requires:

```text
IAM >= R100
```

and a delegate adds:

```text
IAM >= R120
```

The effective requirement is:

```text
IAM >= max(R100, R120)
```

assuming the source establishes that `R120` dominates `R100`.

The delegate may strengthen:

```text
R100 -> R120
```

but MUST NOT weaken:

```text
R100 -> R80
```

Therefore evidence bounds participate in FortuneCookie attenuation.

Conceptually:

```text
Authority(C2) ⊆ Authority(C1)
```

must include consistency requirements.

---

# 14. Partial Ordering and Incomparable Revisions

Do not assume every source's revision model forms a total order.

A source MAY report two revisions as:

```text
before
equal
after
incomparable
```

The internal source API should therefore anticipate:

```wit
enum revision-order {
    before,
    equal,
    after,
    incomparable,
}
```

For the initial implementation, sources that cannot establish domination SHOULD fail a requested `at-least` constraint rather than guess.

Security rule:

```text
cannot prove revision >= bound
        ↓
bound is unsatisfied
```

---

# 15. Authorization Outcomes

The evaluator exposes a richer result than the original Boolean prototype.

The original design intentionally began with Boolean authorization while leaving richer results open for later evolution.

Evidence consistency provides a concrete requirement for that evolution.

Model:

```wit
variant decision {
    allow(decision-evidence),
    deny(decision-evidence),
    indeterminate(indeterminate),
}

record indeterminate {
    reason: indeterminate-reason,
}

variant indeterminate-reason {
    evidence-unavailable(unavailable-reason),
    evaluation-error(string),
}
```

Do not collapse:

```text
DENY
```

and:

```text
INDETERMINATE
```

They mean different things.

A denial means:

```text
We evaluated the policy and it returned false.
```

Indeterminate means:

```text
We could not validly evaluate the policy.
```

Both are fail-closed for access control, but operationally they are very different.

---

# 16. Integration With Async FortuneCookie Evaluation

This design uses the FC-0029 asynchronous/deferred execution machinery rather than inventing a separate retry mechanism.

Suppose:

```text
required:
    IAM >= R500

replica:
    IAM = R497
```

The resolver returns:

```text
unavailable(
    insufficient-freshness(
        observed = R497
    )
)
```

The authorization engine can then surface:

```text
INDETERMINATE
    dependency = IAM
    reason = consistency-bound-unsatisfied
```

The orchestration layer can:

```text
wait
poll
enqueue
subscribe
request human action
timeout
```

depending upon policy.

The authorization primitive itself MUST NOT choose the retry strategy.

That belongs to orchestration.

---

# 17. Evidence Receipt

Every successful resolution SHOULD produce evidence metadata:

```text
EvidenceReceipt {
    source
    revision
    query-digest
    value-digest
}
```

Concretely:

```text
source:       tegmentum:iam
revision:     <opaque>
query_digest: SHA-256(...)
value_digest: SHA-256(...)
```

This gives FortuneCookie an auditable record of:

> What evidence caused this authorization decision?

The actual value need not always be persisted.

That matters for sensitive attributes.

A digest may be sufficient.

---

# 18. Decision Attestation

The evaluator SHOULD be able to construct:

```text
DecisionAttestation {
    fortune_cookie_id
    policy_component_ids[]
    evidence_receipts[]
    decision
    evaluated_at
}
```

Future versions MAY sign this structure.

This yields a useful distinction:

```text
Capability
    says what MAY authorize

Evidence
    says what was observed

Decision
    says what happened

Attestation
    proves how the decision was reached
```

This SHALL initially be treated as an audit artifact, not part of the security-critical protocol unless a consumer explicitly requires it.

---

# 19. Caching

Evidence caching is permitted.

A cache entry MUST retain its revision:

```text
CacheEntry {
    value
    source
    revision
}
```

Given:

```text
cache revision = R150
required bound = R100
```

the cached value MAY be used.

Given:

```text
cache revision = R90
required bound = R100
```

it MUST NOT be used.

This gives FortuneCookie the same important performance property that motivates Zanzibar's consistency-token design:

**freshness requirements do not imply disabling caches.**

They constrain which cached results are admissible.

---

# 20. Unversioned Sources

Some sources cannot provide revisions.

Those sources can still satisfy:

```text
consistency = any
```

They cannot satisfy:

```text
consistency = at-least(...)
```

and MUST return:

```text
unsupported-consistency
```

Adapters MUST NOT synthesize timestamps or revisions on behalf of an unversioned source.

Doing so would imply a consistency guarantee the underlying source does not provide.

---

# 21. Time Is Not a Revision

Do not conflate:

```text
observed-at = 14:32:11
```

with:

```text
revision = R3817
```

A timestamp tells us when an observation occurred.

It does not necessarily tell us what state was observed.

A replica queried at 14:32 may still expose state from 14:30.

Therefore:

```text
timestamp != consistency position
```

Sources MAY use timestamps internally if their consistency semantics make them meaningful, but FortuneCookie MUST NOT assume this.

---

# 22. Revocation

This architecture makes capability revocation and attribute revocation separate concerns.

### Capability revocation

```text
"This FortuneCookie itself is no longer valid."
```

This is the concern of FC-0013 (Revocation Semantics) and FC-0024 (Revocation Transport and Cache). Signed `.fcrev` revocation-set envelopes carry cookie/signer/key IDs and the monotonic-epoch guard.

### Attribute revocation

```text
"This fact on which the FortuneCookie depends
is no longer true."
```

This is the concern of FC-0033.

Example:

```text
FortuneCookie remains valid.

member(alice, project-x)
changes true -> false.
```

Evidence consistency ensures that an authorization decision cannot inappropriately satisfy a required bound using the older `true`.

Thus evidence bounds provide the mechanism necessary to make mutable attribute revocation reliable in distributed deployments — without extending FC-0013's revocation-set schema, whose purpose is different.

---

# 23. Positive Changes

FC-0033 MUST NOT be implemented specifically as a revocation API.

The mechanism must also handle:

```text
false -> true
```

and:

```text
A -> B
```

For example:

```text
clearance(alice) = CONFIDENTIAL

             ↓

clearance(alice) = SECRET
```

A request requiring the new state can specify the revision at which that change became visible.

Therefore the primitive is:

> **freshness of mutable authorization evidence**

rather than:

> revocation list.

---

# 24. Failure Semantics

The following rule is absolute:

```text
required evidence freshness cannot be established
                         ↓
                    NEVER ALLOW
```

However:

```text
insufficient freshness != DENY
```

The authorization engine returns `INDETERMINATE`.

The caller MAY choose to map that to an HTTP response such as:

```text
403
503
retryable application error
queued operation
```

depending upon context.

FortuneCookie MUST NOT prescribe transport semantics.

---

# 25. Security Invariants

Implementation tests MUST enforce at least these invariants.

**Invariant 1 — no stale success**

A resolver MUST NOT satisfy:

```text
at-least(R)
```

with evidence known to precede R.

**Invariant 2 — no cross-source comparison**

```text
source-A:R1
```

cannot satisfy:

```text
source-B:R1
```

even if the opaque bytes happen to be identical.

**Invariant 3 — attenuation is monotonic**

Delegation cannot weaken an inherited evidence bound.

**Invariant 4 — unknown ordering fails closed**

If the resolver cannot establish:

```text
observed >= required
```

the bound is unsatisfied.

**Invariant 5 — unversioned evidence cannot satisfy a bound**

Evidence without a consistency position cannot satisfy `at-least`.

**Invariant 6 — cache entries preserve revision**

Cached evidence never loses its source/revision metadata.

**Invariant 7 — indeterminate never becomes implicit allow**

Every integration layer must explicitly handle it.

---

# 26. Reference Rust Types

The reference Rust implementation begins approximately as:

```rust
pub struct SourceId {
    pub namespace: String,
    pub name: String,
}

pub struct Revision {
    pub source: SourceId,
    pub token: Vec<u8>,
}

pub enum Consistency {
    Any,
    AtLeast(Revision),
}

pub struct EvidenceQuery {
    pub namespace: String,
    pub name: String,
    pub arguments: Vec<u8>,
    pub consistency: Consistency,
}

pub struct Evidence {
    pub value: Vec<u8>,
    pub revision: Option<Revision>,
}

pub enum UnavailableReason {
    SourceUnavailable,
    InsufficientFreshness {
        observed: Option<Revision>,
    },
    UnsupportedConsistency,
    Timeout,
    InvalidRequest,
}

pub enum Resolution {
    Resolved(Evidence),
    Unavailable(UnavailableReason),
}
```

These types stay close to the WIT representation.

Higher-level typed APIs can be generated or wrapped around them.

---

# 27. Implementation Phases

Implementation proceeds in five bounded slices.

**Slice 1 — Evidence identity and revisions.** Add the `fortunecookie:evidence-bounds@0.1.0` WIT package and the reference Rust crates `fc-evidence-bound` (types + comparison seam) and `fc-evidence-resolver` (resolver trait + no-op adapter). No behavioral changes to existing authorization beyond carrying metadata. This slice may be reviewed and merged independently.

**Slice 2 — Enforcement.** Implement `at-least` in one controlled resolver. Add `insufficient-freshness` and `unsupported-consistency` end-to-end. Prove that stale evidence can never produce `ALLOW` via targeted tests. Still no consumer-visible decision-shape change.

**Slice 3 — Decision model.** Replace internal Boolean-only evaluation in the FC-0032 decision path with `ALLOW | DENY | INDETERMINATE`. Preserve the simple Boolean-facing compatibility API by mapping both `DENY` and `INDETERMINATE` to `false` at the compatibility surface, while giving new callers the enriched result.

**Slice 4 — Attenuation and composition.** Carry evidence bounds through FortuneCookie delegation (`fc-broker-attenuation`) and prove that delegation can strengthen but never weaken them.

**Slice 5 — Async integration and receipts.** Connect unsatisfied freshness requirements to the FC-0029 deferred/asynchronous machinery. Add `EvidenceReceipt` and `DecisionAttestation` diagnostics.

Do not implement generalized distributed clocks, global sequencing, or cross-source causal inference during these slices.

---

# 28. Required Falsification Tests

The implementation MUST include adversarial tests rather than merely happy-path unit tests.

The most important test is:

```text
1. subject has permission at R1
2. resolver cache stores ALLOW evidence at R1
3. permission revoked at R2
4. protected state records minimum bound R2
5. subject presents otherwise-valid FortuneCookie
6. resolver attempts cached R1 answer

EXPECTED:
    authorization cannot return ALLOW
```

Then test:

```text
7. resolver advances to R2
8. member(...) = false

EXPECTED:
    DENY
```

This distinguishes:

```text
R1 -> INDETERMINATE
R2 -> DENY
```

which is precisely the semantic distinction the model requires.

Also test grant:

```text
R1: member = false
R2: member = true

bound = R2
stale R1 -> INDETERMINATE
fresh R2 -> ALLOW
```

This proves the mechanism is not accidentally implemented as merely a revocation list.

---

# 29. Architectural Boundary

The most important implementation boundary is:

```text
FortuneCookie
    owns:
        evidence requirements
        source identity
        opaque bounds
        bound composition
        authorization semantics

Evidence source
    owns:
        revision representation
        revision ordering
        storage consistency
        waiting for revision availability
        actual attribute resolution

Orchestration
    owns:
        retries
        polling
        queues
        notification
        timeout policy
```

Backend consistency mechanics MUST NOT leak into FortuneCookie policy.

A Wasm component MUST be able to say, effectively:

```text
I require evidence from source X
at least as fresh as position Y.
```

It MUST NOT need to know whether Y is a Raft index, database LSN, zookie, ZedToken, or something invented.

---

# 30. Resulting FortuneCookie Model

FC-0033 fills a gap in the earlier FortuneCookie architecture.

The original model can be summarized as:

```text
signed executable policy
        +
standardized inputs
        =
authorization
```

The revised model becomes:

```text
               FortuneCookie
                     │
          ┌──────────┴──────────┐
          │                     │
        POLICY                EVIDENCE
          │                     │
   signed components         resolvers
          │                     │
   delegation             source identity
   attenuation            opaque revisions
   signatures             evidence bounds
          │                     │
          └──────────┬──────────┘
                     │
                     ▼
                 EVALUATION
                     │
           ┌─────────┼─────────┐
           │         │         │
         ALLOW      DENY   INDETERMINATE
                              │
                              ▼
                    async/deferred handling
```

The conceptual rule is:

> **A FortuneCookie determines what must be true to exercise a capability. An Evidence Bound determines how recent our knowledge of those truths must be.**

That is the abstraction preserved throughout implementation. It solves the Zanzibar-style stale-authorization problem without turning FortuneCookie into Zanzibar or requiring FortuneCookie to own the underlying authorization database. It also fits FortuneCookie's core principle that it is portable executable authorization rather than a centralized authorization service.

One implementation detail this document is strict about: **do not build a global FortuneCookie revision service.** The source-scoped opaque bound is the abstraction. A global sequencer would introduce centralized infrastructure that FortuneCookie fundamentally does not need.

---

# Appendix A — Reference Crate Layout

The reference implementation adds two crates under `fortunecookie/runtime/crates/` to keep the new primitive independent of the existing capability-revocation stack (FC-0013/FC-0024, crate `fc-revocation`) and of the artifact resolver (crate `fc-resolver`):

| Crate | Responsibility |
| --- | --- |
| `fc-evidence-bound` | Rust mirror of the WIT record types (`SourceId`, `Revision`, `Consistency`, `EvidenceBounds` set) + attenuation composition (§13) + partial-order seam (§14). No I/O. |
| `fc-evidence-resolver` | Resolver trait (§10) + a no-op `Any`-only adapter for existing unversioned sources (§20) + an in-memory cache honouring §19. Depends on `fc-evidence-bound`. |

Consumers wire in over the trait; concrete resolver adapters (Zanzibar, SpiceDB, database-LSN, etc.) live in their own crates outside this workspace, exactly as FC-0026/FC-0027/FC-0028 bridges do for other external systems.

The Slice 3 decision-model change lands in `security-model-verifier` and its FC-0032 callers (`fc-authz-manager`). The Slice 4 attenuation change lands in `fc-broker-attenuation`. The Slice 5 async wiring lands in `fc-runtime` and the FC-0029 deferred-authorization crates.

---

# Appendix B — What This Document Does NOT Change

For the avoidance of doubt:

- FC-0002 artifact envelope, FC-0006 signature model, and the FC-0013/FC-0024 revocation-set schema are **unchanged**.
- FC-0011 standard capability vocabulary is **unchanged**; capability descriptors may optionally carry an `EvidenceBounds` set but the existing shape is preserved.
- The FC-0031 predicate registry is **unchanged** in its ABI; a predicate resolver MAY additionally implement `evidence-source` from `fortunecookie:evidence-bounds@0.1.0`, but is not required to.
- The FC-0032 Z3 verifier's authority-envelope model is **unchanged**; evidence bounds are orthogonal metadata that do not participate in the containment property.

A future amendment MAY revisit whether the FC-0032 verifier can reason about evidence bounds as first-class constraints. It does not do so in this version.
