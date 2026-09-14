# WasmCM Reentrancy Audit (ADR-014 Phase 7)

- Status: **Landed** 2026-07-27
- Mandate: [ADR-014 §Reentrancy note](decisions/ADR-014-provider-architecture.md)
  and [ADR-014 §Implementation plan Phase 7](decisions/ADR-014-provider-architecture.md).
- Follow-up: [ADR-015](decisions/ADR-015-reentrancy-invariants.md) —
  **Accepted** 2026-07-27; enforcement for Gaps A / C / D / E landed
  alongside the promotion (§Landing note in ADR-015 lists commit
  pointers and code sites).

## 1. Scope and non-goals

ADR-014 §Reentrancy note commits the portable runtime to enforce
observable CM reentrancy semantics *regardless* of the underlying Core
Wasm engine's permissiveness. This audit:

1. Traces the `wasmcm_dispatch_host_func` call chain end-to-end and
   catalogues every transition that touches a component-instance,
   canon-ABI phase, or trap boundary.
2. Compares each Core backend's *permitted* reentrancy against what
   the Component Model specification *legalises*, per backend.
3. Enumerates the enforcement gaps in `crates/wasmcm-runtime` and
   proposes a landing plan.
4. Sketches failing tests for the top-severity gaps.

Non-goals: this audit does not implement enforcement. Fixes land in
follow-ups tracked by ADR-015. Concrete narrow fixes made inline as
part of Phase 7 (a diagnostic improvement to
`RuntimeError::PostReturnDebtViolation`, none material to correctness)
are cited where they occur; nothing else in `wasmcm-runtime` behaviour
changes with this landing.

## 2. Call-chain diagram

```
                     Host embedder (Rust / JVM / JS)
                                  |
                                  v
       Runtime::instantiate_with_imports  (crates/wasmcm-runtime/src/lib.rs)
                                  |
                                  v
   RuntimeInstance::call_export → call_export_core
                                  |
                                  v
                    engine.call(core_func, args)   <── HostEngine::call
                                  |
                                  v
                     Core Wasm executes the lift adapter
                                  |
                    (import call from lift adapter body)
                                  |
                                  v
                     host func trampoline body
                (from Runtime::mint_host_callback_handle_{with_local,
                 memfull, async}; captured via engine.create_host_func*)
                                  |
                                  v
             lift args off flat wire → invoke HostCallbackDispatch
                (Arc<dyn Fn(u32, &[ComponentValue]) -> Result<...>>)
                                  |
             (self-hosted case only: the closure body is the
             wasmcm-runtime-guest, which walks BACK through
             HostEngineWasm and re-enters host_call → the host is
             expected to route to wasmcm_dispatch_host_func on the
             SAME core instance for a create_host_func-synthesised
             handle. Wall 8.)
                                  |
                                  v
                     dispatcher returns ComponentValues
                                  |
                                  v
   (async only) engine_dyn.call(callback_handle, [event, waitable,
                 payload])                                       ← re-enters
                                                                   engine.call
                                                                   INSIDE the
                                                                   outer
                                                                   engine.call
                                  |
                                  v
                     lower results back to flat wire
                                  |
                                  v
              trampoline returns → Core Wasm resumes lift adapter
                                  |
                                  v
              lift adapter returns → engine.call returns to
              call_export_core → lift results / fire (post-return)
```

**Concrete file map**:

- `wasmcm_dispatch_host_func` export:
  [`crates/wasmcm-runtime-guest/src/exports.rs:1274`](../crates/wasmcm-runtime-guest/src/exports.rs).
  Called by an adapter's host-func trampoline that was created via
  `HostEngine::create_host_func` on the runtime-guest's OWN instance
  (Wall 8 — the self-hosted analogue).
- Guest-side callback registry (isolated from `with_state`):
  [`crates/wasmcm-runtime-guest/src/host_func_registry.rs`](../crates/wasmcm-runtime-guest/src/host_func_registry.rs).
- Runtime-side sync trampoline synthesis:
  [`crates/wasmcm-runtime/src/lib.rs:3410`](../crates/wasmcm-runtime/src/lib.rs)
  (`mint_host_callback_handle_with_local`), 3731 (`_memfull`),
  4012 (`_async`).
