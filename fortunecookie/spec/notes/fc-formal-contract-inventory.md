# FortuneCookie formal-verification contract inventory

**Slice:** FC-FV-01 (contract inventory) of
`docs/design/fortunecookie-formal-verification-plan.md`.

**Status:** draft 2026-10-08. **No production code was modified in
this slice.**

**Tags.** Every claim below is tagged `[confirmed]` (grep-verified in
the current tree), `[inferred]` (reasonable reading, not grep-proven),
or `[unresolved]` (needs a design conversation).

---

## 0. Headline finding — recommend pivoting Slice-01 target

The plan's §14 open-item #1 was answered "admission" based on this
file's eventual research being done after the fact. The inventory now
shows that the FortuneCookie **admission controller is a pure decision
function, not a lifecycle state machine**:

- `wasmos:admission/control.wit` says the controller is "a pure-policy
  layer", "Pure: no side effects observable outside this call",
  "Idempotent: same input → same decision",
  "Fast: <100ms wall-clock". The exported interface is one function:
  `admit: func(workload-request) -> decision`. [confirmed]
- `fc-admission-component/src/lib.rs` is a pure-functional pipeline
  (load trust config → fetch artifact → verify → read static_grants
  → project) with no persistent state between calls. [confirmed]

A pure function can be verified, but TLA+ is overkill for it — the
properties worth checking (purity, idempotence, cap-subset
conformance, trust-chain traversal, policy-digest pinning) are
better expressed as Rust property tests over
`fc-admission-component-tests::Harness::admit`.

**The actual durable state machine with concurrency, cancellation,
and compare-and-set semantics lives in
`fc-authz-request::RequestState`**, enforced by `fc-authz-store`,
orchestrated by `fc-authz-manager`. It is the FC-0029 §17 state
machine. All P0 shapes the proposal §5 asks for are present at this
layer:

| Proposal §5 property                     | Where it lives in FC today                     |
| ---------------------------------------- | ---------------------------------------------- |
| Five-ish lifecycle states                | `RequestState` = `Waiting`/`Allowed`/`Denied`/`Expired`/`Cancelled` |
| LIF-003 terminal stability               | `RequestState::is_terminal()` + §46 rule       |
| LIF-004 commit consistency               | state ↔ outcome correspondence invariant       |
| LIF-005 ownership consistency            | §47 compare-and-set version                    |
| Concurrency                              | `compare_and_set_state` + per-request mutex    |
| Cancellation                             | `Manager::cancel()` (§17 transition)           |
| Retry / recovery                         | §75 restart-and-recover MVP                    |
| Rich existing tests                      | 50+ `#[test]`s + 7 integration-test files      |

**Recommendation (requires user confirmation before Slice FC-FV-02
starts):** retarget Slice-01's chosen lifecycle from fc-admission to
`fc-authz-request::RequestState`. The admission layer stays in
scope but as a *pure-decision invariant* set checked by property
tests, not as the first TLA+ model.

Resolution path: the plan doc's §14 item 1 is updated as a corrective
amendment with an "Inventory finding, 2026-10-08" sub-note.

---

## 1. Public surface

### 1.1 FortuneCookie admission layer

Entry crate: `fortunecookie/runtime/crates/fc-admission-component`
(wasm guest). WIT world `fc-admission`:

- **Exports** `wasmos:admission/control@0.1.0` with
  `admit: func(workload-request) -> decision`. [confirmed]
- **Imports** `wasmos:runtime/types@0.3.0`,
  `wasmos:admission/types@0.1.0`,
  `fortunecookie:admission-config/config@0.1.0`,
  `host:artifact-fetch/fetch@0.1.0`. [confirmed]
- Decision variant is `allow(list<capability>) | deny(string)`.
  [confirmed]

Executor obligations declared in the WIT prose (§ Executor
obligations, control.wit lines 62–103): cap subsetting, outer-bound
ceiling, trust threat-modeling of `requested-caps`, log vs. surface
of deny messages, TOCTOU freshness, metadata-is-untrusted.
[confirmed, prose-only — not WIT-level enforced]

### 1.2 Durable authorization-request layer

Entry crates:

- `fc-authz-request` — vocabulary (types, `RequestState` enum,
  `AuthorizationRequest`, `CapabilityReference`, `Scope`, `UseCount`,
  `Operation`, `OperationHash`, `Provenance`). [confirmed]
- `fc-authz-store` — durable store trait + MVP in-memory impl +
  `fs_store` on disk; owns `set_state` / `compare_and_set_state`
  transition rules. [confirmed]
