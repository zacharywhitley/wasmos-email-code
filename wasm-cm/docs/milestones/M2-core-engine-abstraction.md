# Milestone 2 — Core Engine Abstraction

**Goal (plan §Milestone 2):** WasmCM guest code can compile,
instantiate and call core Wasm through the engine interface without
directly depending on an engine.

**Status:** 🟢 landed. All three deliverables in place; all P0+P1
review findings closed; **91 tests passing / 0 failing**, clippy clean
at pedantic level with `-D warnings`.

Synthesized from the M2 workflow output in
[`m2-artifacts/`](m2-artifacts/) — bindings + adapter impl summaries
(`bindings.md` / `mock-impl.md` / `wasmtime-impl.md`) and adversarial
reviews (`mock-review.md` / `wasmtime-review.md`).

---

## What landed

### `crates/wasmcm-host-api` — Rust bindings for `wasmcm:host/core-engine`

Hand-written (no `wit-bindgen` dep). `#![no_std] + alloc + thiserror`
only. 14 unit tests.

- **Single `HostEngine` trait** (~38 dyn-object-safe methods, grouped
  by resource kind matching the WIT file's section order).
- **Kind-parameterised `Handle<K>`** — 32-bit slot + 32-bit generation
  packed into a `u64`. Six zero-sized marker enums
  (`ModuleKind` … `GlobalKind`) give compile-time kind safety with no
  runtime cost. `HandleTable<T, K>` slab helper bumps a slot's
  generation on `remove` so freed handles never alias fresh inserts.
- **`Handle::new(0, 0)` is unassignable** —
  [`HandleTable::insert`](../../crates/wasmcm-host-api/src/handle.rs)
  permanently reserves slot 0 so no live handle encodes to raw `u64`
  `0` (the dispatcher-frame v1 null sentinel — see the P0 fix under
  "Review findings closed" below).
- **`Error` + `TrapCode`** — thiserror-derived enums matching the WIT
  9-arm error and 12-arm trap-code variants; `Error::Trap(#[source]
  TrapCode)` chains categorised traps through `Display`.
- **`Value`** with native `f32`/`f64`, `u128` for `V128`,
  `Option<FuncHandle>` for funcref, `Option<u64>` for externref. NaN
  payloads preserved bit-for-bit through `PartialEq` (matches
  dispatcher-frame v1 semantics).
- **`dispatcher`** module — v1 wire layout constants + `frame_size` /
  `frame_align` / `offset_of` helpers, exercised against every
  example in `docs/dispatcher-frame.md` §Examples.
- **Six `release_*` methods on `HostEngine`** (module / instance /
  func / memory / table / global) with default impls returning
  `Err(InvalidHandle)`. Every real adapter overrides them to call
  `HandleTable::remove` and reclaim slots.

### `adapters/mock` — deterministic in-Rust engine

Does not execute Wasm — simulates the primitive surface. Sufficient
for testing planning / linking / ABI / resource lifecycle work in
future milestones. `std`-only (mocks always run on a full host);
17 unit tests + 2 integration tests + 1 doctest.

- **Registration API.** `MockEngine::register_module(bytes,
  ModuleDescriptor)` keys descriptors off byte contents; `compile`
  looks them up by hash. Function bodies are Rust closures with
  signature `Fn(&MockCallCtx, &[Value]) -> Result<Vec<Value>,
  TrapCode>`.
- **Dispatcher pattern.** Per-`callback_id` closures via
  `register_callback(id, closure)` plus a catch-all
  `register_dispatcher(closure)`. `encode_frame` / `decode_frame`
  round-trip against the frozen `wasmcm_host_api::dispatcher`
  constants for future runtime code to verify wire-format
  conformance.
- **M2 exit-criterion test** — `tests/exit_criterion.rs::m2_full_story`
  boxes `MockEngine` behind `dyn HostEngine`, then walks register
  descriptor → compile → instantiate → export lookup → call → memory
  round-trip → capability report.

### `adapters/wasmtime-core` — wasmtime-backed reference adapter

Uses wasmtime **47.0.2** with `default-features = false, features = ["cranelift", "runtime", "std", "gc", "gc-drc"]`.
Component-model support **deliberately excluded** per plan §22 and
ADR-002. Provides a mature core engine to develop against long before
the Endive adapter is ready and doubles as a future differential-
testing oracle.

- **Split interior mutability.** `WasmtimeCoreEngine` holds
  `store: RefCell<Store<StoreData>>` and `tables: RefCell<Tables>` as
  independent cells (see engine.rs top-of-file design comment). Only
  the store cell is borrowed across `Func::call` / `Linker::instantiate`;
  handle-table lookups happen before the store borrow starts. Any
  trampoline invoked by wasmtime during a call may freely borrow
  `tables`. This is what unblocks the M3 dispatcher path.
- **ExternRef round-trip** via `wasmtime::ExternRef::new(&mut store,
  id)` — requires `gc-drc` feature (already enabled).
- **Result-buffer type seeding** uses wasmtime 47's `Val::default_for_ty(&t)`
  helper — no more all-`Val::I32(0)` pre-seeding.
- **Smoke tests** cover `add(i32,i32)`, `f64` return, multi-value
  `(i32, i64)` return, externref identity round-trip.

---

## Review findings closed

Both adapters got adversarial reviews. All P0 + P1 items were fixed in
a follow-up round; artifacts in
[`m2-artifacts/mock-review.md`](m2-artifacts/mock-review.md) and
[`m2-artifacts/wasmtime-review.md`](m2-artifacts/wasmtime-review.md).

### P0 (correctness blockers)

- **[fixed] Handle null-collision** — first `FuncHandle` inserted had
  slot 0 / gen 0, encoding as raw `u64` `0` (the dispatcher-frame
  null sentinel). `Some(handle)` round-tripped through a frame as
  `None`. Fixed in `HandleTable::insert` (permanently reserves slot
  0). Both adapters got regression tests.
- **[fixed] Wasmtime-core RefCell reentrancy** — `state.borrow_mut()`
  held across `Func::call` would panic with `BorrowMutError` the
  moment any host-import trampoline touched state. Fixed by splitting
  into `store` + `tables` RefCells; trampolines re-enter `tables`
  freely.
- **[fixed] Wasmtime-core stale-handle inconsistency** — seven
  `.expect("stale …Handle")` panics + two `Vec::new()` swallows.
  Panics replaced by typed defaults for infallible-in-trait
  accessors; `module_imports` / `module_exports` retain empty-Vec
  behavior with a documenting comment on the trait-shape ambiguity.
- **[fixed] Wasmtime-core result-buffer type mismatch** — every
  result slot was `Val::I32(0)`, so any non-i32-returning function
  failed at `func.call`. Now uses `Val::default_for_ty(&t)`.

### P1 (semantic gaps)

- **[fixed] Mock `ExternRef(Some(0))`** — collapsed to `None` on
  round-trip. Now the encoder returns
  `Error::Invalid("mock dispatcher: externref id 0 is reserved for null")`.
- **[fixed] Mock 32-bit memory over-grow** — `is64: false` was
  allowed to grow past 65 536 pages. `MemoryStore::new` and `grow`
  now reject over-cap allocations with a categorised error.
- **[fixed] Mock `Error::Unlinkable` misused for runtime dispatch
  failure** — now returns `Error::Trap(TrapCode::Other(...))`
  including the callback id.
- **[fixed] Mock function-body panics escape as Rust panics** — body
  invocation wrapped in `catch_unwind`; caught panics become
  `Error::Trap(TrapCode::Other(msg))`.
- **[fixed] Handle leaks (both adapters)** — six `release_*` trait
  methods overridden to call `HandleTable::remove` and reclaim slots.
- **[fixed] Wasmtime-core `ExternRef` unimplemented** — now round-
  trips `Some(id)` / `None` through `wasmtime::ExternRef::new` /
  `Rooted::data().downcast_ref::<u64>()`. `AnyRef` / `ExnRef` /
  `ContRef` arms surface `Error::UnsupportedFeature` explicitly
  instead of silently coercing to null.

### Deferred (P2 / P3 — tracked for a later focused round)

Not fixed in this milestone; behavior documented in the review
artifacts. Priority order:

- **Mock #7 lying capabilities** — `EngineCapabilities` reports every
  proposal as `true` regardless of what the mock actually simulates.
- **Wasmtime-core #4 capabilities hard-coded** — same shape, from
  the wasmtime side; the record is a literal and can drift from
  `Config` reality across wasmtime patch bumps.
- **Wasmtime-core #6 `table_set` misclassifies type mismatch** as
  `TableOutOfBounds` (should be a type-error variant).
- **Wasmtime-core #7 `ExternType::Tag`** silently reported as an
  empty `(func () -> ())`.
- **Wasmtime-core #8 dispatcher-frame conformance zero at adapter
  boundary** — trampoline always traps; no code path yet marshals a
  real frame via the wasmcm-host-api::dispatcher constants.
- **Wasmtime-core #11 `runtime_error`** labels every non-trap
  wasmtime error as `TrapCode::Other` (adapter-side / host-side
  failures leaked into the guest-trap taxonomy).
- **Mock #6 start-function signature mismatch** classification.
- **Mock #8-10** — memory-OOB trap-taxonomy inconsistency, missing
  dispatcher-frame alignment check, offset arithmetic that wraps in
  release.
- **Mock #12 + wasmtime-core #10 coverage gaps** — tables, globals,
  typed memory helpers, multi-value round-trips, etc.

Some of these dissolve naturally once M3 exercises the dispatcher
path for real (e.g. Wasmtime-core #8), so they are not blocking M2
sign-off.

---

## Exit criterion

Plan §Milestone 2:

> WasmCM guest code can compile, instantiate and call core Wasm
> through the engine interface without directly depending on an
> engine.

Discharged by `adapters/mock/tests/exit_criterion.rs::m2_full_story`,
which walks the full call path through a `Box<dyn HostEngine>` with
no adapter-specific types leaking. Wasmtime-core's
`compile_instantiate_call_add` smoke test discharges the same
criterion against a real Wasm runtime.

Both adapters go through the exact same trait surface. Endive's
adapter (Milestone 8) will slot into that surface without moving
anything on the WasmCM side.

---

## Follow-on ADR

No new ADR needed for M2 — the boundary decisions are already frozen
in [ADR-002](../decisions/ADR-002-core-engine-boundary.md). The
implementation added a small structural extension to `HostEngine`
(the six `release_*` methods) that is consistent with ADR-002's
"handles are opaque, generation-checked resources" rule; if a future
adapter proves the trait shape needs surgery, an amendment ADR
would follow.

## Follow-on work

- **Populate `tests/corpus/wasmtime/`** — the wasm-tools half was
  swept in M1; the wasmtime slot is empty (source path moved at
  HEAD). Pin an older wasmtime SHA or find the new home once the
  M3 sweep needs it.
- **Fixture promotions** from M1 corpus sweep — shared-memory
  instance-types + unlocked-dep / locked-dep name families are in
  `tests/corpus/wasm-tools/` but not in the seed `tests/fixtures/`.
- **P2 / P3 review findings** listed above.

Next milestone: **M3 — Scalar canonical ABI.** The mock adapter is
ready to be the primary test substrate; the wasmtime-core adapter is
ready to be the differential oracle for scalar lift/lower.