- HostEngineWasm (self-hosted wire wrapper):
  [`crates/wasmcm-runtime-guest/src/host_engine.rs:77`](../crates/wasmcm-runtime-guest/src/host_engine.rs).
- Wasmtime-core adapter with the two-cell store/tables split:
  [`adapters/wasmtime-core/src/engine.rs:66-72`](../adapters/wasmtime-core/src/engine.rs).
- Mock adapter (single `Mutex`-guarded state):
  [`adapters/mock/src/engine.rs`](../adapters/mock/src/engine.rs).
- Phase-3 empirical receipt that `wasmcm_dispatch_host_func` reaches
  the runtime-guest through ordinary core exports:
  [`hosts/wasmtime-core/tests/dispatch_export.rs`](../hosts/wasmtime-core/tests/dispatch_export.rs).

## 3. Transition catalogue

Each row records the invariants that hold at the boundary. Columns:

- **Component instance** — which `RuntimeInstance` (if any) is on the
  logical call stack.
- **Core instance** — which core-wasm `InstanceHandle` is executing.
- **CM call phase** — `bare Core`, `canon lift (params)`,
  `canon lift (body)`, `canon lift (results)`, `canon lower`, or
  `post-return`.
- **Component exit** — whether the outer component-level `call_export`
  has returned yet.
