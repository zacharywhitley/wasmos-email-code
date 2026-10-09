# FortuneCookie formal verification — implementation plan

**Status (2026-10-08):** **LANDED**. FC-FV-01 through FC-FV-08
complete. See the closure report at
`docs/design/fortunecookie-formal-verification-closure.md` for
authoritative repo revisions, state counts, mutant results, and
acceptance-criteria mapping. This plan remains the intent of record;
the closure doc is the fact of record. Where the two differ — most
notably the Slice FC-FV-01 pivot from `fc-admission` to
`fc-authz-request::RequestState` — the plan's §14 (open items)
captures the reasoning, and slice sections 02–04 below reflect the
actual landed scope. Slice sections 05–07 retain their original
proposal-aligned wording; the closure doc restates what landed under
each slice.

Supersedes the same-day decline recorded in
`~/.claude/.../memory/project_fc_formal_methods_declined.md` (removed
2026-10-08; replaced with `project_fc_formal_methods_plan.md`
pointing at this file).

**Parent decision:** ADR-0037 (shared formal-verification architecture)
and the pasted v1.0 proposal that ADR-0037 adopts.

**Source proposal:** v1.0 "FortuneCookie Formal Verification
Architecture" (pasted 2026-10-08) — §§1–25.

**Why this plan exists:** the shared facility proposed in that document
*already landed* for the Component Model (see
`docs/design/formal-verification-roadmap.md`, Phase 0 through Phase 6).
What has **not** landed is the subsystem-integration half of the
proposal: §22 explicitly names FortuneCookie as one of several
subsystems whose domain models should ride on the shared facility, and
§24's handoff brief treats FortuneCookie as the first *framework-level*
integration target. This plan takes the shared facility as given and
executes the FortuneCookie-specific slices.

**Scope anchor:** FortuneCookie lives at `fortunecookie/` (93 runtime
crates including `fc-runtime*`, `fc-broker*`, `fc-authz*`, `fc-resolver*`,
`fc-revocation`, `fc-evidence-*`, and the `security-model-*` family).
The verification work does **not** touch guest programs, the WebAssembly
Component Model internals, or production code paths beyond adding
test-only observation points.

---

## 0. What is already in place (do not rebuild)

- **Shared verification facility.** `crates/cm-verification/` provides
  pinned TLC execution, manifest validation, trace schema v1, trace
  replay, and the `wasmos verify cm {list,check,replay}` CLI. Reuse it.
- **TLA+ toolchain.** `verification/component-model/toolchain/` pins
  TLC + Apalache; `verification/component-model/tla/common/` has shared
  modules. Reuse the same pin.
- **Manifest + evidence conventions.** `verification/component-model/`
  already carries the manifest schema, counterexample-preservation
  convention, and tiered CI wiring (`component-verification.yml`).
- **Negative-test convention.** The Phase 1b mutant modules
  (`ResourceLifecycle_*`) show how to seed defects and prove the
  checker catches them. Mirror that pattern for FC.

The explicit non-goals from the proposal (§23 FV-002, FV-003, FV-005,
FV-006, FV-008, FV-009) carry over unchanged: development-time only,
TLC-first, small independent models, executable conformance, honest
assurance, and no new production dependencies.

---

## 1. Plan at a glance

| Slice | Deliverable                                      | Est. days | Depends on |
| ----- | ------------------------------------------------ | --------- | ---------- |
| FC-FV-01 | Contract inventory                            | 2–3       | —          |
| FC-FV-02 | Lifecycle TLA+ spec + bounded checks          | 3–5       | 01         |
| FC-FV-03 | Rust conformance adapter + abstraction map    | 4–7       | 02         |
| FC-FV-04 | Concurrency + cancellation (controlled sched) | 4–7       | 03         |
| FC-FV-05 | Authorization boundary conformance            | 4–7       | 02         |
| FC-FV-06 | Dependency coordination + readiness           | 3–5       | 02         |
| FC-FV-07 | Retry + recovery + attempt identity           | 5–8       | 03, 04     |
| FC-FV-08 | CI integration + closure report               | 3–5       | 01–07      |

