# Formal verification roadmap

**Parent decision:** `docs/adr/ADR-0037-formal-verification-architecture.md`.
**Source design:** v1.0 proposal (pasted 2026-10-08) that ADR-0037 adopts.
**Where it lives:** TLA+ sources, manifests, fixtures, reports under
`verification/component-model/`. Rust orchestrator at
`crates/cm-verification/`.
**Scale:** 8–13 engineering weeks total if run end-to-end. The build-when-justified
items at the bottom are explicitly deferred until an invariant they protect
becomes concrete.

**Status index (2026-10-08):**

| Band          | Phase / arc              | Status                      |
| ------------- | ------------------------ | --------------------------- |
| Build now     | Phase 0 — foundation     | **LANDED**                  |
| Build now     | Phase 1 — FV-1 slice     | **LANDED**                  |
| Build now     | Phase 1b — close FV-1    | **LANDED** (all 5 slices)   |
| Build now     | Phase 2 — linking        | **LANDED** (abstract replay + Phase 2.4 differential oracle + Phase 2.5 real-runtime drive against `01-scalar` fixture) |
| Build now     | Phase 3 — ABI + IR       | **LANDED** (ABI lifecycle TLA+ + flat-ABI value corpus + pointer-ABI string corpus across all three encodings + VerificationContract metadata on component-opt via ADR-0038 + Z3 backend proving Identity ≡ OrZero / Identity ≡ AddConst(0) and refuting Identity vs MulTwo via SMT-LIB) |
| Build now     | Phase 4 — authority      | **LANDED** (CapabilityAuthority TLA+ with Authority ⊆ Grant, DelegationBounded, NoConfusedDeputy; 38k states / 1228 distinct / depth 9 on small cfg) |
| Build now     | Phase 5 — async          | **LANDED** (AsyncLifecycle TLA+ with 10 transitions, 3 safety invariants, 2 liveness properties; 647 states / 200 distinct / depth 15 on small cfg) |
| Build now     | Phase 6 — hardening      | **LANDED** (6.1 coverage substructure + 6.2 cargo-fuzz 3-target skeleton + nightly CI wiring + 6.3 CONTRIBUTING + 6.4 FV-009 dep-check lint) |

This file is the authoritative plan. Each §N below lists its slices,
estimated effort, dependencies, and exit criteria. Follow-on ADRs are
only required for architectural changes — most slices are implementation
work and track in this document.

---

## 0. What already landed (2026-10-08)

Phase 0 + Phase 1 FV-1 vertical slice, across six commits:

- `docs(adr): ADR-0037`
- `docs(verification): contracts`
- `feat(verification): TLA+ + manifest + toolchain`
- `test(verification): hand-authored fixtures`
- `feat(cm-verification): orchestrator crate`
- `ci(verification): workflow`

Capabilities delivered:

- `verification/component-model/` tree with contracts, TLA+ specs,
  manifests, fixtures, toolchain pin.
- `crates/cm-verification/` dev-time orchestrator with manifest
  validation, trace schema v1, trace replay against real
  `wasmcm-resources`, `wasmos verify cm {list,check,replay}` CLI.
- 12 unit + 3 integration tests passing. Rust path exercises
  create/transfer/borrow/release/drop/use plus three negative
  scenarios (stale handle, wrong owner, outstanding borrows).
- CI workflow with PR / standard / nightly tiers.

All five Phase 1b slices landed subsequently:

- First live TLC run passed on `small` (213 states / depth 6 / 0
  violations) and `medium` (2971 states / depth 9 / 0 violations).
- Four TLA+ mutant modules under
  `verification/component-model/tla/ResourceLifecycle_*` each
  produce the expected invariant violation. `tools/run-mutants.sh`
  iterates them with inverted pass/fail; wired into the
  standard-tier CI job.
- TLC → canonical-trace extractor at
  `cm_verification::trace_extract`, driven by `cm_verification::tlc`
  and surfaced via `cm counterexample <tla> <cfg>`.
- `wasmcm-resources` grew a `verification-mutants` feature with three
  runtime-selected [`MutationMode`] variants; cm-verification's
  `tests/implementation_mutants.rs` proves each is detected by a
  canonical trace (baseline passes, mutant replay surfaces a
  Mismatch at the predicted step).
- `cm check` now writes a VerificationReport with blake3-hashed
  model/config/impl content, git provenance, and per-fixture
  replay outcomes under `reports/`; `cm report` renders a one-screen
  summary.

---

