# FC-0029 Implementation Plan

- **Status:** Working document (not an RFC)
- **Targets:** FC-0029 v0.1 (§1-§76)
- **Applies to:** `fortunecookie/runtime/crates/*` (40 crates), `fortunecookie/wit/*`

Section numbers (§N) reference FC-0029 unless otherwise noted. Cross-refs to
other FC-* are named explicitly. Crate paths are relative to
`fortunecookie/runtime/crates/`.

---

## 1. Executive summary

- **New authorization outcome.** FC-0029 §1, §10 introduces `Wait(Vec<Requirement>)`
  alongside the existing `Allow`/`Deny` — a **third terminal-shape** that surfaces
  a durable request id, not a synchronous challenge. The current
  `wit/core/types.wit` `decision` variant already has `challenge(challenge-request)`
  but that is in-band and stateless. `Wait` is out-of-band and stateful.
- **Durable request as first-class object.** §7, §44 elevate a
  `authorization_request` record to the same status as an artifact or a grant —
  identified by `request-id`, mutable through a fixed state machine, subject to
  optimistic concurrency (§47), and persisted independently of any live async
  handle.
- **Human review is a resolver, not a special-case.** §3.4, §35 — the request
  manager coordinates a `Resolver` trait; `HumanResolver` is one implementation,
  peer to `TimeResolver` / `CredentialResolver` / `ExternalResolver`. No
  `if needs_approval` branch anywhere.
- **WASI 0.3 async is a *live view* only.** §3.5, §21, §40 — futures/streams
  wake live consumers; durable state is authority. `wait()` and `subscribe()`
  can be lost and reconnected freely.
- **Capability issuance binds to `operation_hash` + `policy_version`.** §30,
  §32, §33 — extends what a capability *is* beyond today's `EffectiveGrant`
  (see `fc-broker/src/lib.rs`) to include hash-bound one-shot and scoped
  variants.
- **Extends** FC-0004 (Standard WIT Interfaces — adds `authorization-request`
  package), FC-0005 (Execution Model — adds reevaluation phase), FC-0009
  (Capability Grant Model — adds one-shot/hash-bound capabilities), FC-0010
  (Runtime Capability Broker — adds resolver registry alongside broker
  registry), FC-0017 (CLI Audit — adds request-lifecycle events).
- **Replaces nothing.** All existing FC-* semantics remain valid for
  synchronous decisions; FC-0029 adds a new *deferred* code path that composes
  with the existing verifier graph.
- **Does not require Continuity** at the WIT boundary (§7, §45). Continuity
  becomes one of ≥2 in-tree `AuthorizationStore` implementations
  (memory + Continuity), keeping FortuneCookie usable outside WasmOS.

---

## 2. Crate impact table

Only crates that need modification are listed. Skip = no change expected for FC-0029.