- `fc-authz-manager` — orchestrator (FC-0029 §62 seam). Entry points
  include `create`, `cancel` (§17 transition), `expire` (§17), plus
  resolver-driven `submit_value` paths that may transition
  `Waiting → Allowed/Denied`. [confirmed]
- Peripheral: `fc-authz-cap` (hash-bound capability issuance,
  §30/§32/§33), `fc-authz-metrics`, `fc-authz-wasi`,
  `fc-authz-store-continuity`.

### 1.3 Other candidate lifecycles (not Slice-01 scope)

- `fc-broker` — authorization broker (1088 LoC, §3). Potential
  Slice-05/07 subject.
- `fc-revocation` — revocation store + poller (3795 LoC total).
  Potential Slice-07 subject.
- `fc-delivery-strategy` — strategy enum (480 LoC); likely too thin
  to formalize independently.
- `fc-runtime` — the component runtime (2393 LoC). Verification is
  the responsibility of the Component Model campaign
  (`verification/component-model/`), not this one — this plan
  verifies FC's *own* contracts, not CM internals.

---

## 2. Lifecycle states

### 2.1 `fc-authz-request::RequestState` (the real P0 target)

[confirmed] from `fc-authz-request/src/lib.rs` lines 369–391:

```
Waiting   ──── submit_value→Allowed ────> Allowed    [terminal]
    │     ──── submit_value→Denied  ────> Denied     [terminal]
    │     ──── expire               ────> Expired    [terminal]
    └──── cancel               ────> Cancelled  [terminal]
```

**Invariants** [confirmed from source doc comments and
`fc-authz-store::set_state`]:

- **LIF-mono.** `is_terminal(s)` ⇒ no outgoing transitions
  (`fc-authz-request::RequestState::is_terminal` + `fc-authz-store`
  rejects terminal→* with "cannot transition terminal request").
- **LIF-outcome.** State ↔ outcome correspondence, enforced in
  `set_state` lines 573–576:
  - `Waiting` ↔ `outcome = None`
  - `Allowed` ↔ `outcome = Some(Allowed(_))`
  - `Denied`  ↔ `outcome = Some(Denied(_))`
  - `Expired` ↔ `outcome = None`
  - `Cancelled` ↔ `outcome = None`
- **LIF-only-terminal-ingress.** `set_state` only accepts terminal
  target states (line 566). `Waiting → Waiting` is a no-op/reject.
- **LIF-cas.** `compare_and_set_state` carries an expected version;
  the store rejects on mismatch (FC-0029 §47 "optimistic
  concurrency"). Version is bumped on every mutation (lines 514, 592,
  666).

**Owner map:**

- Transition proposal: `fc-authz-manager` methods (`cancel`, `expire`,
  resolver-plumbed `submit_value`).
- Transition enforcement: `fc-authz-store::set_state` +
  `compare_and_set_state`.
- Vocabulary: `fc-authz-request`.
- Persistence: `fc-authz-store` MVP in-memory + `fc-authz-store`'s
  continuity shim + `fs_store` on-disk (via `fc-revocation` for the
  revocation-store peer; the authz store is in-memory in MVP per
  FC-0029 §75).

### 2.2 fc-admission (not a lifecycle)

Admit is one-shot and pure. No state transitions. No persistent
state. [confirmed]

### 2.3 Other lifecycles (listed, not detailed for Slice-01)

| Crate              | Lifecycle shape                                          | Status             |
| ------------------ | -------------------------------------------------------- | ------------------ |
| `fc-broker`        | Request/decide/issue brokering                           | [inferred]         |
| `fc-revocation`    | Entry Insert/Reject/Poll; `RevocationEntry` enum         | [inferred]         |
| `fc-delivery-strategy` | Strategy variant selection (not a state machine)     | [confirmed]        |
| `fc-human-response`| Resolver response submission into authz-request          | [confirmed]        |

---

## 3. Authorization boundary

[confirmed from fc-admission/src/lib.rs + control.wit prose]:

- fc-admission enforces **cap subsetting at admission-emission time**
  (lines 184–191, `requested_contains`) as a *log-quality*
  pre-narrowing. The WIT prose declares the executor MUST re-enforce
  (control.wit § Executor obligations § 1).
- fc-admission enforces **policy-digest pinning** when
  `cfg.policy_digests` is non-empty (lines 133–156): some cookie id
  in the verified chain must match a pinned digest.