- **Trap enabled** — traps enabled / masked (masked only inside a
  scheduler-managed fiber's park/resume dance).
- **Fiber** — whether execution is on a scheduler-owned fiber (only
  under the `scheduler-fiber` feature).
- **Re-entry PHYSICALLY possible** — whether the language runtime
  (Rust borrow checker + backend engine) permits a nested call into
  the same component-instance.
- **Re-entry LEGAL per CM** — whether the Component Model spec /
  Canonical ABI would sanction the nested call as observable
  behaviour.

| # | Transition | Component instance | Core instance | CM call phase | Component exit | Trap | Fiber | Re-entry POSSIBLE | Re-entry LEGAL per CM |
|---|-----------|--------------------|---------------|---------------|----------------|------|-------|-------------------|-----------------------|
| 1 | Host calls `Runtime::call_export("f")` | none live | none | (about to enter) | n/a | enabled | none | — | — |
| 2 | `call_export_core` guard: reject if `post_return_debt.is_some()` | outer | none | pre-lift | outer not entered | enabled | none | n/a | n/a — this is the guard itself |
| 3 | `call_export_core` lowers params, invokes `engine.call(core_func, args)` | outer | outer | canon lift (about to execute) | outer entered | enabled | none | n/a | n/a |
| 4 | Core Wasm executes the lift adapter; the lift adapter body calls a lowered import | outer | outer | canon lift (body) | outer entered | enabled | none | wasmtime: NO (store `&mut` held); mock: yes (per-op mutex); wasm-self: yes (host_* returns) | NO — the outer instance is `MAY_ENTER = false` per CM |
| 5 | Import lands in host-func trampoline body (`mint_host_callback_handle_with_local` closure) | outer | outer | canon lower (host side) | outer entered | enabled | none | — | — |
| 6 | Trampoline calls `(dispatch_captured)(func_idx, &cm_args)` — user-supplied `HostCallbackDispatch` | outer | outer | canon lower (dispatch) | outer entered | enabled | none | user closure could try to call `Runtime::call_export` on the outer instance | NO — outer is still MAY_ENTER=false |
| 7 | Async trampoline branch fires `engine_dyn.call(callback_handle, [SUBTASK,0,0])` | outer | outer | canon lower (callback) | outer entered | enabled | none | wasmtime-core: yes via `Caller`-mediated `WasmtimeCallerEngine::call`; mock: yes; wasm-self: yes | SPEC-LEGAL — this is the `opts.callback` shape, which the spec designs precisely for the "re-enter from lower" case |
| 8 | Wasm-self case: dispatch body walks HostEngineWasm → `host_call` extern → host loops back through `wasmcm_dispatch_host_func` on the same guest core instance | outer | outer (guest self) | canon lower (nested) | outer entered | enabled | none | yes (single-threaded wasm32; UnsafeCell is not policed) | UNSPECIFIED — depends whether the nested call touches state the outer `with_state` borrow aliases |
| 9 | `create_host_func`-synthesised trampoline for `canon resource.new` T | outer | outer | canon lower (resource op) | outer entered | enabled | none | wasmtime: mutex on registry; wasm-self: same `with_state` risk as row 8 | LEGAL — resource ops are pure table mutations, no lift/lower recursion |
| 10 | `synthesize_resource_drop_trampoline` deliberately DOES NOT invoke the (dtor F) — see comment at `lib.rs:4269-4280` | outer | outer | canon lower (resource op) | outer entered | enabled | none | intentionally suppressed | LEGAL by design — the runtime declines the reentry rather than assuming it is safe |
| 11 | `RuntimeInstance::drop_resource` (host-driven, not from inside a callback) fires the dtor via `engine.call` | outer | outer | bare Core | not on a call stack | enabled | none | yes | LEGAL |
| 12 | Delegate binding: outer `call_export` re-routes to `nested.call_export` | outer + nested | none → nested's outer | (about to enter nested) | outer entered, nested not | enabled | none | this IS the nested entry | LEGAL — nested is `MAY_ENTER = true` at this instant |
| 13 | Scheduler fiber: `sched::wait_on_set(handle)` suspends into the parent frame; the parent may resume another fiber whose body re-enters `HostCallbackDispatch` on the same component instance | outer (parked) | outer (suspended) | (canon lower, parked) | outer entered | enabled | fiber A parked | yes — the whole reason the scheduler exists | LEGAL in the async CM but ONLY under the `wait/poll/yield` async-context primitives; a bare-sync re-entry is still illegal |
| 14 | Scheduler resumes fiber A after event | outer | outer | canon lower (resumed) | outer entered | enabled | fiber A resumed | — | — |
| 15 | Lift adapter returns → `engine.call` returns to `call_export_core` | outer | outer | canon lift (results) | outer entered | enabled | none | — | — |
| 16 | `call_export_core` lifts results, then (auto path) invokes `(post-return)` via `engine.call` | outer | outer | post-return | outer entered | enabled | none | wasmtime: yes (fresh top-level store borrow); mock: yes | LEGAL — post-return is the sanctioned re-entry point per CanonicalABI.md `canon lift` |
| 17 | Manual-mode: `call_export_no_auto_post_return` returns with `post_return_debt = Some(...)` | outer | outer | (between lift-body and post-return) | outer returned to host | enabled | none | attempting a second `call_export` while debt outstanding | ILLEGAL — spec forbids beginning a new lift before post-return runs; `call_export_core:10482` enforces on this instance |
| 18 | Host calls `consume_result_and_post_return(name)` | outer | outer | post-return | outer entered | enabled | none | LIFO discharge on the same name enforced at `lib.rs:10447` | LEGAL |

Row count: **18**.

## 4. Per-Core-backend permissiveness comparison

### 4.1 `adapters/wasmtime-core` (portable-over-wasmtime)

- **Physical permissiveness**: NOT permissive. Every `HostEngine`
  method that touches the store takes `self.store.borrow_mut()`;
  a nested top-level `engine.call` reached from inside a
  `Func::call` panics with `BorrowMutError`. This is the direct
  descendant of Task 65's wasmtime Store re-entry ceiling
  (ADR-011 §Context).
- **Two-cell split** (`store` vs `tables`,
  `adapters/wasmtime-core/src/engine.rs:66-72`) permits trampolines
  to look up handles via `self.tables.borrow(_mut)()` without
  aliasing the store borrow. Regression pinned by
  `trampoline_can_reenter_tables_only_hostengine_methods`.
- **Caller-mediated widened surface**
  (`WasmtimeCallerEngine::call`, `engine.rs:1048`) is the ONLY
  supported in-callback re-entry. Uses `caller.as_context_mut()`
  rather than the outer store borrow — so `create_host_func_ext` /
  `create_host_func_async` closures may legitimately call the
  engine (this is what `mint_host_callback_handle_async` at
  `crates/wasmcm-runtime/src/lib.rs:4205` relies on to fire
  `opts.callback`).
- **CM-illegal calls the backend nevertheless permits**: none in
  the sync case — wasmtime refuses first. In the async case the
  `Caller`-mediated call is permitted AND is CM-legal for the
  `opts.callback` shape only; the runtime does not currently
  refuse a `Caller`-mediated call at a canon-lower / lift entry
  that would violate `MAY_ENTER` on the same component instance
  (Gap A below).

### 4.2 WAMR (planned — `hosts/wamr-cm/` in flight)

- **Physical permissiveness**: **assumed permissive**. WAMR's C
  API has no built-in store-re-entry ceiling. `wasm_runtime_call_wasm`
  can be re-entered from within a native-symbol callback so long as
  each call has a distinct `wasm_exec_env_t`. (Claim scoped to
  WAMR's documented model; empirical verification pending the port
  landing.)
- **CM-illegal calls this permits**: every row in §3 marked "ILLEGAL"
  where wasmtime refuses via `BorrowMutError`. WAMR would happily
  run the nested call and observe whatever aliasing the runtime-side
  data structures allow.
- **Consequence**: `wasmcm-runtime` MUST police these at the
  portable layer; the backend will not.

### 4.3 `adapters/mock`

- **Physical permissiveness**: **permissive**. State is a single
  `Mutex<State>` held for the duration of a lookup, released for
  the actual call body (`engine.rs:107-125`); individual memories /
  tables / globals live in per-entry `Arc<Mutex<_>>`.
- **CM-illegal calls this permits**: same set as WAMR. The mock
  will happily re-enter `MockEngine::call` from inside a
  `HostFuncCallback` body and the two calls will interleave state
  mutation. This is deliberate — the mock exists to catch runtime-
  layer bugs, not backend-layer ones.

### 4.4 JVM / Endive (external repo, not modified by this audit)

- **Physical permissiveness**: **assumed permissive with caveats**.
  Endive is core-only; native re-entry works if the JVM stack has
  head-room and the Java-side dispatcher does not synchronise the
  guest instance. (Claim scoped to Endive's documented model;
  empirical verification lives in that repo.)
- **CM-illegal calls this permits**: same set as WAMR.

### 4.5 `HostEngineWasm` (self-hosted — runtime-guest built as wasm)

- **Physical permissiveness**: **permissive with a
  `with_state`-shaped land-mine**. The wasm32-unknown-unknown target
  is single-threaded, `RuntimeState` lives in an `UnsafeCell` behind
  `with_state`, and the singleton comment at
  [`crates/wasmcm-runtime-guest/src/runtime_state.rs:185`](../crates/wasmcm-runtime-guest/src/runtime_state.rs)
  reads: *"Callers MUST NOT hold the returned reference across a
  re-entrant call back into the guest… In practice every export is a
  leaf call from the host, so this constraint is trivially
  satisfied."*
- The **`host_func_registry` singleton is deliberately independent**
  from `with_state` (see the module doc on
  [`crates/wasmcm-runtime-guest/src/host_func_registry.rs:11-20`](../crates/wasmcm-runtime-guest/src/host_func_registry.rs))
  so a `create_host_func` callback firing from inside a `with_state`
  borrow does not immediately alias — it clones the `Arc` out and
  releases the registry borrow before invocation.
- **CM-illegal calls this permits**: any callback body that reaches
  `HostEngine::call` on `HostEngineWasm` triggers an extern
  `host_call`; the host may route the resulting invocation to
  `wasmcm_dispatch_host_func` on the same guest core instance —
  and that entry begins a fresh `with_state` borrow inside the
  aliased outer one (undefined behaviour, not a `BorrowError`
  panic, because `UnsafeCell` is not policed at runtime). The
  runtime-guest's own dispatcher exports (`wasmcm_alloc`,
  `wasmcm_free`, `wasmcm_dispatch`, `wasmcm_dispatch_host_func`)
  are **leaf** by design — they do not call `with_state`. But the
  higher-level exports (`wasmcm_parse_v2`, `wasmcm_instantiate_v2`,
  `wasmcm_call_export_v2`) do; re-entering any of those from
  inside a host-driven dispatch would alias. This is the
  self-hosted analogue of the Task 65 pathology, and it is not
  currently detected.

