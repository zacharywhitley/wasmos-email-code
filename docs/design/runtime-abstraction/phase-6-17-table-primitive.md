# Phase 6.17 — Table descriptor for Shape A imports

**Date opened**: 2026-09-16
**Date revised**: 2026-09-16 (security posture)
**Status**: LANDED as `TableDescriptor` + `TableElementType`
(data types only). `Runtime::create_table` method
**RETRACTED** per `security-posture.md`.

## Original proposal (retracted)

Earlier drafts proposed `Runtime::create_table(&self,
TableDescriptor) -> RuntimeResult<Table>` returning an
opaque `Table` handle. Both the method and the opaque handle
type (`Table` + `TableImpl` trait) were retracted.

## Why retracted

Same reasoning as Phase 6.16 — see `phase-6-16-global-primitive.md`.
The opaque `Table` handle was Arc-backed and outlived store
borrows; that moves capability enforcement from wasmtime's
`&mut Store` borrow discipline into an opaque wrapper.

## What landed

Only the data types:

```rust
pub enum TableElementType {
    FuncRef,   // ExternRef / TypedFuncRef land with a workload
}

pub struct TableDescriptor {
    pub element: TableElementType,
    pub min_slots: u32,
    pub max_slots: Option<u32>,
}
```

Consumed by `ExecutionContext.core_table_imports` (Phase 6.18
Shape A). The adapter creates the concrete `wasmtime::Table`
inside its own store at instantiate time and wires it as a
named import; handle never leaves the adapter boundary.

## Retracted capability

`wasmos:table` capability constant removed from
`well_known`.

## Related

  * `security-posture.md`
  * `phase-6-16-global-primitive.md` — sibling.
  * `phase-6-18-prepared-instance.md` — retracted; only the
    Shape A ExecutionContext-maps landing survives.
