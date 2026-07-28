# ADR-015 — Portable-Runtime Reentrancy Invariants

- Status: **Accepted**
- Date: 2026-07-27
- Accepted: 2026-07-27 (enforcement landed alongside the ADR promotion)
- Depends on: [ADR-014](ADR-014-provider-architecture.md) §12 Reentrancy
  (the audit mandate), [ADR-011](ADR-011-native-cm-passthrough.md)
  (Task 65's wasmtime Store re-entry deadlock — the concrete pathology).
- Sourced from: [`docs/reentrancy-audit.md`](../reentrancy-audit.md)
  (Phase-7 audit — this ADR promotes its findings to durable invariants).
- Related: `crates/wasmcm-runtime/src/lib.rs`,
  `crates/wasmcm-runtime-guest/src/runtime_state.rs`,
  `crates/wasmcm-runtime-guest/src/host_engine.rs`,
  `crates/wasmcm-runtime-guest/src/exports.rs` (`wasmcm_dispatch_host_func`).

## Summary

The portable `wasmcm-runtime` MUST enforce five Component-Model
reentrancy invariants at the Runtime layer, regardless of the
underlying Core Wasm backend's permissiveness. Enforcement is
uniform across backends: a compliant behaviour on wasmtime-core
(which currently traps via `BorrowMutError`), on WAMR, on the mock
adapter, on Endive/JVM, and on the self-hosted `HostEngineWasm`
lane must be observably identical.

## Context

ADR-014 established that WasmCM's differentiator is bringing the
Component Model to runtimes that do not implement it natively. As a
consequence, the portable Runtime — not the backend engine — is the
authority on CM semantics. The ADR-014 §Reentrancy note asked for a
dedicated conformance work item; the Phase-7 audit
([`docs/reentrancy-audit.md`](../reentrancy-audit.md)) enumerated
what that entails.

The audit's central finding: the CM reentrancy rules the Canonical
ABI spells out (§5 of the audit: MAY_ENTER, MAY_LEAVE, post-return
exclusivity, async-callback shape, resource-drop dtor scope,
borrow scope) are only implicitly held today, and only on the
wasmtime backend — via wasmtime's own `Store` re-entry ceiling (the
Task 65 pathology). Every other backend (mock, planned WAMR,
Endive/JVM, self-hosted wasm) is permissive and would silently allow
illegal re-entry.

## Decision

### D-1. Invariant catalogue

The portable Runtime commits to enforcing:

- **INV-1 (MAY_ENTER)**. A `RuntimeInstance` currently executing a
  `canon lift` (from `call_export` entry through `post-return`) MUST
  refuse to begin a second lift on the same instance from any code
  path, including from inside a `HostCallbackDispatch` closure
  executed on its behalf. Cross-instance re-entry is subject to the
  same rule against the target instance's state.
- **INV-2 (Post-return exclusivity — already partially enforced)**.
  A new `call_export` MUST NOT begin while a manual-mode
  `post_return_debt` is outstanding. Already enforced at
  `call_export_core` (`crates/wasmcm-runtime/src/lib.rs:10482`);
  diagnostic clarity is being expanded (Phase-7 inline fix).
- **INV-3 (Async-callback narrow re-entry)**. `mint_host_callback_handle_async`'s
  fire-callback path re-enters `engine.call` from inside the outer
  trampoline. This is CM-legal (spec R4) ONLY when the underlying
  engine can absorb the re-entry through a per-invocation caller-
  mediated surface. Backends unable to do so MUST advertise the
  incapability so the runtime refuses to synthesise an async
  trampoline against them.
- **INV-4 (Resource-drop dtor scope)**. `synthesize_resource_drop_trampoline`
  MUST continue to decline to fire `(dtor F)` from inside a callback
  body — the existing decision at
  [`crates/wasmcm-runtime/src/lib.rs:4269-4280`](../../crates/wasmcm-runtime/src/lib.rs)
  is promoted from an implementation choice to a normative invariant.
  Dtor invocation stays on the host-driven `RuntimeInstance::drop_resource`
  path where MAY_ENTER is trivially satisfied.
- **INV-5 (Self-hosted `with_state` uniqueness)**. In the wasm-self
  `HostEngineWasm` lane, `runtime_state::with_state` MUST detect a
  re-entrant call while an outer borrow is live and trap deterministically
  rather than silently aliasing the `UnsafeCell` interior.