| Crate                                | Impact | Shape of change |
| ------------------------------------ | ------ | --------------- |
| `fc-context`                         | HIGH   | Add `Decision::Waiting(WaitingState)` (or a new `AuthorizationOutcome` enum, see §4). Add `RequestId`, `RequirementId`, `ChallengeId`, `CapabilityId`, `Provenance`, `SatisfiedValue`, `RequirementSpec`, `WaitingState`. Extend serde surface. |
| `fc-verify`                          | MED    | Verifier today emits `Decision` from `verify` (`fc-verify/src/lib.rs`). Adds path to emit `Wait(Vec<RequirementSpec>)` when policy signals missing facts. Threading: `verify()` stays synchronous; a new `verify_deferred()` async entry composes over the durable store. |
| `fc-runtime`                         | HIGH   | Graph executor (`fc-runtime` = FC-0005 Phase 6-7 native executor). Adds a **reevaluation loop** — Phase 8 that consumes fact insertions and re-runs Phases 6-7. Adds request-manager hook. Requires new `AuthorizationRequestManager` (see §3 new crates). |
| `fc-runtime-wasmtime`                | HIGH   | Same additions as `fc-runtime` but expressed against `wasmtime::component`. Also wires the WASI 0.3 async surface — `wait()` / `subscribe()` / `submit-human-response()` host implementations. |
| `fc-broker`                          | MED    | `EffectiveGrant` grows a hash-bound variant. `Broker::issue()` accepts an optional `RequestBinding { request_id, operation_hash, policy_version }`. Adds `Capability` shape with `expires_at`, `use_count`, `Scope::{OneShot, Repository, Session, TimeBounded}` (§33). |
| `fc-broker-registry`                 | LOW    | Extend Root interface introspection to advertise which brokers accept `RequestBinding`. No breaking change. |
| `fc-broker-attenuation`              | LOW    | Delegation-chain narrowing must reject narrowing a hash-bound capability past its bound operation. Adds one constraint predicate. |
| `fc-broker-fs` / `fc-broker-http` / `fc-broker-attenuation-host` / `fc-broker-fs-wasmtime` / `fc-broker-http-wasmtime` | LOW | Each accepts the extended `EffectiveGrant` shape via type flow — no per-broker logic changes unless we add a broker-specific challenge (out of scope for MVP). Note: `fc-broker-attenuation-wasmtime` was removed 2026-09-23 in favour of `fc-broker-attenuation-host` (ADR-0029 wasmos-native `#[host_iface]` shape). |
| `fc-audit`                           | MED    | Add event enum entries from §58: `RequestCreated`, `EvaluationStarted`, `EvaluationWaiting`, `RequirementCreated`, `ResolverStarted`, `HumanChallengeCreated`, `HumanResponseSubmitted`, `HumanResponseRejected`, `RequirementSatisfied`, `ReevaluationStarted`, `DecisionAllowed`, `DecisionDenied`, `CapabilityIssued`, `RequestExpired`, `RequestCancelled`, `ResolverFailed`. Every event carries `request_id`, `sequence`, `operation_hash`, `policy_id`, `policy_version`. |
| `fc-audit-secure-log`                | LOW    | Sink for the new events. Filter rules for sensitive fields per §67. |
| `fc-issuer`                          | LOW    | `.fc` envelope construction unchanged. Adds a `CapabilityEnvelope` variant carrying the hash-bound shape for consumption by executors (see §55, §72). |
| `fc-issuer-server`                   | LOW    | Serves capability envelopes; adds routes for `POST /requests/:id/responses` (Stage 3) and `GET /requests/:id` (Stage 1). |
| `fc-cli`                             | MED    | New subcommands: `fc request get <id>`, `fc request wait <id>`, `fc request cancel <id>`, `fc request list --waiting`, `fc respond <challenge-id>`. Follows FC-0017 audit-command style. |
| `fc-conformance`                     | MED    | Fixture corpus grows: durable-round-trip vectors from §71 test matrix. New fixture group: `authorization_request/*`. |
| `fc-manifest`                        | LOW    | Manifest may optionally declare per-role default `pin-policy-version` (§29). No breaking change. |
| `fc-opa-bridge`                      | MED    | Rego policies must be able to emit `Wait{reqs}` in addition to `allow`/`deny`. §54 shows the syntax. Requires bridge input-schema extension (`input.requirements` populated on reevaluation). |
| `fc-opa-bridge-compile`              | LOW    | Same schema extension for compile-time schema checks. |
| `fc-opa-bridge-tests`                | LOW    | Add tests covering Wait emission and reevaluation. |
| `fc-jwt-bridge`                      | LOW    | JWT claims can be inputs to reevaluation (`fact` records with resolver = `credential`). Bridge learns to signal fact-availability. |
| `fc-principal-resolver` / `-pkcs11` / `-spiffe` | LOW | Principal resolution feeds provenance (§12) — plumb the resolved principal into `Provenance::authenticated_principal`. |
| `fc-testing`                         | MED    | Test harness gains: `DeterministicResolver` (§2 Stage 2), `MemoryAuthorizationStore` fixture, `simulate_response()` helpers, restart-and-recover fixture. |
| `fc-artifact`                        | SKIP   | .fc envelope layer is transport-agnostic; no FC-0029 changes. |
| `fc-signature`                       | SKIP   | COSE_Sign parsing unaffected. |
| `fc-signer-pkcs11` / `fc-signer-software` / `fc-sign-sigstore` | SKIP | Signing primitives; issue capability envelopes but do not care about deferral. |
| `fc-trust-store` / `fc-registry` / `fc-keyed-registry` / `fc-graph` | SKIP | Static registries and graph shapes unaffected. |
| `fc-constraints`                     | SKIP   | Attenuation constraint vocabulary unaffected — but see fc-broker-attenuation change. |
| `fc-revocation`                      | SKIP   | Revocation is orthogonal; a revoked capability from FC-0029 goes through the same FC-0013 path. |
| `fc-admission-component` / `fc-admission-component-tests` / `fc-admission-wasm` | SKIP for MVP | Admission is pre-verification; deferred authorization sits post-verification. No Stage 1-2 impact. Stage 6+ may add a "prepared action" admission check. |