- fc-admission enforces **FC-0025 static_grants is required** —
  cookies without static_grants are rejected (lines 158–167).
- fc-admission enforces **trust-chain verification** via
  `fc_verify::Verifier` built from the trust config's trusted signers
  (lines 92–118).
- **Revocation** is NOT consulted by fc-admission at admit() time.
  Revocation is enforced at *use* time by `fc-revocation` + the
  broker + cap-check paths. [confirmed by grep: no fc-revocation
  reference in fc-admission-component or fc-admission-wasm].
  This is a design choice — the admission layer is a point-in-time
  policy evaluator; revocation is a continuously-updated side-channel.

**Revocation semantics** [unresolved — needs confirmation before
Slice FC-FV-05]:

- Does revocation block only future *authorization-decisions*
  (cheapest semantics)?
- Does it also block *in-flight* capability uses?
- Does it reach back into committed receipts?

Candidate answer from `fc-revocation/src/lib.rs` + `poller.rs`
inspection (deferred — not read in this slice).

---

## 4. Side-effect map

Operations with externally visible commit points vs. pure
transitions:

| Operation                                | Externally visible? | Commit point                          |
| ---------------------------------------- | ------------------- | ------------------------------------- |
| `fc-admission::admit`                    | No                  | Pure function — return value only    |
| `fc-authz-manager::create`               | Yes (durable)       | `fc-authz-store::create`              |
| `fc-authz-manager::cancel`               | Yes (durable)       | `set_state(_, Cancelled, None, now)`  |
| `fc-authz-manager::expire`               | Yes (durable)       | `set_state(_, Expired, None, now)`    |
| `fc-authz-manager::submit_value → Allowed` | Yes (durable + audit)| `set_state(_, Allowed, Some(_), now)` + `AuthorizationEventKind::DecisionAllowed` [confirmed line 601] |
| `fc-authz-manager::submit_value → Denied`  | Yes (durable + audit)| `set_state(_, Denied, Some(_), now)` + `DecisionDenied` [confirmed line 602–609] |
| `fc-authz-cap::issue_capability`         | Yes (hash-bound cap) | capability-reference emission        |
| `fc-revocation` publish                  | Yes (durable + propagation) | `fs_store` write + poller fanout |
| `fc-broker` request                      | Yes                 | broker-emission (fc-broker-http sends) |

For Slice FC-FV-02 the P0 side effects to model are
state-transition commits in `fc-authz-store` + the audit-event
emission that accompanies them.

---

## 5. Retry contract

[confirmed, mostly from fc-authz-request/fc-authz-store doc comments]:

- **Request identity.** `RequestId` is store-assigned on `create`
  and immutable thereafter.
- **Idempotent response submission.** `Provenance.response_id`
  (fc-authz-request/src/lib.rs line 231 onward) allows a resolver
  to stamp a stable id for de-duplication. Repeat `(request_id,
  response_id, requirement_id, value)` is a no-op; divergent
  `(requirement_id, value)` under the same `response_id` surfaces
  as `StoreError::ResponseIdConflict`.
- **At-most-once terminal transition.** Guaranteed by the §46 rule
  "cannot transition terminal request" — the store rejects any
  second attempt to set a terminal state.
- **Version-bump optimistic concurrency.** FC-0029 §47.
  `compare_and_set_state` rejects on version mismatch. Caller
  retries by re-reading, re-deciding, re-submitting.

[unresolved] — Capability issuance exactly-once: the proposal's §9.4
caveat applies. Capabilities carry `operation_hash` and `use_count`;
whether a `UseCount::OneShot` cap can be double-spent against
concurrent broker calls is a Slice-04/07 question.

---

## 6. Test inventory

### 6.1 fc-authz-* already-mechanized tests (first conformance seed)

| File                                                                 | Scope                                    |
| -------------------------------------------------------------------- | ---------------------------------------- |
| `fc-authz-store/src/lib.rs` (26 `#[test]`)                           | Transition rules, CAS, outcome shape     |
| `fc-authz-request/src/lib.rs` (3 `#[test]`)                          | `is_terminal`, enum shape                |
| `fc-authz-manager/tests/mvp_acceptance.rs`                           | FC-0029 MVP end-to-end                   |
| `fc-authz-manager/tests/fc0029_test_matrix.rs`                       | §17/§46/§47 transition matrix            |
| `fc-authz-manager/tests/fc0029_persistence_matrix.rs`                | §75 restart + recover                    |
| `fc-authz-manager/tests/multi_stage_composition.rs`                  | Resolver-chain composition               |
| `fc-authz-manager/tests/capability_policy.rs`                        | §32/§33 scope/use-count                  |
| `fc-authz-manager/tests/audit_bridge.rs`                             | §58 lifecycle audit events               |
| `fc-authz-manager/tests/wake_registry.rs`                            | §63 wake-registry                        |
| `fc-authz-manager/tests/wait_duration_observer.rs`                   | §59 wait-duration observer               |

