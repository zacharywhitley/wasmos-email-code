Build/tests are green. The findings below are qualitative — bugs and gaps, not build breakage.

---

# Adversarial review — `adapters/wasmtime-core/`

## 1. Reentrancy panic through the `RefCell` will detonate M3's dispatcher path
**File:** `src/engine.rs:238-262` (and every `&self` method that calls `state.borrow(_mut)()`); the trampoline lives at `src/dispatcher.rs:84-96`.
**Defect:** `call()` takes `state.borrow_mut()` and holds it across `func.call(&mut state.store, ...)`. Any invocation the guest makes into a host function-import will reach the trampoline while that borrow is live. The trampoline currently only calls `caller.data()` so this stays hidden — but the whole purpose of M3 is to have the trampoline turn around and call `HostEngine::memory_write`, `HostEngine::call` (into `wasmcm_dispatch`), etc. The moment those calls land they re-enter `state.borrow_mut()`.
**Failure mode:** Not a clean trap: `RefCell` panics with `already borrowed: BorrowMutError`, aborting the host process on the very first real dispatcher marshalling. This is a hard blocker for the milestone the crate exists to unlock, and it is invisible to today's test.

## 2. Handles leak forever — the adapter has no drop/release path
**File:** `src/handle.rs:26-45` (no removers wired), `src/engine.rs:113-227, 542`.
**Defect:** `HandleTable::remove` exists but is never called by the adapter. Every `compile`, `instantiate`, every export-lookup, and every `Val::FuncRef(Some(f))` returned from `call()` inserts a new entry into a table that grows monotonically for the life of the engine. `value_from_wasmtime` inserts a fresh `FuncHandle` for every funcref return value, even when it's the same underlying `wasmtime::Func`.
**Failure mode:** A long-running host leaks memory linearly with the number of guest calls that traffic funcrefs; comparing two `FuncHandle`s obtained from the same underlying function returns `!=` because they occupy different slots; the WIT resource-drop contract has no adapter-side implementation.

## 3. Stale-handle behaviour is inconsistent and can crash the process
**File:** `src/engine.rs:233, 269, 281, 362, 373, 409, 419` (`.expect("stale …Handle")`); `src/engine.rs:119-146` (`module_imports` / `module_exports` return `Vec::new()`).
**Defect:** The seven infallible-in-WIT accessors panic on a stale handle instead of, at minimum, returning an empty/default value. Meanwhile `module_imports` / `module_exports` swallow the same failure mode by returning an empty `Vec`, which is indistinguishable from "the module really has no imports" (the existing test `stale_handle_rejected` even enshrines that mistake). Two adapter-defined behaviours for the same class of caller error.
**Failure mode:** A single misuse by the runtime (very much the fuzz surface once M3 lands) either aborts the host or silently reports zero imports on a real module — and either way violates ADR-002's "handles are opaque, safely checkable" invariant.