**Summary:** 6 HIGH/MED-heavy crates (`fc-context`, `fc-runtime`, `fc-runtime-wasmtime`, `fc-broker`, `fc-audit`, `fc-opa-bridge`), 12 LOW-touch crates, 22 unaffected.

---

## 3. New crates needed

| Crate                         | Purpose                                                                                                             | Depends on                                          |
| ----------------------------- | ------------------------------------------------------------------------------------------------------------------- | --------------------------------------------------- |
| `fc-authz-request`            | Value types for `AuthorizationRequest`, `Requirement`, `SatisfiedValue`, `RequestState`, `AuthorizationEvent`. Runtime-agnostic (§61). | `fc-context`                                        |
| `fc-authz-store`              | `AuthorizationStore` trait (§45) + `MemoryAuthorizationStore` reference impl. Compare-and-set state transitions, event append, response idempotency (§26, §46, §47). | `fc-authz-request`                                  |
| `fc-authz-manager`            | `AuthorizationRequestManager` (§62). Orchestrates create/evaluate/wait/expire/cancel/reevaluate. In-memory wake registry (§63). | `fc-authz-request`, `fc-authz-store`, `fc-runtime`, `fc-audit` |
| `fc-resolver`                 | `Resolver` trait (§35, §36, §37) + `RetryPolicy` + `ResolutionStatus`. Runtime-agnostic. Registry keyed by `resolver_kind`. | `fc-authz-request`                                  |
| `fc-resolver-test`            | `DeterministicResolver` for tests. Ships as `[dev-dependency]` fixture (§70 Stage 2, §75).                          | `fc-resolver`, `fc-testing`                         |
| `fc-resolver-time`            | `TimeResolver` (§68 §Time). Trivial — a timer + `Signal` retry policy.                                              | `fc-resolver`                                       |
| `fc-resolver-human`           | `HumanResolver`. Challenge schema, typed field validation, responder authentication, idempotent submission (§13, §14, §25, §26, §65). | `fc-resolver`, `fc-authz-request`, `fc-authz-store` |
| `fc-authz-store-continuity`   | Continuity-backed `AuthorizationStore` (§45 Stage 5). WasmOS-only; feature-gated so FortuneCookie still compiles standalone. | `fc-authz-store`, external `continuity-*` crates    |
| `fc-authz-async`              | WASI 0.3 async surface. Bindgen for `authorization`, `requests`, `events`, `responses` interfaces (§20, §22, §23, §25). Host-side of `wait()`/`subscribe()` (§40, §41). | `fc-authz-manager`, `wasmtime`                      |
| `fc-authz-cap`                | Capability-issuance module. Hash-bound / scoped / time-bounded / session-bounded shapes (§33). | `fc-broker`, `fc-authz-request`                     |

Dep graph (rough):

