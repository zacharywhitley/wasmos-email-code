# Phase 6.20 — Multi-instance shared-Store instantiation

**Date opened**: 2026-09-16
**Workload**: unblock Phase 6.19 (`install_funcref_into_table`)
wire-up. fiji-jit-broker's dylink loader needs `libc.so` peer +
`fiji_jit_guest.wasm` in ONE shared store for cross-instance
funcref forwarding.
**Status**: API surface stub. Wire-up deferred until fiji-jit-
broker migration consumes it.

## Motivating workload

`crates/fiji-jit-broker/src/jit_guest_loader.rs` (fijivm)
instantiates two PIC modules against a single wasmtime::Store
so they can share a memory + function table. Sketch:

```rust
let mut store = Store::new(&engine, ());
let shared_mem = SharedMemory::new(...);
let shared_table = Table::new(&mut store, ...);
let libc_linker = Linker::<()>::new(&engine);
// wire globals + shared memory + shared table imports
let libc_instance = libc_linker.instantiate(&mut store, &libc_module)?;
let guest_linker = Linker::<()>::new(&engine);
// wire libc exports as guest imports (SAME store)
let guest_instance = guest_linker.instantiate(&mut store, &guest_module)?;
// Post-instantiate: forward funcrefs between libc + guest
for (idx, pos) in element_positions(libc_bytes) {
    let f = libc_instance.get_func(&mut store, /* name */)?;
    shared_table.set(&mut store, table_base + pos, Ref::Func(Some(f)))?;
}
```

Two structural facts:
  1. Both instances live in the SAME `Store<()>` — wasmtime
     requires it for `Ref::Func` cross-slot install and for
     the two instances to share memory/table imports.
  2. Instance N sometimes imports functions exported by
     instance N-1 (libc's exports become guest's imports).
     The wire-up per-instance depends on the previous
     instance's post-instantiate exports.

Today's `Runtime::instantiate_module` allocates a fresh store
per call. There's no way for two instances to share.

## Proposed API

```rust
pub struct MultiInstantiatePlanItem<'a> {
    pub module: &'a CompiledModule,
    pub context: ExecutionContext,
}

impl Runtime {
    async fn multi_instantiate(
        &self,
        plan: Vec<MultiInstantiatePlanItem<'_>>,
    ) -> RuntimeResult<Vec<ModuleInstance>>;
}
```

Behaviour:
  1. Adapter creates ONE shared internal `Store<()>` up front.
  2. For each plan item in order:
     * Merge context.limits with runtime defaults, apply to
       the shared store (fuel/deadline are cumulative across
       instances since they share the store — noted in
       docs).
     * Wire `context.core_global_imports` /
       `core_table_imports` / `core_imports` /
       `shared_memory_imports` on a per-item linker.
     * Instantiate against the linker + shared store.
     * Register the resulting instance's exports (funcs,
       memories, tables) into an adapter-internal name→Extern
       registry keyed by instance index or by
       `context.name`. Later plan items can import from
       earlier via `core_imports` sourced from that registry
       (a follow-up primitive, see Non-goals).
  3. Return a `Vec<ModuleInstance>` in the same order as the
     plan.

## Interaction with existing primitives

  * **Phase 6.19 funcref-forward**: gated on this. Once
    landed, `install_funcref_into_table(dest, table_name,
    slot, source, export_name)` can downcast both instances
    to their concrete adapter type and see the same store —
    the `Ref::Func(Some(src.get_func(...)))` call becomes
    legal.
  * **Phase 6.18 Shape A imports**: extends per-item. Each
    plan item's context carries its own imports; they're
    wired only on that item's linker.
  * **Consumer state**: each instance still has its own
    `consumer_state` slot (Phase 6.14). The shared store is
    an implementation detail — outer-Rust consumer state stays
    per-instance.

## Wasmtime v48 impl sketch

```rust
async fn multi_instantiate(&self, plan) -> RuntimeResult<Vec<ModuleInstance>> {
    let mut store = Store::new(&self.engine, ());
    // Apply cumulative limits from the first item's ExecutionLimits.
    // (Design note: no clean way to merge N stores' limits — pick
    // the first as authoritative or fold the max/min. TBD by
    // workload.)
    let mut out = Vec::with_capacity(plan.len());
    let mut prior_exports: HashMap<String, wasmtime::Extern> = HashMap::new();
    for item in plan {
        let module = downcast::<WasmtimeCompiledModule>(item.module)?;
        let mut linker = Linker::<()>::new(&self.engine);
        // wire item.context.core_global_imports (creates Global in `store`)
        // wire item.context.core_table_imports (Table in `store`)
        // wire item.context.core_imports (func_new_async on linker)
        // wire prior_exports as imports (a future primitive; see below)
        let instance = linker.instantiate_async(&mut store, &module.inner).await?;
        // Add every export to prior_exports for later items.
        for exp in instance.exports(&mut store) {
            prior_exports.insert(exp.name().to_string(), exp.into_extern());
        }
        out.push(ModuleInstance::from_impl(Box::new(WasmtimeModuleInstance {
            /* one-store-shared instance handle */
        })));
    }
    Ok(out)
}
```

**Complication**: `WasmtimeModuleInstance` today owns its
Store. In a shared-store world, instances need to borrow
against a shared Store. Two options:
  * **A**: Wrap the shared store in `Arc<Mutex<Store<()>>>`.
    Each ModuleInstance holds an Arc; operations lock. Adds
    contention overhead + mutex-poisoning failure mode.
  * **B**: Move the shared Store into a new
    `SharedStoreInstance` wrapper type that owns the Store
    and holds a `Vec<wasmtime::Instance>`. The
    `ModuleInstance`s returned by `multi_instantiate` are
    thin handles into this wrapper. Cleaner ownership but
    requires a new opaque type on the API surface.

Recommendation: **B**. It's the same shape as wasmtime's own
`Store` + multiple `Instance` model; consumers get a natural
Rust API with no locks.

Deferred to fiji-jit-broker's migration session when the
shape solidifies against real code.

## Non-goals

  * Wasmtime v48 impl (deferred to consuming workload).
  * Inter-instance import wiring (item N imports item N-1's
    exports). Design doc calls out `prior_exports` above but
    the API surface doesn't reserve it — that's a follow-up
    primitive (Phase 6.21?) that composes with this one.
  * Cross-Runtime multi-instantiate. All plan items must
    come from the same Runtime; that's a wasmtime rule.

## Related

  * Phase 6.19 funcref-forward — `phase-6-19-table-funcref-forward.md`
  * Phase 6.18 PreparedInstance / Shape A — `phase-6-18-prepared-instance.md`
  * fijivm `doctrine/forks/wasmos-migration-2026-09-15/rank-2-3-upstream-gaps-2026-09-16.md`
  * ADR-0029 §7 (per-workload primitive derivation)