Total: ~28–47 engineering days, matching the proposal's own estimate
(§18). Slices 01–03 are the minimum useful delivery; the rest can be
reprioritized once the first conformance adapter is exercising real
FortuneCookie behavior.

---

## 2. Slice FC-FV-01 — Contract inventory (2–3 days)

**Hypothesis.** FortuneCookie's observable lifecycle, concurrency,
authorization, dependency, and recovery contracts are determinable from
the existing crate graph without changing production code.

**Decided target** (see §14, item 1): the FortuneCookie **admission**
lifecycle. Rationale: smallest well-bounded lifecycle, defined commit
point (receipt emission), existing `fc-admission-component-tests` to
seed Level 1 conformance, lowest risk for the first model.

**Deliverable.** `fortunecookie/spec/notes/fc-formal-contract-inventory.md`
with these sections:

1. **Public surface.** Exported Rust types + WIT worlds across
   `fc-runtime*`, `fc-broker*`, `fc-authz*`, `fc-admission-*`, and
   `security-model-*`.
2. **Lifecycle states.** For each state machine — admission, delivery,
   broker, revocation — enumerate the states, who owns transitions,
   and which crate drives them. (Admission gets the deepest treatment
   as the first target.)
3. **Authorization boundary.** Where capability enforcement actually
   happens (fc-authz-manager, security-model-authority,
   tegmentum-iam), and whether revocation blocks future decisions,
   in-flight work, or committed effects.
4. **Side-effect map.** Operations with externally visible commit
   points (broker emit, evidence receipt, revocation publish) vs.
   pure internal transitions.
5. **Retry contract.** Attempt identity, idempotency keys, commit
   identifiers — what exists today vs. what is undocumented.
6. **Test inventory.** Existing unit, integration, and property tests
   under `fc-conformance`, `fc-opa-bridge-tests`,
   `security-model-v1-invariants`, and `fc-admission-component-tests`.
7. **Open questions.** Items that cannot be answered from the code
   alone and must be resolved with a design conversation before
   modeling them.

**Exit gate.** Inventory reviewed by the user. **No production code
changes in this slice.** Every item is tagged `confirmed`, `inferred`,
or `unresolved`.

---

## 3. Slice FC-FV-02 — Lifecycle TLA+ spec (3–5 days)

**Pivot (§14 item 1):** target is `fc-authz-request::RequestState`
(FC-0029 §17), not `fc-admission` (which the inventory shows is a
pure decision function).

**Hypothesis.** The FortuneCookie authz-request state machine can be
modeled in TLA+ with invariants that the current implementation
already satisfies, and TLC catches deliberate mutants.

**Deliverables.**

- `verification/fortunecookie/tla/FortuneCookieAuthzRequest.tla` —
  initial-state, actions, invariants. Terminal stability encoded in
  `Next` (each action requires `InWaiting`) rather than as an
  `INVARIANT`, per the proposal's §5.5 qualification.
- `verification/fortunecookie/tla/FortuneCookieAuthzRequest.{small,medium,stress}.cfg`
  — bounded configurations (2–4 requests, 2 callers).
- Three mutant modules under
  `verification/fortunecookie/tla/FortuneCookieAuthzRequest_*`
  (illegal reopening, outcome mismatch, double-terminal) proving TLC
  flags each one.
- `verification/fortunecookie/manifests/authz-request.yaml` — reuses
  the shared manifest schema.

**Properties (P0).** `TypeOK` (shape) and `OutcomeCorrespondence`
(state ↔ outcome, FC-0029 §46 lines 573–576).

**Exit gate.** `cm check fc.authz-request --config small` and
`--config medium` pass; every mutant module fails for the intended
property, not an unrelated error.

---

## 4. Slice FC-FV-03 — Rust conformance adapter (4–7 days)

**Hypothesis.** The modeled authz-request lifecycle is observable
from Rust via an abstraction function α that maps `fc-authz-store`
snapshots to abstract model states without discarding commit-visible
distinctions.

