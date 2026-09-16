# Phase 6.16 — Global primitive (design + API surface stub)

**Date opened**: 2026-09-16
**Workload**: fiji-jit-broker's `jit_guest_loader.rs` PIC
dylink imports (5 globals used to wire the guest+libc peer
pair). Corresponds to Rank #2 blocker in the fijivm-side
migration audit.
**Status**: API surface + `GlobalDescriptor` + `Global` +
`GlobalImpl` LANDED. `Runtime::create_global` returns
`CapabilityUnavailable(wasmos:global)` in all adapters —
linker-install wire-up is a follow-up primitive gated on
design iteration.

## Motivating workload

`crates/fiji-jit-broker/src/jit_guest_loader.rs` (fijivm)
loads a PIC guest paired with a `libc.so` peer, both
requiring `dylink.0`-declared imports for their PIC state:
  * `env.__memory_base` — i32 const, guest data-region base.
  * `env.__table_base` — i32 const, guest table-region base.
  * `env.__stack_pointer` — i32 var, stack top.
  * `env.__memory_base_libc` — i32 const, libc data-region.
  * per-symbol `GOT.func` / `GOT.mem` — i32 var placeholders
    resolved after instantiate via element-segment parsing.

Today these are created with wasmtime directly:

```rust
let g = wasmtime::Global::new(
    &mut store,
    GlobalType::new(ValType::I32, Mutability::Var),
    Val::I32(0),
)?;
linker.define(&mut store, ns, name, g)?;
```

The two operations are: (1) allocate a global in the store,
(2) install that global as a named import on the linker for
subsequent instantiation.

## What's landed (this commit)

**API surface**:
  * `wasmos_runtime_api::GlobalDescriptor { initial: CoreValue,
    mutable: bool }`.
  * `wasmos_runtime_api::Global` opaque handle (`Arc<dyn
    GlobalImpl>`).
  * `wasmos_runtime_api::GlobalImpl` adapter-facing trait.
  * `Runtime::create_global(&self, GlobalDescriptor)
    -> RuntimeResult<Global>` — default returns
    `CapabilityUnavailable(wasmos:global)`.
  * Capability `wasmos:global`.

**Not landed**: the linker-install wire-up, and the wasmtime
v48 adapter impl of `create_global`. See below.

## Deferred: linker-install primitive

The store-lifetime problem: `wasmtime::Global::new(store, ...)`
anchors the Global to a specific Store. For dylink use, the
Global must be created in the SAME Store as the ModuleInstance
that imports it. Today `Runtime::instantiate_module` creates a
fresh Store internally — no way for consumers to inject
Globals into that store.

Three shapes possible for the wire-up:

  1. **PreparedInstance / builder**: split instantiate into
     `Runtime::prepare(module) -> PreparedInstance` then
     `PreparedInstance::add_global_import(module, name, desc)`
     then `PreparedInstance::instantiate(context) -> ModuleInstance`.
     Explicit two-phase construction. Best for consumers with
     many pre-instantiate wiring steps (fiji-jit-broker fits).
  2. **ExecutionContext.core_global_imports**: extend
     `ExecutionContext` with a `BTreeMap<(String, String),
     GlobalDescriptor>` that `instantiate_module` reads and
     wires internally. Symmetric to `core_imports` for
     function imports.
  3. **Handler closure at import time**: allow a handler
     callback to build Globals lazily. Overkill for the
     dylink use case.

**Recommendation**: Option 2 for parity with
`core_imports` — it's the smallest API surface and matches
the existing shape. The PreparedInstance idea (Option 1) is
better long-term but a bigger design bite.

Deferred to a workload session — fiji-jit-broker migration is
still multi-week away because it also needs `Table<Func>` +
closure Linker primitives (Rank #2 audit gap map).

## Non-goals for this commit

  * Wasmtime v48 impl of `create_global`.
  * `ExecutionContext.core_global_imports`.
  * `Table<Func>::new` for cross-instance funcref forwarding
    (separate Rank #2 primitive).
  * `Linker::func_wrap` closure-typed imports (separate Rank
    #2 primitive).

## Related

  * fijivm `doctrine/forks/wasmos-migration-2026-09-15/rank-2-3-upstream-gaps-2026-09-16.md`
  * Phase 6.13 MemoryView — `phase-6-13-guest-memory-view.md`
  * Phase 6.14 consumer_state — `phase-6-14-consumer-state-carrier.md`
  * ADR-0029 §7 (per-workload primitive derivation)