```
fc-authz-request  ────► fc-authz-store  ────► fc-authz-manager  ────► fc-authz-async
       │                    │                     ▲   ▲
       │                    ▼                     │   │
       │             fc-authz-store-continuity    │   │
       ▼                                          │   │
fc-resolver ─── fc-resolver-{test,time,human} ────┘   │
                                                      │
                                            fc-authz-cap ─── fc-broker
```

10 new crates. `fc-authz-request` + `fc-authz-store` + `fc-authz-manager` + `fc-resolver` + `fc-resolver-test` are the MVP set (5). Everything else lands in follow-ups.

### 3.1. Transport crates (FC-0030 companion)

FC-0030 (Human Resolution Transport) separates challenge delivery from
authorization response and adds its own crate cluster. These are NOT part of
FC-0029's MVP; they land alongside `HumanResolver` in Phase 3+. Listed here so
the total FortuneCookie crate landscape after both specs is visible in one
place — see FC-0030 §7.1 for scope details.

| Crate                              | Purpose                                                                                          | FC-0030 phase |
| ---------------------------------- | ------------------------------------------------------------------------------------------------ | ------------- |
| `fc-human-contact`                 | `human-contact` WIT + `ContactEndpoint` trait                                                    | 3             |
| `fc-human-response`                | `human-response` WIT + host-side dispatcher into `fc-authz-manager`                              | 2             |
| `fc-contact-registry`              | `contact-registry` WIT + reference `MemoryContactRegistry`                                        | 3             |
| `fc-contact-adapter-wasmos`        | WasmOS-session delivery (WasmOS deployments only)                                                | 3             |
| `fc-contact-adapter-webpush`       | WebPush RFC 8030 delivery                                                                        | 3             |
| `fc-contact-adapter-cli`           | CLI control-socket + desktop-notification delivery                                               | 3             |
| `fc-contact-adapter-email`         | SMTP delivery                                                                                    | 3             |
| `fc-contact-adapter-slack`         | Slack Web API delivery                                                                           | 3             |
| `fc-delivery-strategy`             | Primary / broadcast-all / quorum strategies                                                      | 3             |

Total after FC-0030 lands: **10 FC-0029 crates + 9 FC-0030 crates = 19 new crates.**

---

## 4. WIT interface changes

**Status: LANDED 2026-09-14.** The `fortunecookie:authorization-request@0.1.0`
package is materialised at `fortunecookie/wit/authorization-request/` and
shipped as a Rust crate via `fc-authz-request-wit` (WIT-drift-guard test
covers records, variants, worlds, and function signatures). The
wasmtime `bindgen!` host-trait layer is stubbed pending stable wasmtime
support for the WASI-0.3 async/future/stream syntax; `fc-authz-wasi`
ships the wake-registry primitive (`requests.wait` semantics) as an
async native future today so a follow-up can wire wasmtime on top with
zero contract change.

**New package:** `fortunecookie:authorization-request@0.1.0` (sibling to
`fortunecookie:authorization@0.1.0`). Sibling — not a version bump on
`authorization` — because §7 mandates the request API not require Continuity;
keeping it in its own package lets consumers import only what they need.

**Files (all new, under `fortunecookie/wit/authorization-request/`):**

| File                     | Interface        | Content (spec cite)                                                                              |
| ------------------------ | ---------------- | ------------------------------------------------------------------------------------------------ |
| `types.wit`              | `types`          | `request-id`, `requirement-id`, `challenge-id`, `capability-id`, `operation`, `named-value`, `value`, `request-state`, `denial`, `authorization-outcome`, `capability-reference`, `waiting-state` (§17). |
| `requirements.wit`       | `requirements`   | `requirement-status`, `resolver-kind`, `requirement`, `human-resolver`, `credential-resolver`, `external-resolver`, `time-resolver` (§18). |
| `human.wit`              | `human`          | `field-kind`, `choice-option`, `field`, `challenge`, `response-value`, `response` (§19). |
| `authorization.wit`      | `authorization`  | `authorize: async func(op: operation) -> result<authorization-outcome, authorization-error>` (§20). |
| `requests.wit`           | `requests`       | `get`, `wait: func -> future<...>`, `cancel: async func`, `request-snapshot` (§22). |
| `events.wit`             | `events`         | `subscribe: func -> result<stream<request-event>, request-error>` (§23). Add `request-event` variant covering §58 event list. |
| `responses.wit`          | `responses`      | `submit-human-response: async func(response) -> result<response-result, response-error>` (§25). |
| `world.wit`              | `client`         | `world client { import authorization; import requests; import responses; import events; }` (§16). |