### D-2. Typed error variants

`RuntimeError` gains:

```rust
Reentrancy(String),
ReentryIntoInstance { instance: InstanceOwner, from: &'static str },
```

The existing `PostReturnDebtViolation(String)` variant is retained
for API stability and is documented as "the R3 form of a Reentrancy
error".

### D-3. Backend capability bit

`EngineCapabilities` gains one bit (default `false`):

```rust
/// The engine supports re-entering `HostEngine::call` from inside
/// a `HostFuncCallback{,Ext,Async}` body — either because it lacks a
/// store-re-entry ceiling (mock, WAMR, wasm-self) or because it
/// exposes a per-invocation caller-mediated surface
/// (wasmtime-core's `WasmtimeCallerEngine`).
pub caller_mediated_call: bool,
```

Runtime synthesis of an async-callback trampoline
(`mint_host_callback_handle_async`) checks this bit at bind time
and returns a `RuntimeError::Reentrancy(...)` when it is false.

### D-4. Enforcement point placement

- **INV-1 / INV-2**: `call_export_core` and every recursive entry
  the runtime holds through the `Runtime::` methods that end up
  in `call_export_core`. A single `Runtime`-scoped call-stack set
  keyed by `InstanceOwner` gives Gap-C cross-instance coverage.
- **INV-3**: `mint_host_callback_handle_async` (bind time).
- **INV-4**: existing decision, ratified by this ADR — no code
  change needed beyond a comment reference to ADR-015.
- **INV-5**: `runtime_state::with_state` — flag guard, converts to
  `wasm_unreachable` on release.

### D-5. Test surface

Failing skeletons live in
`crates/wasmcm-runtime/tests/reentrancy_invariants.rs`, marked
`#[ignore = "Phase 7 audit: enforcement lands in ADR-015 follow-up"]`
so CI stays green. Each test names the invariant it will exercise.

## Consequences

### Positive

- CM reentrancy semantics become a first-class runtime concern with
  uniform observable behaviour across backends.
- Task-65-style pathologies surface as `RuntimeError::Reentrancy(...)`
  everywhere — no more backend-specific `BorrowMutError` panics
  bubbling up as opaque traps.
- Backend authors (WAMR port, future Chicory port) get a checklist
  they can implement against rather than inferring the invariants
  from wasmtime behaviour.

### Negative

- One extra branch per `call_export` for the MAY_ENTER guard.
  Negligible.
- One extra branch per `with_state` invocation in the self-hosted
  guest. Negligible — but must be wasm32-cheap.
- Some existing `RuntimeError::Engine(Trap(Other(...)))` errors
  will re-classify to `RuntimeError::Reentrancy(...)`. Downstream
  matchers that special-cased trap messages will need to add the
  new arm. Migration is straightforward.

### Neutral

- Async and scheduler-fiber semantics are unaffected. The
  scheduler's fiber-mediated re-entry via `sched::wait_on_set` is
  CM-legal (spec R4) and already localised — see
  [`crates/wasmcm-runtime/src/scheduler.rs:70-86`](../../crates/wasmcm-runtime/src/scheduler.rs)
  Safety commentary.

## Non-goals

- This ADR does not standardise a "conforming Component Model
  Core-embedding contract" (an ADR-014 non-goal). The
  `caller_mediated_call` capability bit is a WasmCM-internal
  concern; it does not attempt to be a general-purpose standard.
- No spec-level extension is proposed. The audit and this ADR both
  describe *WasmCM's enforcement of existing CM invariants* against
  its own runtime — the CM spec already spells the rules out.
- Full formal proof of soundness across every backend is out of
  scope. The invariants above are the observable-behaviour contract;
  the differential-test harness (ADR-014 Phase 6) is the empirical
  cross-check.

## Rollout

1. Land this ADR (Proposed).
2. Follow-up commit adds the two `RuntimeError` variants and the
   `Runtime`-scoped call-stack set (INV-1 / INV-2 / cross-instance).
3. Follow-up commit adds the `caller_mediated_call` capability bit
   and gates the async trampoline synthesis (INV-3). Update
   wasmtime-core adapter to advertise `true`; mock, WAMR (when it
   lands), self-hosted to advertise `false` until they wire a
   caller-mediated surface.
4. Follow-up commit hardens `with_state` (INV-5) — flag guard,
   trap on double-borrow.