## 4. `engine_capabilities()` is hard-coded and disagrees with the actual `Config`
**File:** `src/engine.rs:91-108`, Cargo features `gc` + `gc-drc` in `Cargo.toml:26`.
**Defect:** The returned record is a literal, not derived from the `Config`. With the `gc` / `gc-drc` cargo features on, wasmtime 46 turns `function_references` on by default (it's an implicit prerequisite of GC) and permits reference-types workflows the adapter denies in its report. The adapter also hard-codes `gc: false` while dragging in gc-drc, and reports `simd`/`bulk_memory` as true regardless of whether `Config::wasm_simd` actually accepted the toggle.
**Failure mode:** Guests use `engine-capabilities` to accept-or-reject a component before instantiation. A guest that legitimately needs `function_references` gets rejected here even though `compile()` would succeed; conversely, a report claiming `gc: false` is trusted while the underlying engine happily compiles a GC-using module. The report and reality can drift silently across wasmtime patch bumps.

## 5. `ExternRef` values are entirely unimplemented on both sides of the boundary
**File:** `src/engine.rs:527-530, 549-553, 559-564, 566-575`.
**Defect:** `value_to_wasmtime` and `value_to_ref` return `Error::UnsupportedFeature` for every `Value::ExternRef(_)`. `value_from_wasmtime` returns the same for any non-funcref `Val`. `ref_from_wasmtime` silently maps every non-func `Ref` to `Value::ExternRef(None)`. The WIT `value` variant and `table_get` / `global_get` / `call` all declare externref as a first-class citizen.
**Failure mode:** A table typed `externref` reads back as an all-null table with no way to distinguish real null from unmapped payload. A `global_get` on an externref global panics (via `.expect(...)` on line 421) because `value_from_wasmtime` returns an `Err` that `global_get` unwraps. Any component that traffics externref is effectively broken on this adapter, undocumented anywhere in the crate root.

## 6. `table_set` misclassifies type mismatches as `TableOutOfBounds`
**File:** `src/engine.rs:396-403`.
**Defect:** `.map_err(|_| Error::Trap(TrapCode::TableOutOfBounds))` discards the underlying wasmtime error message and forces every failure — including installing a `funcref` into an `externref` table, or installing a wrong-typed ref — to surface as a bounds trap.
**Failure mode:** A guest tries to install a funcref into an externref table (a legitimate `IndirectCallTypeMismatch` / type-error class), receives `TableOutOfBounds`, and issues a nonsense diagnostic that will send a debugger the wrong way.

## 7. `ExternType::Tag` silently reported as an empty `(func () -> ())`
**File:** `src/engine.rs:511-515`.
**Defect:** The `Tag` arm returns `ExternalType::Func(FuncType { params: [], results: [] })` on the theory that "any module that carries a tag import would have failed to compile above." That's an unverified assumption: wasmtime accepts tag imports at parse time in several configurations, and even with `exceptions` off, the tag can survive to `module_imports` while the failure only appears at `instantiate`. Meanwhile the introspection surface hands the caller a completely fictitious `func` signature.
**Failure mode:** A caller who tries to satisfy the "func" import with a `FuncBinding` will succeed at linking but fail confusingly downstream; nothing anywhere hints that the module actually declares an exceptions-tag import.

## 8. Dispatcher-frame conformance is zero at the adapter boundary
**File:** `src/dispatcher.rs:84-96`; nothing in `src/engine.rs` imports from `wasmcm_host_api::dispatcher`.
**Defect:** The trampoline always traps (`GUEST_DISPATCH_TRAP_UNIMPLEMENTED` or `GUEST_DISPATCH_TRAP_NOT_REGISTERED`). No code path in the adapter computes `frame_size` / `offset_of`, invokes `wasmcm_alloc`, marshals arguments, calls `wasmcm_dispatch`, reads results, or calls `wasmcm_free`. §Examples of `docs/dispatcher-frame.md` (the `()`, `(i32)`, `(i32 i32)`, `(i32 i64)`, `(i32 v128)`, `(i32 f64 i32)`, `(externref)` table) is not touched by anything in this crate.
**Failure mode:** The task rubric lens 9 has zero evidence of compliance. The crate's public claim (dispatcher trampoline works end-to-end) is only true up to "the trampoline traps"; every downstream Milestone-3 caller that relies on this crate to actually forward a call has an untested rug under it.

## 9. `call()` result vector is pre-seeded with `Val::I32(0)` regardless of expected type
**File:** `src/engine.rs:250-254`.
**Defect:** The results buffer is created as `Val::I32(0)` for every result slot. `Func::call` on wasmtime 46 requires the buffer element **types** to match the declared result types, or it errors at call entry. For a function returning `f64` / `v128` / `funcref` / `externref`, this call errors out before the guest ever runs.
**Failure mode:** Any exported function that returns anything other than i32 fails at `func.call` with a wasmtime error such as "results[0] has wrong type" — which then falls through to `runtime_error` and is misreported as `TrapCode::Other(...)`. The only reason the existing `compile_instantiate_call_add` test passes is that `add` returns `i32`. All non-i32-returning tests would fail; there are none.

## 10. Test coverage is grossly incomplete
**File:** `tests/smoke.rs` (only file).
**Defect:** Zero tests exercise `table_get` / `table_set` / `table_grow` / `table_type_of` / `table_size`; zero for `global_get` / `global_set` / `global_type_of`; zero for `memory_grow`; zero for the `f32` / `f64` / `u16` / `u64` typed memory helpers; zero for `instance_export_table` / `instance_export_global`; zero end-to-end for `install_guest_dispatch` (only the negative "not registered" path). No test drives a multi-value return, a funcref value round-trip, a v128 round-trip, or a bounds-check failure on `memory_read` with a nonzero `length`.
**Failure mode:** Bug #9 above is a single-line silent regression that no existing test would catch. Same for a broken `global_get`, a broken `table_grow`, a wrong-endianness `memory_read_u16`, or a misclassified `memory_grow` failure.

## 11. `runtime_error` labels every non-trap wasmtime error as `TrapCode::Other`
**File:** `src/engine.rs:644-653`.
**Defect:** Any non-`Trap` `wasmtime::Error` from `func.call` (result-type mismatch, host-side allocation failure, `Store::limiter` reject, engine interrupt not modelled as `Trap::Interrupt`) is packaged as `Error::Trap(TrapCode::Other(...))`. That says "the guest trapped" for events that were adapter-side or host-side failures.
**Failure mode:** A caller who catches `TrapCode::Other` believing it saw guest-source misbehaviour will attribute an adapter bug or resource-limit event to the component under test. That is precisely the taxonomic leak ADR-002 §4 forbids.

---

Priority ordering: **#1, #3, #9** are correctness/robustness bugs that would surface immediately in real use; **#2, #4, #5** are semantic gaps that will bite as soon as the runtime does anything non-trivial; **#8, #10** are missing safety net; **#6, #7, #11** are misclassification/API-fidelity defects.