**Modifications to existing WIT:**

| File                                    | Change                                                                                                       |
| --------------------------------------- | ------------------------------------------------------------------------------------------------------------ |
| `wit/core/types.wit`                    | Leave existing `decision { allow, deny, abstain, challenge }` alone (synchronous path stays). No breaking change. |
| `wit/authorization/authorizer.wit`      | Consider `authorize-result` variant `wait(requirements)` — §16 says exact syntax is negotiable against toolchain. Land only if the reevaluation loop needs it; MVP can drive Wait externally. |
| `wit/broker/broker.wit`                 | Add `RequestBinding` record + optional `binding: option<request-binding>` param to broker's `issue` — mirrors §33 capability shape. |
| `wit/broker/audit.wit`                  | Extend `audit-event` variant with the FC-0029 §58 event set. |

**Not affected:** `wit/manifest/*`, `wit/revocation/*`, `wit/broker/{filesystem,http,pkcs11}-broker.wit`, `wit/admission-config/*`, `wit/types/context.wit`, `wit/evidence/signatures.wit`.

**wit-deps + package resolution:** the new `authorization-request` package must be added to `fortunecookie/wit/deps.toml` if any external consumer needs to reference it; internal consumers pull it via workspace paths.

---

## 5. MVP slice (Phase 0)

**Goal:** Prove the `Wait` outcome + durable `RequestId` + polling `get()` end-to-end,
with a deterministic non-human resolver. Explicitly maps to spec §70 Stage 1 +
enough of Stage 2 to demonstrate reevaluation. Human resolver, WASI 0.3
futures, Continuity persistence, and capability derivation are Phase 1+.

**Recommended first resolver:** `DeterministicResolver` (§70 Stage 2, §75).
It's a test-only resolver that satisfies its requirement when `resolve(value)`
is invoked externally by the harness. This avoids the WASI 0.3 wiring and
human authentication surface entirely — validates the shape in pure Rust.

**In scope for MVP:**

- **Rust crates (new):** `fc-authz-request`, `fc-authz-store` (memory impl only),
  `fc-authz-manager`, `fc-resolver`, `fc-resolver-test`.
- **Rust crates (modified):** `fc-context` gains
  `AuthorizationOutcome { Allowed(CapRef), Denied(Denial), Waiting(WaitingState) }`
  as a *separate* type from `Decision` — keeps `Decision` synchronous.
  `fc-audit` gains `AuthorizationEvent` and `sequence` field.
  `fc-runtime` gains `RequestManager` field + `evaluate_with_deferral()` entry.
- **WIT:** none in MVP. WIT-boundary work lands in Phase 1 once the Rust shape
  is stable. Rationale: iterating on WIT under wit-bindgen 0.60 while also
  iterating on Rust types doubles the churn.
- **Storage:** `MemoryAuthorizationStore` only. Trait boundary designed so
  Continuity swap is Phase 4.
- **Executor:** synchronous `RequestManager::submit_fact()` triggers
  reevaluation inline. No wake registry, no futures, no streams.

**Acceptance test (mirrors §75):**

```
policy: `test:dangerous-action` requires `human.confirmed == true`
manager.authorize(op) -> AuthorizationOutcome::Waiting { request_id: FC-1, requirements: [R1 confirmed] }
store.get(FC-1) -> RequestSnapshot { state: Waiting, ... }
resolver.satisfy(FC-1, R1, value: bool(true))       // synchronous, in-test
manager.get(FC-1) -> RequestSnapshot { state: Allowed, outcome: Some(Allowed(CapRef)) }
```