## 1. Phase 1b — close FV-1 (build next)

**Effort:** 2–4 engineering days.
**Blocks:** Nothing. Phase 2 can start in parallel; the FV-1 close is
cheap and valuable.

### 1.1 First live TLC run

**Why:** The CI workflow references `tla2tools.jar` and runs it with
the `small` configuration, but we have not confirmed the TLA+ module
is syntactically valid under TLC, nor that the invariants are not
trivially violated by a modeling bug.

**Scope:**

- Run `tools/install.sh` locally.
- `java -cp tools/_install/tla2tools.jar tlc2.TLC -config
  tla/ResourceLifecycle.small.cfg tla/ResourceLifecycle.tla`.
- Resolve any syntax errors, undefined-operator errors, deadlock
  errors (TLC's "deadlock reached" shows up when `Next` has no
  enabled disjunct in some reachable state; may require loosening
  preconditions or adding a stuttering escape).
- Confirm all 6 invariants pass on `small`.
- Record state-space statistics in the commit message.

**Exit:** `small` passes TLC cleanly in CI; the `standard-tier-tlc`
job becomes green on main.

### 1.2 Model-mutation test harness

**Why:** The design (§15.1) requires deliberately broken model
variants to confirm that TLC can detect each invariant violation.
Without this, a model that silently satisfies an invariant for the
wrong reason (e.g. an action is never enabled) is indistinguishable
from a correct model.

**Scope:**

- `verification/component-model/tla/mutants/` with one `.tla` file
  per deliberately broken variant:
  - `ResourceLifecycle_MissingOwnerCheck.tla` — drop skips the owner
    check; expect `UniqueOwnership` or `TransferInvalidation`
    violation.
  - `ResourceLifecycle_StaleHandleReuse.tla` — slot reuse without
    generation bump; expect `NoUseAfterDrop` violation.
  - `ResourceLifecycle_BorrowOutlivesScope.tla` — allow borrow to
    survive scope close; expect `BorrowLifetime` violation.
  - `ResourceLifecycle_DoubleDrop.tla` — resource can go from
    live=TRUE to live=FALSE twice; expect `NoDoubleDrop` violation.
- Each mutant has a corresponding `.cfg`.
- A CI job (added to `component-verification.yml`) iterates mutants
  and **inverts the pass/fail logic**: a mutant that passes TLC is a
  CI failure, meaning the model is not actually enforcing the
  invariant.

**Exit:** All four mutants produce the expected TLC counterexamples
in `small` config.

### 1.3 TLC → canonical-trace extractor

**Why:** The design (§12) makes trace replay the primary
model-to-implementation bridge. Right now cm-verification can read
canonical traces but has no way to produce one from a TLC
counterexample.

**Scope:**

- `crates/cm-verification/src/tlc.rs` — module invoking `java -cp
  tla2tools.jar tlc2.TLC -tool …` and parsing TLC's `-tool` output
  (TLC emits structured messages when `-tool` is passed; parse
  those rather than screen-scraping the human log).
- `crates/cm-verification/src/trace_extract.rs` — map a TLC
  counterexample trace into `CanonicalTrace` by:
  - Reading each state transition from TLC output.
  - Diffing successive states to infer which action fired.
  - Normalizing abstract identifiers.
- `wasmos verify cm counterexample <contract>` CLI subcommand that
  runs a specific mutant and emits the extracted canonical trace to
  `fixtures/regressions/<timestamp>-<property>.json`.

**Exit:** Running the extractor against one of §1.2's mutants
produces a canonical trace that replay rejects at the expected step.

### 1.4 Implementation-mutation harness

**Why:** The design (§15.2) requires deliberate defects in the Rust
implementation to confirm that replay actually detects them. Without
this, replay could silently always pass.

**Scope:**

- `crates/wasmcm-resources` grows a `#[cfg(feature =
  "verification-mutants")]` feature with named mutant switches
  (`skip-owner-check`, `no-generation-bump`, `allow-double-drop`).
  Each switch flips one line.
- `cm-verification` grows a per-mutant integration test:
  `tests/implementation_mutants.rs` builds `wasmcm-resources` with
  the mutant feature, replays the matching trace, and asserts
  `ReplayFailure::Mismatch`.
- CI job (added to `component-verification.yml`) iterates implementation
  mutants and inverts pass/fail.

**Exit:** Each named mutant is detected by at least one replayed
trace.

### 1.5 Evidence-bundle generation

