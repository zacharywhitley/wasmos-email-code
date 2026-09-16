# Phase 6.19 — Cross-instance funcref forwarding

**Date opened**: 2026-09-16
**Workload**: fiji-jit-broker's dylink `resolve_gots` +
element-segment resolution — populating a shared function
table's slots with exported funcrefs from peer/guest
instances after instantiation. Rank #2 gap 4/4 in the fijivm
audit.
**Status**: API surface stub. Wire-up deferred until
Phase 6.18 Shape A + fiji-jit-broker migration surface it as
a concrete workload.

## Motivating workload

In `crates/fiji-jit-broker/src/jit_guest_loader.rs`, after
libc+guest both instantiate against a shared function table,
the loader walks each instance's `dylink.0` element segments
and populates the shared table:

```rust
// Peer's element segment: "table_base + i" → peer.get_func("f").as_ref()
for (func_idx, position) in element_positions(peer_bytes) {
    let f = peer_instance.get_func(&mut store, exported_name(func_idx))?;
    shared_table.set(&mut store, table_base + position,
        wasmtime::Ref::Func(Some(f)))?;
}
```

The primitive to abstract:
  * **Source**: `ModuleInstance` exported func by name.
  * **Destination**: `ModuleInstance`'s exported table slot.
  * Both instances share the same Store; the `Ref::Func` needs
    to live in the same Store as the table.

## Proposed API

```rust
impl Runtime {
    /// Install a source instance's exported function into
    /// a slot of a dest instance's exported table.
    async fn install_funcref_into_table(
        &self,
        dest_instance: &mut ModuleInstance,
        dest_table_name: &str,
        slot: u32,
        source_instance: &ModuleInstance,
        source_export_name: &str,
    ) -> RuntimeResult<()>;
}
```

**Constraints**:
  * Both instances MUST come from the same Runtime.
  * Both instances MUST live in the same Store (adapter-
    verifiable via Any-downcast). A source instance in a
    different Store surfaces as `RuntimeError::msg` — the
    Store-lifetime rule is a wasmtime hard requirement.
  * `slot` MUST be < `dest_table.size()`; out-of-bounds
    surfaces as an error, not a panic.

## Adapter impl sketch (wasmtime v48)

```rust
async fn install_funcref_into_table(
    &self, dest, dest_table_name, slot, source, source_export_name,
) -> RuntimeResult<()> {
    let dest = dest.as_any().downcast_ref::<WasmtimeModuleInstance>()?;
    let source = source.as_any().downcast_ref::<WasmtimeModuleInstance>()?;
    // Same-store gate: dest.store and source.store must be
    // the same allocation. In wasmtime this means the two
    // WasmtimeModuleInstance handles have to have been co-
    // constructed via a shared-Store instantiate path — which
    // wasmos-v48 doesn't yet expose. Whole story blocked on
    // "multi-instance shared-Store" primitive.
    let f = source.instance.get_func(&mut source.store, source_export_name)?;
    let table = dest.instance.get_table(&mut dest.store, dest_table_name)?;
    table.set(&mut dest.store, slot as u64, Ref::Func(Some(f)))?;
    Ok(())
}
```

## Blocking dependency: multi-instance shared-Store

Today `Runtime::instantiate_module` creates a fresh Store per
instance. Fiji-jit-broker needs BOTH libc peer + fiji-jit-
guest to share ONE store so cross-instance funcref forwarding
works. That's a distinct primitive — call it Phase 6.20 —
which the fiji-jit-broker migration also depends on.

Sequencing:
  1. **Phase 6.18 Shape A** (LANDED) — Global/Table imports via
     ExecutionContext maps.
  2. **Phase 6.20 (deferred)** — multi-instance shared-Store
     primitive. Shape TBD; likely a `Runtime::multi_instantiate`
     that takes a Vec of module+context pairs and instantiates
     them all in one shared internal Store.
  3. **Phase 6.19 (this stub)** — cross-instance funcref
     forwarding. Consumed by fiji-jit-broker's `resolve_gots`
     pass once 6.20 lands.

## Non-goals

  * Wasmtime v48 impl of `install_funcref_into_table` (blocked
    on 6.20).
  * The multi-instance shared-Store primitive itself (deferred
    to a separate design pass).
  * Externref forwarding — no consuming workload today.

## Related

  * fijivm `doctrine/forks/wasmos-migration-2026-09-15/rank-2-3-upstream-gaps-2026-09-16.md`
  * Phase 6.16 Global — `phase-6-16-global-primitive.md`
  * Phase 6.17 Table — `phase-6-17-table-primitive.md`
  * Phase 6.18 PreparedInstance / ExecutionContext maps — `phase-6-18-prepared-instance.md`
  * ADR-0029 §7 (per-workload primitive derivation)
