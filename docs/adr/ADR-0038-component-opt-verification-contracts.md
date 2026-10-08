# ADR 0038 — Component-opt verification-contract metadata

- **Status:** Accepted (2026-10-08)
- **Date:** 2026-10-08
- **Supersedes:** —
- **Superseded by:** —
- **Related docs (this repo):**
  `docs/adr/ADR-0037-formal-verification-architecture.md` — the parent
  decision this ADR extends into the `component-opt` pass pipeline,
  `docs/design/formal-verification-roadmap.md` §3 — Phase 3's
  scope for pass-contract metadata,
  `verification/component-model/contracts/canonical-abi.md` — the
  observation envelope passes claim to preserve.

## Context

ADR-0037 introduced a formal verification subsystem with explicit
observation semantics. `component-opt` passes rewrite the Component
IR; some of them are strictly structural (dead-port elimination,
alias canonicalization) while others touch resource ownership,
canonical ABI representations, or linking shape.

The current `Pass` trait declares `name()` and `doc()` but says
nothing about which semantic properties a pass preserves. Review
has to re-derive the obligations from reading each pass's `run()`
body. That is unsustainable as the pipeline grows past the current
~5 passes; it also makes cross-pass verification impossible to
automate.

The design (ADR-0037 §8.1) proposed `VerificationContract` metadata
attached to each pass:

```text
pub struct VerificationContract {
    pub pass_id: String,
    pub version: u32,
    pub semantic_domains: Vec<SemanticDomain>,
    pub preconditions: Vec<PredicateId>,
    pub preserved_properties: Vec<PropertyId>,
    pub verification_strategy: VerificationStrategy,
}
```

The question for this ADR is **how** to attach it without violating
ADR-0037 FV-009 (no production crate depends on `cm-verification`).

## Decision

Declare `VerificationContract` as **pure metadata** in `component-opt`
itself, as part of the `Pass` trait:

```rust
pub trait Pass {
    fn name(&self) -> &'static str;
    fn doc(&self) -> &'static str { "" }

    fn verification_contract(&self) -> VerificationContract {
        VerificationContract::default()
    }

    fn run(&self, ...) -> Result<PassOutcome, PassResult>;
}
```

The `cm-verification` orchestrator imports `component-opt` (one-way
dev-time dep) and reads each pass's contract through
`ir_equivalence::snapshot(&c)`, which produces a serializable
`PassContract` for evidence bundles.

### What `VerificationContract` is NOT

- Not a runtime check. It is pure declaration. No `Pass::run()`
  consults its own contract.
- Not an opt-in enforcement gate. Populating a contract is a style
  choice today; a future pipeline-verify mode will enforce
  contract-preserved properties at run time.
- Not required. The default is the empty contract — a pass that
  truly only moves identifiers around (like `binding-canonicalize`)
  legitimately declares nothing.
- Not a code dep on `cm-verification`. The arrow is strictly:
  `cm-verification` → `component-opt`. FV-009 holds.

### Field semantics

- **`pass_id`** — matches `Pass::name()`. The orchestrator keys
  per-pass evidence bundles by this id.
- **`version`** — monotonic. Bump when the pass's preserved-property
  guarantees change (not when the implementation changes but the
  guarantees are identical).
- **`semantic_domains`** — coarse filter listing which domains the
  pass could touch. The orchestrator uses this to decide whether a
  per-domain check applies. A pass claiming `[Structural]` opts out
  of resource / ABI / authority checks; the orchestrator can skip
  them cheaply.
- **`preconditions`** — named predicates the pass requires. Resolved
  against a registry; a missing name is a loud error at
  orchestrator load time.
- **`preserved_properties`** — named invariants the pass CLAIMS to
  preserve. Names use the `cm.<contract>:<property>` syntax so a
  property defined in the resource-lifecycle contract and preserved
  by a resource-touching pass reads naturally.
- **`verification_strategy`** — how the orchestrator should check
  this pass. `Structural` runs invariant checks only; `SmtEquivalence`
  opens the Z3 backend (phase-3-plus); `DifferentialExecution`
  compares against a reference adapter; `ModelChecked` runs TLC
  against the declared contract.

### Rollout

- Populate `verification_contract()` on every pass as a follow-on
  commit per pass; the default is safe.
- Treat the empty contract as a style issue for review on new
  passes touching resource / ABI / authority domains.
- A future CI lint (Phase 6.4 of the roadmap, mechanical FV-009
  dep-check) will flag passes that touch those domains without a
  non-default contract.

## Consequences

### Positive

- Passes declare their obligations in-line; review becomes
  verification-aware without extra docs to keep in sync.
- Cross-pass pipeline verification becomes mechanical: given
  pass A declares it preserves `cm.resource-lifecycle:*` and pass
  B declares it preserves `cm.canonical-abi-lifecycle:*`, the
  pipeline composition's claimed envelope is their union, checkable
  programmatically.
- The Z3 backend (lands with the sibling `component-opt-z3-wasmos`
  crate when ready) attaches to this metadata directly — no second
  configuration surface.

### Negative

- One extra method on the `Pass` trait. Default impl avoids
  per-pass boilerplate; the cost is a tiny bit of trait-surface
  bloat.
- Pass authors need to understand the observation envelope to
  populate the contract honestly. Mitigated by
  `verification/component-model/contracts/observations.md` being
  the single source of truth for what counts as observable.

### Non-goals

- Not a replacement for existing pass tests. Each pass still
  carries its own unit tests; the contract metadata is an
  additional axis.
- Not a path to a production SMT dependency on
  `component-opt`. Only `cm-verification` consumes the contract,
  and only at dev time.