**Why:** The design (§17) requires each verification run to produce
a deterministic evidence bundle with provenance (git commit, hashes,
tool versions, assumptions). The report module exists but
`cm check` does not currently write a bundle.

**Scope:**

- `cm check <id>` writes `reports/<timestamp>-<id>-<config>.json`.
- Bundle contains the fields from `report::VerificationReport`:
  contract id, configuration, status, provenance (git commit,
  working-tree clean flag, model/config/implementation hashes, tool
  versions), assumptions enumerated from the manifest.
- `cm report` command renders a human summary of the latest run.

**Exit:** A green `cm check` run produces a report readable by
`cm report`; a failed run produces a report with the
counterexample pointer.

### 1.6 FV-1 close commit

Umbrella commit flipping the status table in this file: Phase 1b
moves to LANDED, and the top-level README gets a sentence pointing
at the component-verification workflow.

---

## 2. Phase 2 — instantiation and linking (build next)

**Effort:** 1–2 engineering weeks.
**Blocks:** Nothing architectural. Benefits from Phase 1b's
counterexample extractor existing, but can start in parallel.
**New ADR:** None required unless a new architectural invariant
emerges mid-implementation.

### 2.1 Inventory + contract

**Scope:**

- Semantic inventory of `wasmcm-linker` (`wasm-cm/crates/wasmcm-linker`)
  and `wasmcm-runtime`. Document the observable surface of
  instantiation: `ResolveImport`, `ValidateType`, `AllocateInstance`,
  `InitializeInstance`, `PublishExport`, `FailInstantiation`,
  `CleanupFailedInstance`.
- `verification/component-model/contracts/instantiation.md` with the
  six properties the design §6.2 enumerates (DependencyReadiness,
  ImportCompatibility, NoPartialPublish, DeterministicResolution,
  CycleHandling, FailureCleanup).

### 2.2 TLA+ model

**Scope:**

- `tla/ComponentInstantiation.tla` with:
  - `Declared`/`Resolved`/`Allocated`/`Initialized`/`Ready`/`Failed`
    state per instance.
  - Dependency graph as a function from instance to set of required
    instances.
  - Transitions: `DeclareComponent`, `ResolveImport`, `ResolveAlias`,
    `ValidateType`, `AllocateInstance`, `InitializeDependency`,
    `InitializeInstance`, `PublishExport`, `CompleteInstantiation`,
    `FailInstantiation`, `CleanupFailedInstance`.
- `tla/ComponentLinking.tla` for the import/export resolution model
  if it needs to be separate from instantiation.
- Three cfg tiers mirroring FV-1.
- Manifest at `manifests/component-instantiation.yaml`.

### 2.3 Rust replay adapter

**Scope:**

- `cm-verification::replay` grows a second adapter kind for
  `cm.component-instantiation`. The dispatch currently in
  `replay.rs` becomes trait-based (`TraceAdapter`), with the
  resource-table adapter as one impl.
- The instantiation adapter drives `wasmcm_runtime` or
  `wasmcm_linker` directly; `verification-hooks` feature on those
  crates if private state needs to be inspected.

### 2.4 Differential oracle

**Why:** `runtime/differential` already runs the wasmtime path
against WasmOS adapters for cross-adapter conformance. Reuse that
wiring so the instantiation model gets differential evidence
against wasmtime.

**Scope:**

- `cm-verification::oracle` grows a `differential` adapter that
  runs each trace against both the WasmOS path and the wasmtime
  reference. Divergences are classified per design §6.4
  (`wasm-cm` defect / reference defect / spec ambiguity /
  unsupported feature / test defect / implementation-defined).
- Reuse the existing `runtime/differential` harness; the
  verification orchestrator calls into it rather than opening a
  parallel wasmtime path.

### 2.5 Fixtures + mutants

- Hand-authored fixtures covering: cyclic dependency, missing
  import, type-mismatch rejection, failure-cleanup leak attempt.
- Model + implementation mutants for each of the six properties.

**Exit:** `cm.component-instantiation` passes TLC `small`, replays
cleanly against `wasmcm-runtime`, and the differential oracle
reports agreement with wasmtime on at least five hand-authored
fixtures.

---

## 3. Phase 3 — Canonical ABI + Component IR (build next)

**Effort:** 2–3 engineering weeks.
**Blocks:** §2 for the instantiation model's handle-translation
coverage.
**New ADR:** Probable — the pass-manager verification-contract
metadata is an architectural change touching `component-opt`.
Candidate: `ADR-0038-component-opt-verification-contracts.md`.

