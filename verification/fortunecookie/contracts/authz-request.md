# FortuneCookie authorization-request lifecycle contract

**TLA+ module:** `verification/fortunecookie/tla/FortuneCookieAuthzRequest.tla`
**Manifest:** `verification/fortunecookie/manifests/authz-request.yaml`
**Rust vocab:** `fortunecookie/runtime/crates/fc-authz-request/src/lib.rs`
**Rust store:** `fortunecookie/runtime/crates/fc-authz-store/src/lib.rs`
**Rust manager:** `fortunecookie/runtime/crates/fc-authz-manager/src/lib.rs`

## 1. States

Per `fc-authz-request::RequestState` (FC-0029 §17):

- `Waiting` — entry state; the only non-terminal.
- `Allowed` — resolver(s) satisfied all requirements; `outcome =
  Some(Allowed(_))`.
- `Denied` — a resolver or policy evaluation produced a denial;
  `outcome = Some(Denied(_))`.
- `Expired` — the request's deadline passed before all requirements
  were satisfied; `outcome = None`.
- `Cancelled` — the caller cancelled; `outcome = None`.

## 2. Transitions

Only `Waiting → terminal` transitions exist. FC-0029 §17 monotonicity:
terminal states have no outgoing transitions. Enforced in
`fc-authz-store::set_state` with "cannot transition terminal request".

Mutations are rejected by `compare_and_set_state` when the caller's
expected version does not match the store's current version
(FC-0029 §47 optimistic concurrency).

## 3. Invariants

- **TypeOK** — every variable is in its declared range (TLA+).
- **OutcomeCorrespondence** — the state ↔ outcome rule from
  `fc-authz-store/src/lib.rs` lines 573–576:
  - `Waiting ↔ None`
  - `Allowed ↔ Some(Allowed)`
  - `Denied ↔ Some(Denied)`
  - `Expired ↔ None`
  - `Cancelled ↔ None`

## 4. Assumptions

- **finite-request-universe** — the model configurations use a small
  set of requests (2–4). Properties verified at this scale do not
  automatically generalize to arbitrary-sized workloads.
- **bounded-version-no-wrap** — the §47 version counter is modeled
  as a bounded Nat (`MaxVersion`). Overflow / wrap is out of scope.
- **no-concurrent-store-writes-in-single-step** — the TLA+ semantics
  take exactly one Next-step at a time. The §47 CAS semantics only
  need to be modeled when we add two concurrent proposals racing in
  Slice FC-FV-04; this slice treats transitions as effectively
  serializable.
- **resolver-fan-out-abstracted** — requirement-level satisfaction
  details, resolver chains, and submit_value plumbing are abstracted
  to the single boolean "manager chose to Allow / Deny." Slice
  FC-FV-06 refines this.
- **audit-emission-abstracted** — the §58 audit-event sequence
  emitted alongside each state transition is abstracted. Slice
  FC-FV-07 refines this if the audit stream becomes part of the
  recovery contract.

## 5. Not modeled in this slice

- Capability issuance (`fc-authz-cap`) — §30/§32/§33 — deferred to
  FC-FV-05.
- Revocation (`fc-revocation`) — deferred to FC-FV-05.
- Wake-registry notifications (§63) — deferred to FC-FV-04/06.
- Restart-and-recover (§75) — deferred to FC-FV-07.

## 6. Negative tests (seeded mutants)

| Mutant module                                              | Expected violation       |
| ---------------------------------------------------------- | ------------------------ |
| `FortuneCookieAuthzRequest_TerminalReopening`              | OutcomeCorrespondence    |
| `FortuneCookieAuthzRequest_OutcomeMismatch`                | OutcomeCorrespondence    |
| `FortuneCookieAuthzRequest_DoubleTerminal`                 | OutcomeCorrespondence    |

Each mutant must fail for the *intended* property, not an unrelated
parse error or assertion. TLC reports the first invariant it finds
broken in evaluation order.