**Deliverables.**

- `crates/cm-verification/src/subsystems/fortunecookie.rs` —
  subsystem adapter registered with the existing orchestrator;
  exports `abstract_state`, `abstract_outcome`, `check_level_1`,
  `check_level_2`.
- `fortunecookie/runtime/crates/fc-conformance/src/formal.rs` —
  **deferred.** Slice FC-FV-03 observes transitions by calling
  `AuthorizationStore::get` before and after each mutation from the
  integration-test harness; no observation hook inside production
  code is required at this level. Reconsider if a future slice
  wires FC conformance through live production call sites.
- `crates/cm-verification/tests/fortunecookie_conformance.rs` —
  integration tests covering Level 1 (state) and Level 2 (transition)
  against the real `MemoryAuthorizationStore`.
- Seeded-defect tests inside the same suite that construct snapshots
  violating state↔outcome correspondence (bypassing the real store's
  §46 guard) and prove the harness catches them.

**Exit gate.** Level 1 + Level 2 pass against the real
`fc-authz-store` MVP (`cargo test -p cm-verification --test
fortunecookie_conformance`); seeded defects trigger the appropriate
`Level1Violation` / `Level2Violation` variant.

---

## 5. Slice FC-FV-04 — Concurrency and cancellation (4–7 days)

**Hypothesis.** The required concurrency scenarios in §6.1 of the
proposal are modelable at the FortuneCookie boundary and the
implementation does not violate linearization under controlled
schedules.

**Deliverables.**

- Extended TLA+ spec `FortuneCookieConcurrency.tla` adding
  cancellation + ownership-claim actions, with LIF-005 (exclusive
  ownership) as a safety invariant.
- Test-only scheduling control points in `fc-runtime` /
  `fc-admission` at the §12.1 locations that FortuneCookie actually
  owns (ownership acquisition, pre/post authorization, pre/post
  commit, cancellation entry).
- `tests/formal-conformance/fortunecookie/level_3_history.rs` —
  Level 3 history conformance: a bounded backtracking linearizability
  checker over recorded `FormalEvent` histories (test utility only,
  not a general-purpose engine).
- Mandatory scenarios covered: two executors claiming one operation;
  cancel racing commit; failure racing commit.

**Exit gate.** All required races produce either a model-allowed
history or a preserved counterexample. No P0 violation left
unresolved.

---

## 6. Slice FC-FV-05 — Authorization boundary (4–7 days)

**Hypothesis.** AUTH-001 … AUTH-005 (§7.3) are checkable at the actual
enforcement boundary without duplicating TegmentumIAM's internal
authorization model.

**Deliverables.**

- `verification/fortunecookie/tla/FortuneCookieAuthorization.tla` —
  authorization-decision state machine with the inventory-confirmed
  revocation semantics (§7.4), not an assumed one.
- Conformance adapter extensions that observe decisions at
  `fc-authz-manager` + `security-model-authority` call sites.
- Capability-composition tests covering the §7.5 pattern (two
  individually-valid caps producing an unintended composition) using
  existing `security-model-authority` fixtures.
- Noninterference / information-flow verification is **out of scope**
  for this slice (per the proposal's §7.5 caveat); file it as a
  follow-on.

**Exit gate.** Authorization properties pass under documented
revocation semantics; a mutant that skips authorization before a
protected action is caught.

---

## 7. Slice FC-FV-06 — Dependency coordination (3–5 days)

**Hypothesis.** FortuneCookie's dependency readiness contract (fc
resolver fan-out, broker-registry → broker, evidence resolver chains)
is modelable as a bounded DAG with the §8.3 properties DEP-001 …
DEP-005.

**Deliverables.**

- `verification/fortunecookie/tla/FortuneCookieDependencies.tla` with
  configurations covering acyclic, two-node cycle, three-node cycle,
  shared dependency, and failure-during-init.
- Deadlock-detection configurations with the §8.4 caveat about
  terminal-state false positives (encode stuttering explicitly).