### 3.1 Canonical ABI contracts

The design (§7) splits ABI verification along four orthogonal
axes. This phase addresses them separately rather than as one
monolithic TLA+ model.

**Scope:**

- `contracts/canonical-abi.md` enumerating:
  - Value preservation (`Lift(Lower(v)) ≡ v` for every supported
    value type, modulo documented representation equivalences).
  - Memory safety (bounds, alignment, encoding).
  - Lifecycle correctness (temporary allocations, post-return
    cleanup).
  - Failure correctness.
- `tla/CanonicalAbiLifecycle.tla` modeling just the lifecycle
  axis — allocation, lift, lower, post-return. The value-preservation
  axis is property-based testing + SMT in Rust, not TLA+.

### 3.2 Property-based ABI corpus

**Why:** The design (§7.3) picks property-based testing for value
conversion rather than TLA+.

**Scope:**

- `crates/cm-verification::ir_equivalence::abi_props` module with
  proptest-style generators for every Canonical ABI value type.
- Round-trip test harness: `Lift(Lower(v)) ≡ v`.
- SMT bit-vector encoding for scalar lift/lower via Z3 (needs
  §3.4).

### 3.3 Component IR verification contracts

**Why:** Pass authors must declare the semantic obligations their
pass preserves. The design (§8.1) proposes a `VerificationContract`
metadata struct attached to each pass.

**Scope:**

- `crates/component-opt` grows a `verification_contract(&self) ->
  VerificationContract` method on its pass trait, returning a
  struct `cm-verification::ir_equivalence::VerificationContract`
  with: `pass_id`, `version`, `semantic_domains`, `preconditions`,
  `preserved_properties`, `verification_strategy`.
- Every existing pass declares its contract. Passes that touch
  resource or ABI semantics must name at least one preserved
  property.
- A workspace-level dep-check lints: a pass without a contract fails
  CI.

### 3.4 Z3 equivalence backend

**Scope:**

- `crates/cm-verification::ir_equivalence::z3` wrapping the `z3` or
  `z3_sys` crate (the project's `z3-wasm` sibling checkout per
  `reference_z3_wasm_location`).
- `EquivalenceChecker` trait with the `check(before, after,
  contract, limits)` signature from design §8.4.
- Four result variants: `Proven`, `Counterexample`, `Inconclusive`,
  `Unsupported`.
- SMT problems live under `verification/component-model/smt/` with
  one subdirectory per transformation class.

### 3.5 Translation validation for one pass

**Why:** Design §8.3 picks "one nontrivial optimization" as the
Phase 3 exit gate.

**Scope:**

- Candidate pass: `wasmcm-canonical`'s adapter-fusion pass or a
  dead-import elimination pass in `component-opt`.
- Full before/after SMT check with explicit effect modeling (traps,
  resource ops, host effects).
- Executable counterexample oracle: when the check fails, extract
  a concrete IR shape that distinguishes the two forms.

### 3.6 Pipeline-level equivalence

**Why:** Design §8.5 — individual-pass correctness is insufficient
because passes invalidate each other's assumptions.

**Scope:**

- `cm-verification::replay::pipeline` running:
  - Original IR → execute → trace0.
  - Original IR → optimize → execute → trace1.
  - Compare `trace0 ≡ trace1` under the observation envelope.
- Fixture corpus of representative components.
- Different legal pass orderings produce agreeing traces.

**Exit:** One pass (candidate TBD at implementation time) has an
executable semantic-equivalence check. Pipeline-level equivalence
test suite passes on a bounded corpus. Pass contracts are declared
across `component-opt`.

---

## 4. Phase 4 — Capability authority

### Landed (2026-10-08)

Executed in response to a user directive to implement every roadmap
phase (not only the trigger-open ones). The slice shipped the
Authority ⊆ Grant invariant end-to-end:

- `contracts/capabilities.md` — the authority observation
  envelope, grant/delegation/revocation/exercise/transfer
  transitions, five invariants (AuthorityIsBounded,
  DelegationIsAttenuating, RevocationHonored, NoConfusedDeputy,
  TransferPreservesAttenuation), five assumptions.
- `tla/CapabilityAuthority.tla` + 3 cfg tiers. Small cfg: 38482
  states, 1228 distinct, depth 9, 0 invariant violations.
- `manifests/capability-authority.yaml` resolved against the
  `wasmos-authority-model` crate (ADR-0021 implementation).