Then a **restart test** (§75 second half): serialize the store to a
`Vec<u8>`, drop the manager, construct a fresh manager from the
serialized store, verify `get(FC-1)` still returns `Waiting` before the
fact is submitted. Proves the durable-vs-live separation without needing
Continuity yet.

**Deliberately out of scope for MVP:**

- Human resolver, challenge schema, response API
- WASI 0.3 async surface (`wait()`, `subscribe()`)
- Continuity-backed store
- Capability derivation (returns a stub `CapabilityReference`; real capability
  issuance is Phase 3)
- Multi-node behavior (§64)
- Optimistic concurrency version field (add in Phase 2; MVP is single-threaded
  in test)
- Idempotent response submission (Phase 2)
- CLI subcommands

**Size estimate:** ~2,500 lines new Rust across the 5 new crates, ~200 lines
modified across 3 existing crates. Shippable in one focused session assuming
the trait shapes converge quickly.

**Skill/Justfile:** add `just build-authz` and `just test-authz` recipes
grouping the new crates.

---

## 6. Follow-up slices

Phasing follows spec §70 Stages 1-7 with slice numbers renumbered to match
what's left after MVP.

### Phase 1 — WIT boundary + async surface (Stage 4)

- Land the new `fortunecookie:authorization-request@0.1.0` package (all
  8 files from §4 above).
- Implement `fc-authz-async` — host bindings for `wait()`, `subscribe()`,
  `get()`, `cancel()`.
- Add wake registry (§63) to `fc-authz-manager`.
- Extend `fc-runtime-wasmtime` to route calls into `fc-authz-manager`.
- Acceptance: live caller in a wasm guest awaits a Wait request; test
  resolver satisfies; wasm guest wakes. Lost future + reconnect works
  (§40).

### Phase 2 — Human resolver + response API (Stage 3)

- Implement `fc-resolver-human`: challenge schema, typed field
  validation, idempotent submission, responder authentication (integrates
  with `fc-principal-resolver`).
- Implement optimistic concurrency (§47) — `request.version` field enforced
  in `AuthorizationStore::compare_and_set_state()`.
- Implement idempotent response submission (§26) — `response_id`
  deduplication in `fc-authz-store`.
- Extend `fc-cli` with `fc respond <challenge-id>` and `fc request list --waiting`.
- Extend `fc-audit` sink events for human responses.
- Acceptance: end-to-end synthetic test from §75 with a real challenge +
  response instead of a `DeterministicResolver`.

### Phase 3 — Capability derivation (Stage 6) — ✅ LANDED 2026-09-14

- ✅ Implement `fc-authz-cap` — hash-bound / scoped / time-bounded / session-bounded
  capability shapes (§33). Landed as commit `3b0d987f`. Ships:
  - `derive_operation_hash(op)` — deterministic canonical-CBOR SHA-256 (§30).
  - `issue_hash_bound` / `issue_from_binding` — mint capability envelopes.
  - `verify_binding` / `verify_binding_with_scope` — invocation-time gate.
  - `UseTracker` — atomic stateful use-count (compare-and-swap loop).
  - `CapabilityError { HashMismatch | ScopeMismatch | Expired | Exhausted |
    PolicyVersionOutdated }`.
- ✅ Extended `fc-authz-request::CapabilityReference` with the full §33 fields
  (`policy_version`, `scope`, `use_count`, `expires_at`), all
  `#[serde(default)]` so persisted MVP snapshots (`{id, operation_hash}` wire
  form) still restore. New value types: `Operation`, `Scope`, `UseCount`,
  `RequestBinding`.