## 5. Canonical ABI rules the audit relies on

Citations to the CM spec's `design/mvp/CanonicalABI.md` — snapshot
tag current as of 2026-07-27. Rules are named for use by ADR-015.

- **R1 — MAY_ENTER**. `canon lift`'s prelude asserts
  `caller_instance.may_enter[callee_instance]` and drops that flag
  to `false` for the duration of the callee's execution. A nested
  synchronous entry (from a lowered import back into an export on
  the same component instance) MUST trap. Reference: `CanonicalABI.md`
  §`canon lift` (`assert callee.may_enter`).
- **R2 — MAY_LEAVE**. During `canon lift` param-lifting and
  `canon lower` result-lowering, the callee's `may_leave` is
  `false`; host-side memory reads / writes that would call the
  guest's `realloc` re-entrantly are forbidden. Reference:
  `CanonicalABI.md` §`canon lift` and §`canon lower`.
- **R3 — post-return exclusivity**. A subsequent `canon lift` on the
  same component instance MUST NOT begin until any pending
  `post-return` from the previous lift has run. Reference:
  `CanonicalABI.md` §`canon lift` (`post-return`).
- **R4 — async callback shape**. `canon lower` with
  `opts.callback = Some(f)` schedules `f` to be called after the
  callee returns; this is the ONLY sanctioned in-flight re-entry
  for the async model. Reference: `CanonicalABI.md`
  §`canon lower` + `Component Async ABI` §callback.