5. Un-`#[ignore]` the tests in
   `crates/wasmcm-runtime/tests/reentrancy_invariants.rs` as each
   fix lands.
6. On completion, promote status to **Accepted** and update
   ADR-014 §Implementation plan Phase 7 to reference the
   enforcement PRs.

## Landing note (2026-07-27)

Status flipped to **Accepted** in the same series that landed the
enforcement — the six rollout steps were compressed into a single
landing chain because each fix is small and orthogonal:

- INV-1 / INV-2 (Gap A + Gap C — MAY_ENTER guard, cross-instance
  nesting):
  - Runtime-scoped [`ReentrancyGuard`](../../crates/wasmcm-runtime/src/reentrancy.rs)
    (`Arc<spin::Mutex<BTreeSet<InstanceOwner>>>`) shared with every
    [`RuntimeInstance`](../../crates/wasmcm-runtime/src/lib.rs) the
    runtime produces.
  - Guard acquired at the top of
    [`RuntimeInstance::call_export`](../../crates/wasmcm-runtime/src/lib.rs)
    and [`call_export_no_auto_post_return`](../../crates/wasmcm-runtime/src/lib.rs) —
    both public entry points, so the M7 delegate re-route (which
    calls `nested.call_export`) sees the outer's owner still active.
  - New [`RuntimeError::ReentryIntoInstance { instance, kind, from }`](../../crates/wasmcm-runtime/src/lib.rs)
    with [`ReentrancyKind::{SameInstance, CrossInstanceNesting, SelfHosted}`](../../crates/wasmcm-runtime/src/lib.rs)
    replaces the pre-ADR-015 shape (opaque `BorrowMutError` on
    wasmtime-core; silent success on mock / WAMR / wasm-self).
  - Generic backstop [`RuntimeError::Reentrancy(String)`](../../crates/wasmcm-runtime/src/lib.rs)
    also landed per D-2.
- INV-3 (Gap E — async-callback binding gate):
  - New [`EngineCapabilities.caller_mediated_call: bool`](../../crates/wasmcm-host-api/src/capabilities.rs)
    with explicit values in every in-tree `HostEngine` impl:
    wasmtime-core `WasmtimeCoreEngine` and its `WasmtimeCallerEngine`
    view advertise `true`; `MockEngine`, `WamrEngine`, and
    `HostEngineWasm` advertise `false` (`HostEngineWasm` reads bit 11
    of the u64 wire — hosts that predate the addition set bit 11 to
    `0`, mapping to `false`, matching the ADR-015-safe default).
  - New [`RuntimeError::CallerMediatedCallRequired { operation }`](../../crates/wasmcm-runtime/src/lib.rs).
    Raised by
    [`Runtime::mint_host_callback_handle_async`](../../crates/wasmcm-runtime/src/lib.rs)
    at synthesis time when the capability is `false`, so the async-
    callback trampoline refuses to bind rather than surviving to
    call time and trapping opaquely.
- INV-4 (resource-drop dtor scope): no code change — the existing
  decision at
  [`synthesize_resource_drop_trampoline`](../../crates/wasmcm-runtime/src/lib.rs)
  is now normative per D-1.
- INV-5 (Gap D — self-hosted `with_state` alias trap):
  - [`runtime_state::with_state`](../../crates/wasmcm-runtime-guest/src/runtime_state.rs)
    swapped from `UnsafeCell` to `RefCell` + `try_borrow_mut()` — a
    re-entrant call now panics with the ADR-015-mandated diagnostic
    (converted to `wasm_unreachable` by the wasm32 codegen).  The
    fn is no longer `unsafe`; call-site `unsafe { with_state(...) }`
    wrappers were cleaned up alongside.

Tests: all five in
[`crates/wasmcm-runtime/tests/reentrancy_invariants.rs`](../../crates/wasmcm-runtime/tests/reentrancy_invariants.rs)
un-`#[ignore]`d and passing (`cargo test -p wasmcm-runtime --test
reentrancy_invariants` — 5 passed, 0 ignored).

Downstream migration: any pre-existing test that instantiated an
async-callback binding against the mock adapter must now flip
`caller_mediated_call = true` via
[`MockEngine::set_capabilities`](../../adapters/mock/src/engine.rs)
before instantiating. The only in-tree case
(`tests/m12e_beta3_auto_callback.rs`) is updated in the same landing.