- ⏳ Extend `fc-broker` `Broker::issue_hash_bound(binding)` to accept
  `RequestBinding` + attach `capability_ref` on `EffectiveGrant`. Sketch
  landed in prior turns; broker/broker-http/broker-registry/broker-fs-wasmtime
  literal churn was mid-flight and reverted by concurrent WIT-surface fork.
  Follow-up: re-apply once concurrent forks quiesce. `issue_hash_bound_grant`
  helper (compose `request(...)?` + envelope) is the intended API.
- ⏳ Extend `fc-issuer` with `CapabilityEnvelope` variant — deferred; the
  `fc-authz-cap` types are the envelope today, wrapping into a `.fc` COSE
  envelope is the next stage.
- Acceptance covered by `fc-authz-cap` unit tests (21): approved action
  receives capability; changed action fails `HashMismatch`; one-shot
  capability rejected on replay via `UseTracker::use_once`.

### Phase 4 — Continuity durability (Stage 5) — ✅ SCAFFOLD LANDED 2026-09-14

- ✅ `fc-authz-store-continuity` crate landed as commit `7fd6f073`.
  Feature-gated stub behind `continuity` — default posture panics on
  construction (with a clear message pointing at
  `MemoryAuthorizationStore`) so standalone FortuneCookie builds preserve
  FC-0029 §1's "usable outside WasmOS" promise. `AuthorizationStore` trait
  impl exists so downstream users can name the type; every method returns
  `StoreError::Backend(FEATURE_DISABLED_MESSAGE)` unless the feature is on.
  `FEATURE_DISABLED_MESSAGE` is a public const for pattern-matching.
- ⏳ Real Continuity wiring behind the feature. `wasm-continuity` lives in
  a separate workspace at `wasmos/wasm-continuity/`; reaching across the
  workspace boundary requires a path-dep or unified publishing —
  deferred to the wasmos umbrella build. Impl bodies inside
  `#[cfg(feature = "continuity")]` are `unimplemented!()` markers today.
- ⏳ Multi-node wake-signal path (§64) — spec explicitly says this must
  degrade to polling.
- ⏳ Acceptance test matrix (§71 §Persistence): restart while waiting,
  restart after response before reevaluation, restart during
  terminalization. Concurrent responses (§27).

### Phase 5 — Additional resolvers (Stage 2 extended, §68)

- `fc-resolver-credential`, `fc-resolver-external`,
  `fc-resolver-attestation`. Each is small once the trait is stable.
- Multi-stage authorization test (§8 nested `WAITING → EVALUATING →
  WAITING`).

### Phase 6 — Policy engine integration

- Extend `fc-opa-bridge` to emit `Wait{reqs}` from Rego policies (see
  §54 example). Requires input-schema extension and unit tests.
- Optionally: teach `fc-jwt-bridge` to signal fact-availability.
- Policy versioning (§29) — pin `policy_version` in each request; default
  behavior is "reevaluate against current policy" per §29.

### Phase 7 — Forge/GitHub integration (Stage 7)

- Prepared-action pattern in a `forge-*` component (spec calls this the
  "first substantial consumer").
- Operation-hash discipline for a real workload.
- Acceptance from §70 Stage 7.

### Phase 8 — Observability + conformance corpus

- Metrics (§59) — `fortunecookie_authorization_*` prometheus surface.
- Full §71 test-matrix as fixtures in `fc-conformance` under
  `authorization_request/*`.
- Load `authorization-request` package into `fc-cli inspect` output.

---

## 7. Open questions

1. **`Decision::Challenge(ChallengeRequest)` vs `Wait(Vec<Requirement>)`.**
   `wit/core/types.wit` already carries `challenge(challenge-request)` in
   the synchronous `decision` variant (used by `fc-verify`). FC-0029 §75
   treats deferral as strictly out-of-band. **Question:** does the existing
   `challenge` case get renamed/deprecated, or does it stay as an in-band
   synchronous variant peer to Wait? **Recommendation:** keep it — the
   in-band `challenge` semantics from FC-0004 don't overlap with a durable
   request; they're synchronous parameter-injection at verify-time. Just
   document the distinction in FC-0029 §17.