- Conformance tests exercising the resolver + broker-registry
  readiness contract through `fc-resolver-test`.

**Exit gate.** DEP-001 … DEP-004 pass under the inventory-confirmed
contract; DEP-005 (progress) only passes if the inventory confirms a
documented fairness assumption — otherwise record as a known
limitation.

---

## 8. Slice FC-FV-07 — Retry, recovery, attempt identity (5–8 days)

**Hypothesis.** The §9 contracts hold for the subset of FortuneCookie
operations whose documented semantics actually promise them. For
operations without that promise, the model exposes the weaker
guarantee honestly (§9.4) rather than claiming exactly-once.

**Deliverables.**

- `verification/fortunecookie/tla/FortuneCookieRetry.tla` with the
  attempt-id / commit-id / idempotency-key distinction wired through
  the `fc-revocation` + `fc-evidence-receipt` + broker-emit paths.
- Fault-injection hooks (§12.2) at the §9.3 failure-point table rows
  that FortuneCookie actually owns.
- Regression fixtures for every confirmed defect uncovered in this
  slice, preserved under
  `verification/fortunecookie/counterexamples/`.
- Explicit documentation of unsupported guarantees (persistence
  belongs to WasmOS, not FortuneCookie — treat it as an assumed
  interface contract per §10 / §22, not a verified FortuneCookie
  property).

**Exit gate.** All documented at-most-once operations have passing
checks; weaker-semantics operations have documented, verified
alternatives; recovery scenarios have executable regressions.

---

## 9. Slice FC-FV-08 — CI integration + closure (3–5 days)

**Hypothesis.** FortuneCookie verification can run inside the existing
`component-verification.yml` tier structure without a dedicated
pipeline, and the facility is reusable for the next subsystem without
FC-specific modifications.

**Deliverables.**

- Extend `.github/workflows/component-verification.yml` with the FC
  manifests under the four existing tiers (smoke / standard /
  extended / campaign).
- Dependency manifest wiring per §16.2 so a change under
  `fortunecookie/runtime/` triggers the FC verification matrix.
- Closure report at
  `docs/design/fortunecookie-formal-verification-closure.md`
  covering: repo revisions, implemented contracts, verified
  properties, explored bounds, checker versions, conformance results,
  discovered defects, unresolved risks.
- A worked example proving §22 reusability: register one additional
  WasmOS subsystem's manifest (candidate: `wasmcm` or `WasmMachine`
  reconciliation) end-to-end using **only** generic facility APIs,
  with no FortuneCookie-specific code paths touched. The example may
  stop at the smoke-check level; the point is to prove reusability,
  not to deliver that subsystem's full campaign.

**Exit gate.** Mandatory tier-standard CI gate green on main. Closure
report accepted. Next-subsystem registration demonstrated.

---

## 10. Acceptance criteria (campaign level)

The §19 checklist, specialized to this plan:

1. The shared facility (already landed) runs FortuneCookie models
   reproducibly under pinned TLC.
2. Valid and invalid FC models produce correctly classified results;
   timeouts and bounded exploration are never reported as success.
3. At least one real FortuneCookie lifecycle is formally specified
   and all P0 invariants pass within recorded finite bounds.
4. The Rust conformance adapter maps `fc-admission` / `fc-runtime`
   observations into `FormalEvent` and executes Level 1 + Level 2 +
   (for Slice 04 onward) Level 3 conformance.
5. Every mutant in the §20 negative-test table is caught for the
   intended reason.
6. Required cancellation and ownership races are reproducible under
   controlled schedules.
7. Authorization invariants pass at the actual enforcement boundary,
   not inside a duplicated policy model.
8. Each confirmed defect has a permanent regression fixture under
   `verification/fortunecookie/counterexamples/`.
9. The facility registers a second subsystem (Slice 08's worked
   example) without FortuneCookie-specific changes.

---

## 11. Non-negotiable constraints (unchanged from §24)

- Do not invent FortuneCookie runtime APIs to fit the model.
- Do not implement a custom TLA+ interpreter / checker.
- Do not add TLC, Apalache, Z3, or Java as mandatory production
  dependencies.
