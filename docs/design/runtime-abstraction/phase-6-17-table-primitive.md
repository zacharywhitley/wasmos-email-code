# Phase 6.17 — Table primitive (design + API surface stub)

**Date opened**: 2026-09-16
**Workload**: fiji-jit-broker's shared function table between
the `libc.so` peer and `fiji_jit_guest.wasm`. Corresponds to
Rank #2 gap 2/4 in the fijivm-side migration audit.
**Status**: API surface + `TableDescriptor` + `Table` +
`TableImpl` LANDED. `Runtime::create_table` returns
`CapabilityUnavailable(wasmos:table)` in all adapters —
linker-install wire-up shared with Phase 6.16 Global.

## Motivating workload

`crates/fiji-jit-broker/src/jit_guest_loader.rs` (fijivm) at
line 730 creates a shared function table for the dylink
peer+guest pair:

```rust
let shared_table = Table::new(
    &mut store,
    TableType::new(wasmtime::RefType::FUNCREF, layout.table_size, None),
    // ...
)?;
```

The table:
  * Element type: `funcref` (guest exported functions).
  * `min_slots`: layout.table_size, sized to cover both dylink
    regions' `table_size` field.
  * `max_slots`: None (unbounded).
  * Installed as an import on both libc + guest instances via
    `linker.define`.

## What's landed (this commit)

**API surface**:
  * `wasmos_runtime_api::TableElementType` (currently only
    `FuncRef` variant).
  * `wasmos_runtime_api::TableDescriptor { element, min_slots,
    max_slots: Option<u32> }`.
  * `wasmos_runtime_api::Table` opaque handle (`Arc<dyn TableImpl>`).
  * `wasmos_runtime_api::TableImpl` adapter-facing trait.
  * `Runtime::create_table(&self, TableDescriptor)
    -> RuntimeResult<Table>` — default returns
    `CapabilityUnavailable(wasmos:table)`.
  * Capability `wasmos:table`.

**Not landed**: `ExternRef` / typed-function-reference variants
(deferred until a workload asks); the linker-install wire-up
(shared design gate with Phase 6.16 Global).

## Shared wire-up problem with Phase 6.16 Global

Same store-lifetime issue as Global — `wasmtime::Table::new`
requires a `&mut store`, and the table must live in the same
store as the ModuleInstance that imports it. The design gate
is identical:

  * **Option A (recommended)**:
    `ExecutionContext.core_table_imports:
    BTreeMap<(String, String), TableDescriptor>` symmetric to
    `core_imports` + a hypothetical
    `core_global_imports` (Phase 6.16). `instantiate_module`
    walks the map and wires each entry as an imported binding
    inside its Store.
  * **Option B**: `Runtime::prepare(module) ->
    PreparedInstance` explicit two-phase builder. Best for
    consumers with many pre-instantiate steps (fiji-jit-broker
    fits — it wires 5 globals + 1 table + a dozen closure
    imports).

**Recommendation**: Option A for parity with existing
`core_imports`. Option B lands separately as Phase 6.18 if
a workload materializes.

## Non-goals for this commit

  * `TableElementType::ExternRef` / `TypedFuncRef`.
  * Wasmtime v48 impl of `create_table`.
  * The linker-install wire-up (shared with Global).
  * Cross-instance funcref forwarding (`Table::set(index,
    funcref)` from a source instance's exported func into a
    destination instance's imported table). Deferred to a
    future primitive.

## Related

  * fijivm `doctrine/forks/wasmos-migration-2026-09-15/rank-2-3-upstream-gaps-2026-09-16.md`
  * Phase 6.16 Global — `phase-6-16-global-primitive.md`
  * Phase 6.13 MemoryView — `phase-6-13-guest-memory-view.md`
  * ADR-0029 §7 (per-workload primitive derivation)