2. **Capability shape vs `.fc` envelope.** §33 says capabilities bind to
   `operation_hash + policy_version + expires_at + use_count`. The current
   capability is FC-0002's signed `.fc` envelope. **Question:** does a
   FC-0029 capability become a new envelope variant (breaking FC-0002), a
   header extension inside the existing envelope, or a distinct
   `CapabilityEnvelope` type at a different layer? **Recommendation:**
   distinct `CapabilityEnvelope` in `fc-issuer` — keeps FC-0002 stable and
   lets Phase 3 iterate on shape.

3. **Policy version identity.** §29 wants `policy-id`, `policy-version`,
   `policy-hash`. Manifest today (FC-0003) has a content hash but no
   explicit version field. **Question:** is `policy_version = manifest_hash`
   sufficient, or is a semver-like version field needed? **Recommendation:**
   start with `manifest_hash` (unambiguous, already present); revisit if
   Phase 6 policy-tightening semantics need explicit semver comparison.

4. **Continuity trait boundary.** §45 punts to WasmOS on Continuity
   specifics. The `AuthorizationStore` trait needs to express
   compare-and-set + event-append + idempotency-key without depending on
   Continuity types. **Question:** is the async-trait shape in this plan
   sufficient, or do we need explicit `Transaction` handles? **Recommendation:**
   MVP `AuthorizationStore` methods each represent one atomic operation
   (compare-and-set builds transactions in); revisit if Phase 4 finds
   multi-op transactions unavoidable.

5. **Reevaluation from OPA.** §54 example shows a Rego policy directly
   emitting `require human.reviewed-diff`. The current fc-opa-bridge input
   schema does not include a `requirements` output. **Question:** does the
   bridge learn to lift a Rego rule set into `Vec<Requirement>`, or does
   the manager infer requirements from a policy-side "missing input"
   signal? **Recommendation:** bridge lift — explicit is safer than
   inferred, per FC-0028 shape.

6. **`wasi:cli/environment` dependency in async surface.** `fc-authz-async`
   will trigger the same cargo-component 0.21.1 + wit-bindgen 0.42
   incompatibility that already affects `fc-admission-component` and
   `wasmos-chronos-guest`. **Recommendation:** use the bare
   `cargo build --target wasm32-wasip2` workaround from the top-level
   `justfile: build-chronos-guest` recipe.

7. **Interaction with FC-0025 static grants.** FC-0025 declares static
   grants at manifest time. **Question:** can a static grant declare a
   deferred requirement, or is deferral strictly a runtime construct?
   **Recommendation:** runtime-only for MVP; revisit in Phase 6 if static
   declarations of "always requires human approval" prove ergonomic.

8. **Test resolver location.** `fc-resolver-test` is dev-only; it could
   live inside `fc-testing` instead of as its own crate. **Recommendation:**
   separate crate — `fc-testing` is broad utility, `fc-resolver-test`
   participates in the resolver registry and needs its own deps.

---

## 8. Suggested first PR shape

To keep the MVP reviewable, split into three PRs landing in order:

1. **PR 1 (small): types + store trait.** `fc-authz-request` + `fc-authz-store`
   (trait + memory impl only). No manager, no runtime integration.
   ~800 lines, mechanical.
2. **PR 2 (medium): manager + resolver trait + test resolver.**
   `fc-authz-manager` + `fc-resolver` + `fc-resolver-test`. Unit tests
   only, no runtime hookup. ~1,200 lines.
3. **PR 3 (medium): runtime integration + acceptance tests.** Modify
   `fc-context` (add `AuthorizationOutcome`), `fc-runtime` (add manager
   field), `fc-audit` (add event enum entries). Land the §75 acceptance
   test. ~500 lines new, ~200 modified.

After PR 3 lands, promote FC-0029 status from Proposed → Draft in
`spec/README.md` (since a document is now "being iterated on" per the
status vocabulary).