- Do not duplicate TegmentumIAM authorization or WasmOS
  scheduling / persistence.
- Do not create a monolithic model of all of WasmOS.
- Do not claim implementation correctness from a passing model.
- Do not silently suppress failed, incomplete, or timed-out
  verification.
- Do not refactor unrelated production code.

---

## 12. Risks and mitigations (specialized)

| Risk                                                   | Mitigation                                                                  |
| ------------------------------------------------------ | --------------------------------------------------------------------------- |
| FC subsystem is 93 crates — scope creep               | Lock Slice 01 to one lifecycle; defer broker / delivery / signer slices.    |
| Revocation semantics are ambiguous today              | Resolve in Slice 01 inventory; refuse to model until the contract is fixed. |
| `fc-admission-component-tests` already covers happy paths | Target Slice 03 conformance at scenarios the component tests *don't* cover (concurrency + cancellation races). |
| Persistence ownership blur with WasmOS                | Follow §10 / §22 — model the assumed interface, verify WasmOS side separately. |
| Overlap with security-model-v1-invariants             | Reuse those invariants as model properties where applicable; do not reimplement. |

---

## 13. Explicit deferrals

- **Information-flow / noninterference** verification (§7.5 extension).
- **Full distributed-execution** model (§10.2) — only if the FC
  inventory shows coordinated multi-node operation; otherwise defer
  to the Raft-integration campaign.
- **Apalache** adoption — reuse the existing adapter from Phase 0;
  do not require Apalache for any P0 property in this plan.
- **General-purpose counterexample minimizer** (§14.2) — rely on
  reproducible traces first; add reduction only when a confirmed
  defect benefits.

---

## 14. Open items for user confirmation before Slice 01 begins

1. **Resolved 2026-10-08 (original):** Slice 01 to recommend the
   FortuneCookie **admission** lifecycle as the first
   formal-verification target.

   **Inventory finding, 2026-10-08 (corrective amendment):** The
   FC-FV-01 contract inventory
   (`fortunecookie/spec/notes/fc-formal-contract-inventory.md` §0)
   shows that `fc-admission` is a *pure decision function*, not a
   lifecycle state machine (`wasmos:admission/control.wit` declares
   it "Pure", "Idempotent", "no side effects"; `admit` is a single
   call returning `allow(caps)|deny(reason)`). It is a poor TLA+
   target.

   The actual durable 5-state lifecycle with compare-and-set
   semantics is `fc-authz-request::RequestState` (FC-0029 §17 /
   §46 / §47), enforced by `fc-authz-store` and orchestrated by
   `fc-authz-manager`. All P0 shapes the proposal §5 asks for are
   present here (monotonicity, terminal stability, outcome
   correspondence, concurrency via version-bumped CAS, cancellation,
   expiry, existing tests).

   **Resolved 2026-10-08 (final):** The first TLA+ target is
   `fc-authz-request::RequestState` (FC-0029 §17 / §46 / §47). The
   admission layer stays in scope as a *pure-decision invariant* set
   checked by property tests under FC-FV-05, not as the first TLA+
   model. Slices 02–08 are retargeted accordingly in the slice text.
2. **Resolved 2026-10-08:** This plan supersedes the same-day decline
   memory. On acceptance, delete
   `project_fc_formal_methods_declined.md` and write
   `project_fc_formal_methods_plan.md` pointing at this file; update
   `MEMORY.md` accordingly. The memory-replace is performed as part of
   the Slice FC-FV-01 landing.
3. **Resolved 2026-10-08:** FC verification artifacts live at
   `verification/fortunecookie/` (TLA+ specs under
   `verification/fortunecookie/tla/`, manifests under
   `verification/fortunecookie/manifests/`, counterexamples under
   `verification/fortunecookie/counterexamples/`), symmetric with
   `verification/component-model/`. This matches the Phase 0
   convention and keeps all WasmOS formal-verification artifacts under
   one top-level `verification/` tree.
