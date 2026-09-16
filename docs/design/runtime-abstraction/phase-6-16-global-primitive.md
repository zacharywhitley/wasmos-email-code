# Phase 6.16 — Global descriptor for Shape A imports

**Date opened**: 2026-09-16
**Date revised**: 2026-09-16 (security posture)
**Status**: LANDED as `GlobalDescriptor` (data type only).
`Runtime::create_global` method **RETRACTED** per
`security-posture.md`.

## Original proposal (retracted)

Earlier drafts of this phase proposed
`Runtime::create_global(&self, GlobalDescriptor)
-> RuntimeResult<Global>` returning an opaque `Global`
handle. Both the method and the opaque handle type
(`Global` + `GlobalImpl` trait) were retracted.

## Why retracted

Per `security-posture.md`:

The opaque `Global` handle was `Arc`-backed and outlived
any specific store borrow. That moves capability enforcement
from the type system (where wasmtime's `&mut Store` borrow
enforces mutation permission) into an opaque wrapper. A
consumer holding a `Global` handle could pass it around, hold
it across `.await` points, and in principle try to install it
into instances it doesn't own.

Wasmtime's `wasmtime::Global::new(&mut store, ...)` returns a
`Global` value tied to that store's lifetime — subsequent
mutations require the same `&mut store` borrow. Our opaque
Arc-backed handle lost that binding.

## What landed

Only the `GlobalDescriptor` data type:

```rust
pub struct GlobalDescriptor {
    pub initial: CoreValue,   // I32 / I64 / F32 / F64
    pub mutable: bool,
}
```

Consumers populate this in
`ExecutionContext.core_global_imports` (Phase 6.18 Shape A).
The adapter creates the concrete `wasmtime::Global` inside
its own store at instantiate time and wires it as a named
import on the linker. The handle never leaves the adapter
boundary; capability enforcement stays with the adapter's
`&mut Store` borrow.

## Retracted capability

`wasmos:global` capability constant removed from
`well_known` (nothing to gate now that `create_global` is
gone).

## Related

  * `security-posture.md` — the doctrine that drove the retraction.
  * `phase-6-17-table-primitive.md` — sibling retraction, same treatment.
  * `phase-6-18-prepared-instance.md` — retracted; only the
    Shape A ExecutionContext-maps landing survives.