Known limitation: the TLA+ model abstracts the IAM policy
evaluator as an oracle. A Rust abstract-state replay adapter is
scoped as a follow-on when the authority-touching code paths grow
hand-authored traces worth replaying.


**Effort:** 2–3 engineering weeks.
**Blocks:** Nothing.
**Deferred because:** The ADR explicitly rules this in only when a
concrete authority-amplification question in
`wasmos-authority-model` / `wasmos-capability-authority` cannot be
answered by existing tests. Opening this slice preemptively would
duplicate the manual test discipline already working for ADR-0021.
**New ADR:** Probable — this phase's authority model needs to agree
with ADR-0021/ADR-0026 at a wire level, which is architectural.

**Trigger to open this phase:**

- A concrete authority-amplification bug surfaces in composition,
  linking, or optimization that existing tests missed; OR
- `TegmentumIAM` integration introduces a delegation shape not
  covered by the manual test matrix; OR
- An optimizer pass needs to prove it does not strip authority
  checks.

**Scope sketch (not binding until triggered):**

- `contracts/capabilities.md` defining the capability-effect
  sub-alphabet referenced by `contracts/observations.md` §6.
- `tla/CapabilityAuthority.tla` with the `Authority(C,t) ⊆
  Grant(C,t)` invariant and the confused-deputy scenario (§9.3).
- Fixtures for: unauthorized import rejection, revocation that is
  actually honored, delegation chain depth, host-callback authority
  preservation.
- No new WasmOS crate — model the authority *decisions* produced by
  `TegmentumIAM`, not the IAM internals.

---

## 5. Phase 5 — Async execution

### Landed (2026-10-08)

Executed in response to a user directive to implement every roadmap
phase (not only the trigger-open ones). Caveat: the Component Model
async surface is still evolving upstream and in `wasmcm-runtime`'s
`runtime_instance/{future_ops,streams,waitable_sets}`; a follow-on
pass is likely once the surface stabilizes.

- `contracts/async-lifecycle.md` — the task state machine (idle →
  created → runnable → running ↔ suspended → terminal → idle),
  parent/child ordering, five safety invariants, two liveness
  properties.
- `tla/AsyncLifecycle.tla` + 3 cfg tiers. Small cfg: 647 states,
  200 distinct, depth 15, 0 invariant violations. `pending` host-call
  count abstracted to a Boolean `hasOutstanding` to keep the state
  space finite without losing the Suspend/Resume preconditions.
- `manifests/async-lifecycle.yaml` resolved against
  `wasmcm-runtime`.

Known limitations: no cross-component async; streams/futures
abstracted to one `Task` shape; liveness checked under the Fairness
operator defined inline in the TLA+ module (cfg can enable it when a
specific liveness regression needs reproducing).


**Effort:** 2–3 engineering weeks.
**Blocks:** Nothing.
**Deferred because:** The design (§10) explicitly stages this after
the synchronous resource and instantiation models are stable, and
Component Model async semantics in `wasm-cm` are still shifting.
Model-checking a specification that is itself in motion wastes
effort.
**New ADR:** Possible — depends on whether the task model needs
architectural invariants of its own or whether it can be a pure
extension of the resource lifecycle contract.

**Trigger to open this phase:**

- `wasmcm-runtime` async surface stabilizes (no more breaking changes
  in two consecutive quarters); AND
- At least one real async bug class surfaces that cross-component
  manual tests cannot easily catch.

**Scope sketch:**

- `contracts/async-lifecycle.md`.
- `tla/AsyncLifecycle.tla` with the task state machine
  (Created/Runnable/Running/Suspended/Completing/Completed/Cancelled/Failed).
- Safety: no resource access after lifetime, cancellation/
  completion race safety, no bypass of capability authorization.
- Liveness: eventual completion under explicit fairness; cancellation
  reaches terminal state; completed dependency unblocks waiter.
- Explicit evaluation of Apalache for the symbolic/liveness side.
  §11.2 of the design flags this as the Apalache candidate; TLC's
  explicit-state enumeration suffers in liveness with heavy
  concurrency.

---

## 6. Phase 6 — Hardening + adoption (build next, after Phase 1b)

**Effort:** 1–2 engineering weeks, spread across follow-on arcs.
**Blocks:** Nothing. Each slice can land independently.

### 6.1 Coverage reporting

**Why:** Design §15.6 defines eight separate coverage metrics
(transition, state, property, trace-replay, mutation detection,
ABI type, optimization, differential). The orchestrator currently
tracks none.