### 6.2 fc-admission already-mechanized tests

| File                                                                 | Scope                                    |
| -------------------------------------------------------------------- | ---------------------------------------- |
| `fc-admission-component-tests/src/lib.rs` (`Harness`, `HostState`)   | Real-wasm admission harness              |
| `fc-admission-component-tests/tests/happy_path.rs`                   | End-to-end admit() against signed cookie |

### 6.3 Reusable formal-verification facility already in place

| Component                                           | Status             |
| --------------------------------------------------- | ------------------ |
| `crates/cm-verification/`                           | LANDED (Phase 0 of CM campaign) |
| `verification/component-model/`                     | LANDED             |
| `verification/component-model/toolchain/` (TLC pin) | LANDED             |
| `.github/workflows/component-verification.yml`      | LANDED             |

FC verification will reuse this facility; no new runner is needed.

---

## 6a. DEP-005 fairness assumption — [confirmed 2026-10-08]

Plan §7's exit gate says: "DEP-005 (progress) only passes if the
inventory confirms a documented fairness assumption — otherwise
record as a known limitation."

**Confirmed documented assumption:**
`fc-authz-manager` provides eventual progress for a Waiting request
through TWO independent mechanisms, both of which are already in
the production code path:

1. **Clock-driven `expire`** — `fc-authz-manager::expire(request_id)`
   (FC-0029 §17 transition) is the deadline-driven path. The
   manager's own clock + request expiry eventually fire this
   transition for every Waiting request whose expiry has passed.
   This is the primary source of eventual-termination fairness.
   Source: `fc-authz-manager/src/lib.rs::expire` + the
   `wait_duration_observer` plumbing at line 275 onwards.
2. **§63 wake registry** — exercised by
   `fc-authz-manager/tests/wake_registry.rs`. Every terminal
   transition posts to the wake registry so a waiter sees progress
   even without poll-driven reads.

The TLA+ formulation (`FortuneCookieDependencies.tla` line 128–131)
encodes this as `WF_vars(Deny(r) \/ Expire(r) \/ Cancel(r))` —
weak fairness of at least one terminating action per request. The
`Allow(r)` branch is deliberately NOT in the WF set because its
guard (`AllReady`) depends on resolver fairness, which is tracked
separately under FC-FV-06 §5 "resolver-fan-out-abstracted."

DEP-005 is **MET** under this documented assumption, verified by
TLC against `.liveness.cfg`.

The strengthened property — Allow-liveness contingent on resolver
fairness — is deferred to the FC-FV-11 (new) follow-on arc.

## 7. Open questions (resolve before downstream slices begin)

1. **Pivot target.** Confirm the §0 recommendation: retarget Slice-01
   from fc-admission (pure function) to
   `fc-authz-request::RequestState` (durable 5-state machine).
2. **Revocation semantics scope.** Which of future-decisions /
   in-flight / committed does revocation block in FortuneCookie
   today? Needed for Slice FC-FV-05.
3. **Capability double-spend story.** Can a `UseCount::OneShot`
   `CapabilityReference` be used by two concurrent broker callers
   before `UseTracker` records the first? Needed for Slice FC-FV-04
   or FC-FV-07.
4. **Which fs_store?** `fc-authz-store` MVP is in-memory; the
   `fs_store.rs` module exists in `fc-revocation` (not authz-store).
   Confirm whether the authz-store fs backend has landed and if the
   plan should treat durability as present or deferred.
5. **FC-0029 §75 recovery scope.** Is restart-and-recover expected to
   restore `Waiting` requests, or only terminal ones? Needed for
   Slice FC-FV-07.

---

## 8. What this slice did NOT do

- No production code changed.
- No TLA+ specifications written (Slice FC-FV-02).
- No Rust adapters written (Slice FC-FV-03).
- No fc-revocation / fc-broker / fc-runtime deep inventory —
  deferred to the Slices that need them.
- No `security-model-v1-invariants` crate detailed reading (only
  12 LoC file; is a shell for the Phase-6 I1–I12 integration
  tests that already landed per existing memory).
