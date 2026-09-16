# Phase 6.14 — Consumer state carrier on `ModuleInstance`

**Date landed**: 2026-09-16
**Workload**: fiji-substrate → wasmos-runtime-api migration,
Rank #1 internals (openjdk-core's `Store<VmState>` custom
state). Complements Phase 6.13 (MemoryView).
**Status**: LANDED (api trait + v48 impl + smoke tests).

## Motivating workload

openjdk-core's `WasmVm` today holds `wasmtime::Store<VmState>`
where `VmState` is a Fiji-owned struct with dozens of custom
fields: `call_gate`, `indirection_map`, `native_telemetry`,
`threading`, GC bookkeeping, etc. Read/write access to those
fields flows through `store.data()` / `store.data_mut()` at
countless call sites in openjdk-core.

For openjdk-core to migrate to wasmos, `ModuleInstance` must
expose an equivalent typed-state slot. Phase 6.13
(`MemoryView`) covers guest linear-memory access — but not
this consumer-owned state, which lives host-side.

## Existing wasmos surface (§7 baseline)

`ExecutionContext::consumer_state` is a
`Option<Box<dyn Any + Send + 'static>>`. Component-model
instantiation moves it into `AdapterHostState`, which the
component's host-callback ctx (`HostCallContext::consumer_state`)
reaches through. Core-module instantiation (`instantiate_module`)
until now did NOT carry `consumer_state` at all — the
`Store::new(&engine, ())` used unit as its host state.

Consumers of `ModuleInstance` had no way to reach a host-side
state slot from outer Rust code (only from within a host
callback via `CoreImportContext::consumer_state`). That's the
gap.

## Landed shape

**API** (`wasmos-runtime-api::ModuleInstance`):

```rust
/// Phase 6.14 — mutable access to the consumer state supplied
/// via ExecutionContext::consumer_state at instantiation.
pub fn consumer_state_mut(
    &mut self,
) -> Option<&mut (dyn Any + Send + 'static)> {
    self.inner.consumer_state_mut()
}
```

**Trait default** (`ModuleInstanceImpl`): returns `None`.
Adapters that carry consumer_state override.

**Wasmtime v48 impl**: stores `Option<Box<dyn Any + Send +
'static>>` as a field on `WasmtimeModuleInstance` (separate
from the `Store<()>` — keeping the store's host-state type
unit avoids rippling the change through the linker generic
signatures + all core-import closures). Populated at
`instantiate_module` from `context.consumer_state.take()`.
Accessed via `self.consumer_state.as_deref_mut()`.

**Capability**: `wasmos:consumer-state`. v48 declares it.

## Non-goals

  * **Cross-thread state sharing**: the state is owned by one
    ModuleInstance; it does NOT survive Drop or moves between
    instances. Consumers who need shared state build their
    own `Arc<Mutex<T>>` and put that in the consumer_state
    slot.
  * **Component-model consolidation**: the component-model
    path already reaches consumer_state through
    `HostCallContext` (existing surface). This new accessor
    is core-module-specific; component instances retire it
    via `AdapterHostState` internally. Whether to unify these
    two paths is a Phase 7+ question — right now they satisfy
    different call-shape needs.
  * **Concurrent-mut borrow with memory_view**: `MemoryView`
    (Phase 6.13) and `consumer_state_mut` both take
    `&mut self` on the instance. A consumer that wants both
    at once needs a combining primitive
    (`with_memory_and_state<T, F, R>`) — deferred until a
    workload asks. openjdk-core's current patterns take one
    or the other; the combining primitive lands only when a
    workload actually needs both simultaneously.

## Fiji-side migration path

openjdk-core `WasmVm` currently:

```rust
pub struct WasmVm {
    pub(crate) store: wasmtime::Store<VmState>,
    // ...
}

impl WasmVm {
    pub fn vm_state(&self) -> &VmState { self.store.data() }
    pub fn vm_state_mut(&mut self) -> &mut VmState { self.store.data_mut() }
}
```

Post-migration (target):

```rust
pub struct WasmVm {
    instance: wasmos_runtime_api::ModuleInstance,  // Fiji-external types only
    // ...
}

impl WasmVm {
    pub fn vm_state_mut(&mut self) -> &mut VmState {
        self.instance
            .consumer_state_mut()
            .expect("VmState always installed at boot")
            .downcast_mut::<VmState>()
            .expect("consumer_state is always VmState")
    }
}
```

The `vm_state` / `vm_state_mut` facade methods on `WasmVm`
already exist — consumers programming through those already
stay wasmtime-type-free at their scope. What changes is the
BACKING: `wasmtime::Store<VmState>` → wasmos
`ModuleInstance::consumer_state`.

That swap requires the outer `WasmVm` to hold a
`ModuleInstance` instead of raw wasmtime types. Which is the
Rank #1 internals migration proper — a multi-week arc,
because every path that today constructs a wasmtime::Store /
Instance / Linker directly (openjdk-core has many) needs to
move to wasmos primitives.

## Sequencing

  1. **LANDED** — API trait + wrapper + v48 impl + smoke
     tests (this commit).
  2. Openjdk-core WasmVm migration to hold a wasmos
     ModuleInstance. Multi-week; unblocked by 6.13 + 6.14
     together.
  3. Optionally: unify component-model + core-module
     consumer_state paths behind a single trait method.
     Deferred to Phase 7+; either path satisfies current
     workloads.

## Related

  * ADR-0029 §7 (per-workload primitive derivation)
  * ADR-0029 §12 (capability model)
  * Phase 6.13 — `docs/design/runtime-abstraction/phase-6-13-guest-memory-view.md`
  * fijivm audit — `doctrine/forks/wasmos-migration-2026-09-15/openjdk-core-interior-audit-2026-09-16.md`