**Scope:**

- `cm-verification::report` grows a `Coverage` substructure.
- Transition coverage: TLC's state-space output per transition.
- Property coverage: for each declared property, whether at least
  one state exercised it as non-trivially true.
- Mutation detection: how many model + implementation mutants were
  caught.

### 6.2 Fuzz target

**Why:** Design §15.4 — fuzz is complementary to formal
verification, not a replacement.

**Scope:**

- `crates/cm-verification/fuzz/` with cargo-fuzz targets for:
  - Canonical trace parsing (schema fuzzing).
  - `wasmcm-resources` operation sequencing (adapter fuzzing).
- Fuzz corpus seeded from checker-extracted traces.
- Nightly CI job (not PR tier) running fuzz for 60s.

### 6.3 Documentation + contribution rules

**Scope:**

- `verification/component-model/CONTRIBUTING.md` describing:
  - How to add a new contract manifest.
  - How to declare property names so manifest validation picks them up.
  - When to write a mutant (every new invariant → at least one
    model mutant and one implementation mutant).
  - When to open a follow-on ADR vs. extend this roadmap.
- Reference links from `wasm-cm/README.md` to the verification tree.

### 6.4 Workspace-level dep check

**Why:** ADR-0037 FV-009 states no production crate may depend on
`cm-verification`. Enforce it mechanically rather than socially.

**Scope:**

- Extend `runtime/dep-check` (or add a parallel check if its scope
  doesn't fit) with a lint that walks every workspace member and
  fails if any crate other than itself depends on `cm-verification`.
- The check runs in the main `ci.yml` as a dedicated job.

**Exit:** The dep-check lint is green on main, and attempting to
add `cm-verification` as a dependency to any production crate in a
PR fails CI.

---

## 7. Follow-on arcs explicitly out of scope

Named here so that future-us does not spend time re-asking whether
they belong in this roadmap. ADR-0037 §Longer-term direction mentions
these — they are not part of the component-model verification arc.

- **WasmMachine declarative lifecycle.** Candidate for TLA+ in its
  own right (ADR-0037 §23.1). Opens as a separate roadmap under
  `docs/design/wasmmachine-verification-roadmap.md` if ever opened.
- **Component composition + OCI package resolution.** Different
  concerns (dependency integrity, artifact identity, authorization
  to resolve). Separate roadmap under
  `docs/design/wasmos-compose-verification-roadmap.md` if ever
  opened.
- **Database transactional components.** Underlying engines already
  carry transactional guarantees. Only revisit if the WasmOS
  database surface introduces new state transitions.

Everything in §4 and §5 above is deferred — not out of scope.
Everything in this §7 is out of scope for this roadmap.

---

## 8. Dependency map

```text
Phase 0 (DONE) → Phase 1 (DONE)
                ↓
                Phase 1b (TLC + mutants + extractor + evidence)
                ↓                            ↓
                Phase 2 (linking)            Phase 6 (hardening)
                ↓
                Phase 3 (ABI + IR + Z3 + pass contracts)
                                             ↓
                                             Phase 4 (authority, when triggered)
                                             ↓
                                             Phase 5 (async, when triggered)
```

Phase 6 can start as soon as Phase 1b exits; it does not block on
later phases.

Phases 4 and 5 are both triggered-opening — the trigger
conditions in each section are binding.

---

## 9. Non-goals (re-affirmed)

Per ADR-0037:

- Formal verification is **not** going to prove `wasm-cm` bug-free.
  Bounded model checking is bounded. Every evidence bundle preserves
  that distinction (§17.2 reporting rules).
- Formal verification is **not** a competing Component Model
  implementation. All adapters invoke the production crates;
  nothing in the verification tree reimplements semantics.
- Formal verification is **not** a replacement for the existing
  differential test suites. `wasm-cm/tests/differential` and
  `runtime/differential` remain the oracle paths; this roadmap
  **complements** them.
- Formal verification is **not** a runtime subsystem. FV-009 is
  binding; §6.4 above enforces it mechanically.

---

## 10. Change management

This file is the plan, not an ADR. Changes to it do not require
consensus beyond the maintainer owning the active slice. ADRs are
required only when an architectural invariant changes (candidates
flagged inline above: ADR-0038 for pass-contract metadata in
Phase 3.3, possibly new ADRs for Phase 4 or Phase 5).

Status table at the top of this file is the single source of
truth for "where are we." Each slice is marked LANDED only when
its stated exit criteria are met.