- **R5 — resource-drop dtor**. If a defined resource declares
  `(dtor F)`, dropping the last owning handle MUST invoke `F` on
  the entry's `rep` before the slot is reclaimed. `F` runs at the
  point of drop, in the same component instance, and is subject to
  R1 (so calling `resource.drop` from inside another lift on that
  instance is UB per the spec). Reference: `CanonicalABI.md`
  §`canon resource.drop`.
- **R6 — borrow scope**. A `borrow<T>` handed to a callee is only
  live for the callee's execution; the callee must not stash it
  across a lift/lower boundary. Reference: `CanonicalABI.md`
  §Handle Tables.

## 6. Enforcement gap catalogue

Each gap tags a rule violated (§5), the row(s) in §3 where it
surfaces, current backend-side detection (if any), and the proposed
landing point.

### Gap A — no MAY_ENTER guard on `RuntimeInstance` (violates R1) — **Landed** (ADR-015 v-Accepted)

- **Rule violated**: R1 (MAY_ENTER).
- **Surfaces in**: §3 rows 4, 6, 8 (all "NO — outer is MAY_ENTER=false").
- **Current detection**: only wasmtime-core, and only implicitly
  (`BorrowMutError` panic if the closure attempts a fresh
  `engine.call`). Mock, WAMR (planned), wasm-self all silently
  permit the illegal call.
- **Where to land the fix**: a `Cell<bool> may_enter` on
  `RuntimeInstance` (or a stack-depth counter for future async);
  `call_export_core` asserts `may_enter` on entry and flips it to
  `false` for the duration of the call; every re-entry attempt on
  the SAME instance (checked by pointer identity or an owner id)
  returns a new `RuntimeError::ReentryIntoInstance { instance:
  InstanceOwner }` variant.
- **Test coverage**: `reentry_into_same_instance_from_host_callback_is_rejected`
  in `crates/wasmcm-runtime/tests/reentrancy_invariants.rs`
  (skeleton landed this phase, `#[ignore]`d for ADR-015).

### Gap B — no dedicated `RuntimeError::Reentrancy*` variants — **Landed** (ADR-015 v-Accepted)

- **Rule violated**: none directly — this is a diagnostic gap.
- **Surfaces in**: dispatcher-body errors from §3 row 6 (an
  illegal re-entry attempt caught by wasmtime's `BorrowMutError`
  gets wrapped into `wasmcm_host_api::Error::Trap(TrapCode::Other)`
  → `RuntimeError::Engine` — indistinguishable from any other trap).
- **Current detection**: none — no code path branches on
  "reentrancy" today.
- **Where to land the fix**: introduce two `RuntimeError` variants
  in `crates/wasmcm-runtime/src/lib.rs:89`:
  - `Reentrancy(String)` — generic backstop for a re-entry attempt
    the runtime detected pre-call.
  - `ReentryIntoInstance { instance: InstanceOwner, from: &'static
    str }` — the specific R1 violation raised by Gap A's guard.
  - Optional: promote `PostReturnDebtViolation` to a
    `Reentrancy::PostReturnDebt` sub-variant (equivalent to today's
    error; kept as its own arm for API stability).
- **Test coverage**: exercised by every other gap's test.

### Gap C — cross-instance `MAY_ENTER` not modelled on nested instances — **Landed** (ADR-015 v-Accepted)

