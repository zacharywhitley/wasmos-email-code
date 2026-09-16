# Phase 6.18 — PreparedInstance builder (design + API sketch)

**Date opened**: 2026-09-16
**Workload**: activates Phase 6.16 Global + Phase 6.17 Table +
extends `core_imports` shape for wiring host-provided values
(memories, globals, tables) as instance imports before
instantiation. Corresponds to Rank #2 gap 3/4 in the fijivm-side
migration audit (linker-install shape).
**Status**: DESIGN + minimal API surface stub. Actual builder
wire-up deferred to a workload session.

## Motivating workloads

Three wasmos primitives currently stubbed
(`CapabilityUnavailable` on every adapter) share the same
"needs a linker-install phase" wire-up gate:

  1. **Phase 6.16 Global** — dylink `__memory_base`,
     `__table_base`, `__stack_pointer` etc. installed as
     imports on the guest instance.
  2. **Phase 6.17 Table** — shared function table installed
     as an import on both libc peer + guest.
  3. **Host-allocated memory imports** — already partially
     covered by `WASMOS_SHARED_MEMORY_IMPORTS` (Phase 6.11 S4)
     via `SharedMemoryImports` on `ExecutionContext`, but not
     unified with the general "add named import" shape.
  4. **Closure-typed func imports** (fiji-jit-broker uses ~54
     `linker.func_wrap` sites) — currently modelled via
     `ExecutionContext.core_imports` map for wasmos-native
     callers, but limited to the `CoreImportFn` shape.

All four collide on the same design question: how does the
consumer describe the imports BEFORE the instance is
instantiated, when the target Store hasn't been created yet?

## Two shapes considered

### Shape A — extend ExecutionContext maps

Symmetric with existing `core_imports`:

```rust
pub struct ExecutionContext {
    // ... existing fields
    pub core_global_imports: BTreeMap<(String, String), GlobalDescriptor>,
    pub core_table_imports: BTreeMap<(String, String), TableDescriptor>,
    pub core_memory_imports: BTreeMap<(String, String), MemoryImportSpec>,
}
```

`instantiate_module` walks each map, creates the concrete
Global/Table/Memory in its fresh internal Store, and wires
each as a named import on the linker before instantiation.

**Pros**: minimal API surface change. Symmetric with existing
`core_imports`. Consumers already know how to populate the
context.

**Cons**: consumer can't inspect the module before deciding
what to import. No way to compose imports from multiple
sources (e.g., "give me all default dylink globals, then let
me add per-symbol GOT placeholders"). All-or-nothing at
`instantiate` time.

### Shape B — explicit builder

```rust
pub struct PreparedInstance<'a> {
    inner: Box<dyn PreparedInstanceImpl + 'a>,
}

impl PreparedInstance<'_> {
    pub fn add_global_import(&mut self, module: &str, name: &str, desc: GlobalDescriptor) -> RuntimeResult<()>;
    pub fn add_table_import(&mut self, module: &str, name: &str, desc: TableDescriptor) -> RuntimeResult<()>;
    pub fn add_memory_import(&mut self, module: &str, name: &str, spec: MemoryImportSpec) -> RuntimeResult<()>;
    pub fn add_core_import(&mut self, module: &str, name: &str, handler: Arc<dyn CoreImportFn>) -> RuntimeResult<()>;
    pub async fn instantiate(self, context: ExecutionContext) -> RuntimeResult<ModuleInstance>;
}

impl Runtime {
    pub async fn prepare(&self, module: &CompiledModule) -> RuntimeResult<PreparedInstance<'_>>;
}
```

**Pros**: consumer can walk the module's imports first (via
`CompiledModule::imports()` — TBD API) and decide dynamically
which host-provided values to install. Composable across
multiple wiring passes. Aligns with wasmtime's own
`Linker`+`Instance::new_async` two-step shape.

**Cons**: bigger API surface. `PreparedInstance` needs a
'a lifetime (or Arc-wrapped internals) since the underlying
wasmtime Store is created eagerly. Requires runtime to hold
a partial state.

## Recommendation

**Shape A** for the initial primitive (`ExecutionContext`
maps). It's the smallest API change consistent with the
existing `core_imports` pattern; consumers migrating fiji-
jit-broker's dylink wiring can populate the map at
instantiate time without needing to inspect the module
first (dylink metadata parsing already happens outside
wasmos).

**Shape B** lands as Phase 6.19 IF a workload actually needs
dynamic composition. Fiji-jit-broker doesn't — its wiring is
deterministic per-module.

## API surface stub landed this commit

To reserve the design space + validate the shape, the API
stub lands as a `PreparedInstance` type BUT with an
`unimplemented` body — consumers accessing it get an early
signal that the primitive isn't wired yet.

Concretely:
  * `wasmos_runtime_api::PreparedInstance` opaque handle.
  * `Runtime::prepare(&self, &CompiledModule)
    -> RuntimeResult<PreparedInstance>` default returns
    `CapabilityUnavailable(wasmos:prepared-instance)`.
  * Capability `wasmos:prepared-instance`.
  * Adapters don't implement; the `Shape A` map path is the
    intended landing surface when a workload consumes it.

## Non-goals

  * Wasmtime v48 impl.
  * Actual `add_global_import` / `add_table_import` bodies.
  * `MemoryImportSpec` — the shape that consolidates
    SharedMemoryImports with general memory-import shape.
    That's a follow-up primitive.
  * Cross-instance funcref forwarding (Rank #2 gap 4/4).

## Related

  * fijivm `doctrine/forks/wasmos-migration-2026-09-15/rank-2-3-upstream-gaps-2026-09-16.md`
  * Phase 6.16 Global — `phase-6-16-global-primitive.md`
  * Phase 6.17 Table — `phase-6-17-table-primitive.md`
  * ADR-0029 §9 (host-import registration TODO)