- **Rule violated**: R1 (MAY_ENTER, cross-instance case).
- **Surfaces in**: §3 row 12 nested-entry is legitimate only if the
  nested instance is not itself MAY_ENTER=false. Today
  `nested.call_export` re-enters `call_export_core` on the nested
  which will bounce on its OWN `post_return_debt` guard only. If
  code path X starts an outer call which delegates to nested Y, then
  Y's export calls back into X's dispatcher (via a `HostCallback`
  that closes over X), the runtime does not detect the illegal
  outer re-entry.
- **Current detection**: none.
- **Where to land the fix**: same as Gap A but the check runs
  against a `Runtime`-wide set of `InstanceOwner`s currently on the
  call stack, not per-instance. Requires threading a small
  reentrancy context through `call_export_core`.

### Gap D — `with_state` self-hosted alias risk (violates R1 for the
runtime-guest itself) — **Landed** (ADR-015 v-Accepted)

- **Rule violated**: R1 (MAY_ENTER, self-hosted specialisation).
- **Surfaces in**: §3 row 8.
- **Current detection**: none — `UnsafeCell` is not policed at
  runtime. The soft convention in the doc-comment is honoured today
  because higher-level exports are all leaf-called by the host,
  and callbacks route through the `host_func_registry` singleton
  which is deliberately independent from `with_state`. This is
  fragile: any future export that (a) uses `with_state` AND
  (b) reaches an engine call that could round-trip back through
  another guest export while holding the borrow would UB.
- **Where to land the fix**: cheapest correct answer is a
  `Cell<bool> IN_STATE` flag inside `runtime_state.rs` and an
  early panic (converted to a Wasm `unreachable` on release) at
  `with_state` entry if it is already set. Costs one branch; makes
  the aliasing invariant a runtime-checked one rather than a
  doc-comment one. Alternative: refactor to `RefCell` and let the
  runtime enforce it structurally (small perf hit on wasm32, no
  unsafe left in the singleton path).

### Gap E — async `opts.callback` re-entry not scoped to the async
context (partial R4) — **Landed** (ADR-015 v-Accepted)

- **Rule violated**: R4 (async callback shape) — but only for the
  narrow case where a callback signature is minted `async` even
  though the interface is sync. Today,
  `mint_host_callback_handle_async` fires `engine_dyn.call(
  callback_handle, ...)` unconditionally from inside the
  trampoline body (see `crates/wasmcm-runtime/src/lib.rs:4205`).
  For the wasmtime-core adapter this rides
  `WasmtimeCallerEngine::call` (safe); for the mock and wasm-self
  adapters `engine_dyn.call` is a full re-entry with no scheduler
  context.
- **Current detection**: none; the fire path assumes the
  backend can absorb the re-entry.
- **Where to land the fix**: gate the sync fire on a capability
  bit `EngineCapabilities.caller_mediated_call` (new). Backends
  that can prove they route `call` through a per-invocation
  `Caller`-equivalent may opt in; others surface
  `RuntimeError::Reentrancy(...)` at synthesis time so the async-
  callback shape refuses to bind rather than silently misbehaving
  at call time.

### Gap F — `PostReturnDebt` diagnostic does not name the offending
instance identity

- **Rule violated**: R3 in spirit (message clarity, not
  correctness).
- **Surfaces in**: §3 row 17 — today the message says "post-return
  debt is owed by export 'X'" without naming which
  `InstanceOwner`; when M7 delegate composition is in play the
  same export name can appear on multiple nested instances.
- **Current detection**: enforced at `call_export_core:10482` and
  `consume_result_and_post_return:10447`. The check itself is
  correct; only the wording is thin.
- **Fix landed inline this phase**: message extended to include
  the `InstanceOwner` id. See the commit tagged
  `refactor(runtime): name InstanceOwner in
  PostReturnDebtViolation` — narrow, doc-only change to the two
  format strings.

## 7. Fixes landed inline in Phase 7

Only Gap F qualified for an in-phase landing (diagnostic-only,
one-line change per site, zero behavioural impact). Every other gap
above requires a new invariant to be encoded in `RuntimeInstance` /
`Runtime` state — that lands under ADR-015.

## 7a. Landing summary (2026-07-27, ADR-015 v-Accepted)

- **Gap A / Gap B / Gap C**: Runtime-scoped [`ReentrancyGuard`](../crates/wasmcm-runtime/src/reentrancy.rs);
  `RuntimeError::{Reentrancy, ReentryIntoInstance{instance,kind,from}, CallerMediatedCallRequired}`
  + `ReentrancyKind::{SameInstance, CrossInstanceNesting, SelfHosted}`
  in [`wasmcm-runtime`](../crates/wasmcm-runtime/src/lib.rs).
- **Gap D**: [`with_state`](../crates/wasmcm-runtime-guest/src/runtime_state.rs)
  swapped from `UnsafeCell` to `RefCell` + `try_borrow_mut()`; the fn
  is no longer `unsafe`, unnecessary `unsafe {}` wrappers cleaned up.
- **Gap E**: [`EngineCapabilities.caller_mediated_call`](../crates/wasmcm-host-api/src/capabilities.rs)
  wired into every in-tree `HostEngine` impl; gated in
  [`Runtime::mint_host_callback_handle_async`](../crates/wasmcm-runtime/src/lib.rs).
- **Gap F**: unchanged — landed inline in Phase 7 (§7).
- **Tests**: all five in
  [`crates/wasmcm-runtime/tests/reentrancy_invariants.rs`](../crates/wasmcm-runtime/tests/reentrancy_invariants.rs)
  un-`#[ignore]`d and passing.

See [ADR-015 §Landing note](decisions/ADR-015-reentrancy-invariants.md)
for per-gap code pointers.

## 8. Test plan sketch

Landed as `#[ignore]`'d skeletons in
`crates/wasmcm-runtime/tests/reentrancy_invariants.rs`:

1. **`reentry_into_same_instance_from_host_callback_is_rejected`**
   (Gap A) — instantiate a fixture whose lowered import body,
   through a mock-provided `HostCallbackDispatch`, calls
   `Runtime::call_export` on the same `RuntimeInstance`. Expect a
   `RuntimeError::ReentryIntoInstance { .. }`. Today panics with a
   wasmtime `BorrowMutError` under `wasmtime-core` and silently
   deadlocks / reads stale state under mock.
2. **`post_return_debt_names_instance_owner_in_diagnostic`**
   (Gap F verification) — call
   `call_export_no_auto_post_return`, then attempt another export
   call, assert the `Display` of the error string contains the
   `InstanceOwner` id. This passes with the inline fix (Gap F);
   included in the test file so a regression flips it.
3. **`async_callback_binding_refuses_on_non_caller_mediated_engine`**
   (Gap E) — synthesise a canon-lower with
   `opts.callback = Some(f)` on the mock adapter. Expect a
   `RuntimeError::Reentrancy(...)` at synthesis time (post-fix);
   today succeeds silently and traps only if the callback actually
   fires.
4. **`nested_delegate_reentry_into_outer_is_rejected`** (Gap C) —
   two-component composition where nested Y's export calls back
   through a `HostCallback` that captured outer X's runtime. Expect
   a `RuntimeError::ReentryIntoInstance { instance: outer.owner
   }`. Today undetected on every backend.
5. **`self_hosted_with_state_double_borrow_is_rejected`** (Gap D)
   — a non-wasm32 unit test that installs a fake `HostEngine`
   whose `call` synchronously re-enters `with_state`. Expect the
   Cell-guarded panic (after the ADR-015 fix). Today UB (test is
   `#[ignore]`d until the flag lands).

## 9. Summary

Three findings dominate:

- **Gap A (missing MAY_ENTER guard)** is the top-severity
  divergence — the CM's core reentrancy invariant is only enforced
  today by the wasmtime backend's `BorrowMutError` side-effect,
  and no other backend catches it.
- **Gap D (`with_state` alias risk in self-hosted mode)** is the
  self-hosted analogue and is currently held together by a soft
  doc-comment convention.
- **Gap C (cross-instance nested composition)** is the M7-era
  extension of Gap A and needs the same enforcement to be
  Runtime-scoped rather than Instance-scoped.

Gap B (typed variants), E (async-callback capability gate), and
F (diagnostic clarity) are dependent follow-ups; F is landed
inline.

The audit does not touch the scheduler's async legality: fiber-
mediated re-entry via `sched::wait_on_set` is genuinely spec-
sanctioned (R4), and the scheduler already localises the necessary
invariants (module doc §Safety, `crates/wasmcm-runtime/src/scheduler.rs:70-86`).
