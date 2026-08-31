# Girder → wasmos runtime abstraction: migration guide

**Status: wasmos-side primitives complete as of Phase 6.5.c
(2026-08-29).** All wasmtime patterns girder-runtime uses today have
a corresponding wasmos primitive; the migration is now purely
consumer-side code changes on girder's schedule.

This doc is the playbook: for every wasmtime API girder uses today,
here is the wasmos primitive that replaces it, plus a code snippet
showing the mapping.

Related:
- ADR-0029 — the runtime-abstraction design
- `state-of-the-abstraction.md` — current landing map
- `phase-4-6-girder-continuity-migration.md` — girder-side scoping
- `inventory-girder.md` — Phase 0 girder-wasmtime coupling map

## Why wasmos, not wasmtime directly

Girder's TVM path today has hard `wasmtime::` types in ~40 sites
across `girder-runtime`. That means every wasmtime version bump —
patch or major — is a girder-repo edit. Migrating girder to
`wasmos-runtime-api` moves that coupling into the wasmos adapter
crates (v48 today, edge tracking upstream), and girder just calls
the trait.

The Phase 6.5.x work landed the last three primitives girder needs
so this migration is actually possible without giving anything up.

## Primitive mapping

### Engine construction

```rust
// Before — wasmtime direct
let mut cfg = wasmtime::Config::new();
cfg.wasm_component_model(true);
cfg.wasm_threads(true);
cfg.shared_memory(true);
cfg.async_support(true);
let engine = wasmtime::Engine::new(&cfg)?;

// After — wasmos
use wasmos_runtime_api::{RuntimeCapabilities, RuntimeConfig};
use wasmos_runtime_api::capability::well_known::{
    WASM_COMPONENT_MODEL, WASM_THREADS, WASMOS_SHARED_MEMORY, WASMOS_ASYNC,
};
use wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime;

let required = RuntimeCapabilities::from_iter([
    WASM_COMPONENT_MODEL,
    WASM_THREADS,
    WASMOS_SHARED_MEMORY,
    WASMOS_ASYNC,
]);
let runtime = WasmtimeV48Runtime::new(RuntimeConfig {
    required_capabilities: Some(required),
    ..Default::default()
})?;
```

Girder gets a portable failure signal: if a future adapter drops one
of the required capabilities, construction fails with
`RuntimeError::CapabilityUnavailable` naming what's missing.

### Core-module compilation

```rust
// Before
let module = wasmtime::Module::from_binary(&engine, &bytes)?;

// After
use wasmos_runtime_api::{Runtime, component::ComponentSource};

let module = runtime.compile_module(
    ComponentSource::Bytes {
        bytes: bytes.into(),
        name: Some("tvm-guest".into()),
    },
    Default::default(),
).await?;
```

Returns a `CompiledModule` — opaque handle. Girder passes it to
`instantiate_module` next; the underlying `wasmtime::Module` never
appears in girder code.

### Shared-memory region (girder's TVM data area)

```rust
// Before
let ty = wasmtime::MemoryType::shared(1, 1);
let mem = wasmtime::SharedMemory::new(&engine, ty)?;

// After
use wasmos_runtime_api::shared_memory::SharedMemoryDescriptor;

let mem = runtime
    .create_shared_memory(SharedMemoryDescriptor::new(1, 1))
    .await?;
```

Girder still holds ONE `SharedMemory` handle per TVM region and
hands N guest instances a `clone_handle()` of it — the sharing
semantics carry through unchanged.

### Host byte access to the shared region

```rust
// Before — wasmtime SharedMemory::data()
let data = shared_mem.data();
unsafe {
    // read/write raw &[UnsafeCell<u8>]
    let byte = *data[offset].get();
}

// After — wasmos SharedMemory::read / ::write
let bytes: Vec<u8> = mem.read(offset, len)?;    // bounds-checked
mem.write(offset, &new_bytes)?;                 // bounds-checked
```

Same torn-snapshot semantics as the underlying wasm-threads memory
model — consistency for multi-byte reads is the caller's
responsibility (guest-side atomic ops, lock word in the region, or
serialisation with guest execution).

### Instantiate a core module with a shared memory import

```rust
// Before
let mut linker = wasmtime::Linker::new(&engine);
linker.define(&mut store, "env", "mem", shared_mem.clone())?;
let instance = linker.instantiate(&mut store, &module)?;

// After
use wasmos_runtime_api::ExecutionContext;

let host_view = mem.clone_handle();     // keep for post-instantiate reads
let ctx = ExecutionContext::new()
    .with_shared_memory_import("env", "mem", mem);
let mut instance = runtime.instantiate_module(&module, ctx).await?;
// host_view remains valid — it points at the same allocation
```

Two-handle pattern: one clone-handle goes into `ExecutionContext`
(gets installed on the linker), the caller keeps another for
post-instantiate byte access. Both point at the same allocation via
the underlying Arc.

### Instantiate a core module with a host-fn import

```rust
// Before
linker.func_wrap("env", "notify", |offset: i32, len: i32| {
    // handle it
})?;

// After
use std::sync::Arc;
use async_trait::async_trait;
use wasmos_runtime_api::{
    CoreImportFn, CoreImports, CoreValue, RuntimeError, RuntimeResult,
};

struct NotifyHandler { /* whatever state */ }

#[async_trait]
impl CoreImportFn for NotifyHandler {
    async fn call(
        &self,
        _ctx: &mut CoreImportContext<'_>,
        args: Vec<CoreValue>,
    ) -> RuntimeResult<Vec<CoreValue>> {
        // Phase 6.13 added the ctx arg. Handlers that don't need
        // guest-memory access (typical for the girder shape —
        // memory comes in via SharedMemoryImports) take `_ctx`.
        // Handlers wanting the guest-exports-memory pattern
        // (tvm-wasm-style) reach in via
        // ctx.guest_memory_read / guest_memory_write.
        match args.as_slice() {
            [CoreValue::I32(offset), CoreValue::I32(len)] => {
                // handle it
                Ok(vec![])
            }
            other => Err(RuntimeError::msg(format!(
                "notify: expected [I32(_), I32(_)], got {other:?}"
            ))),
        }
    }
}

let ctx = ExecutionContext::new()
    .with_core_imports(
        CoreImports::new().register("env", "notify", Arc::new(NotifyHandler { /* … */ })),
    );
```

Async by default so the handler can await downstream I/O. The
adapter installs each registration via `linker.func_new_async` under
the hood; the surface is
runtime-independent — a future WAMR adapter would install the same
handler via WAMR's native fn-import path.

### Call a guest-exported fn (girder's TVM job dispatch)

```rust
// Before — wasmtime TypedFunc
let process = instance.get_typed_func::<(i32,), i32>(&mut store, "process")?;
let result = process.call(&mut store, (21,))?;

// After — ModuleInstance::call_function
let out = instance
    .call_function("process", &[CoreValue::I32(21)])
    .await?;
assert_eq!(out, vec![CoreValue::I32(42)]);
```

The direct-call primitive keeps girder's TypedFunc semantics without
girder having to name a wasmtime type. Signature validation happens
at the call: an arity or type mismatch surfaces as
`RuntimeError::Instantiation` (from wasmtime) or
`RuntimeError::msg` (from the adapter's own upfront check).

## Runnable examples

Both adapters ship an executable form of the composite pattern
below — same source in both, so a consumer validates against LTS
and edge in one recipe:

```
just girder-shape-example
```

Or per-adapter:

```
cargo run -p wasmos-runtime-wasmtime-v48   --example girder_shape
cargo run -p wasmos-runtime-wasmtime-edge  --example girder_shape
```

Sources at
`runtime/wasmtime/v48/examples/girder_shape.rs` +
`runtime/wasmtime/edge/examples/girder_shape.rs` — kept byte-for-byte
identical so an edge-side regression is immediate.

## Composite pattern — the full girder shape

The three imports (shared memory + host fn) plus the TypedFunc call
compose exactly as they do in wasmtime. Wasmos's own conformance
suite exercises this composition end-to-end via
`shared_memory.girder_shape_composite_end_to_end`
(Phase 6.5.c — `runtime/conformance/src/checks/shared_memory.rs`),
so a regression in ANY of the three primitives — or their
interaction — would fail wasmos CI before girder felt any pain.

```rust
// Full girder-shape composite, wasmos version:
let mem = runtime.create_shared_memory(SharedMemoryDescriptor::new(1, 1)).await?;
let host_view = mem.clone_handle();

let ctx = ExecutionContext::new()
    .with_shared_memory_import("env", "mem", mem)
    .with_core_imports(
        CoreImports::new()
            .register("env", "notify", Arc::new(NotifyHandler { /* … */ })),
    );

let mut instance = runtime.instantiate_module(&module, ctx).await?;
let out = instance
    .call_function("process", &[CoreValue::I32(21)])
    .await?;

// out == [CoreValue::I32(42)]
// host_view.read(0, 1) == vec![21]  (guest wrote a byte)
// NotifyHandler saw one call with (0, 1)
```

## What girder must migrate

Per `inventory-girder.md` the wasmtime coupling points are (roughly):

1. **`GirderEngine`** — the wasmtime `Engine` wrapper. Replace the
   internal `wasmtime::Engine` with a boxed `dyn Runtime`.
2. **`SharedRegion`** — the wasmtime `SharedMemory` wrapper.
   Replace with a `wasmos_runtime_api::SharedMemory` handle.
3. **TVM guest instance struct** — replace `wasmtime::Store<T>` +
   `wasmtime::Instance` with `wasmos_runtime_api::ModuleInstance`.
4. **Job dispatch call sites** — swap `TypedFunc::call` for
   `ModuleInstance::call_function` with `CoreValue` marshalling.
5. **Host imports** — port each `linker.func_wrap` call to a
   `CoreImportFn` impl + `CoreImports::register`.
6. **Engine config** — replace `wasmtime::Config::*` calls with
   `RuntimeConfig` + capability declarations.

All six categories have direct wasmos replacements per the mapping
above. No wasmos-side gaps remain.

## Async caveat

Wasmos is async-first: `Runtime::compile_module`,
`Runtime::instantiate_module`, `ModuleInstance::call_function`, and
`Runtime::create_shared_memory` are all `async`. Girder's current
wasmtime path is sync (`wasmtime::Store` without `.async_`); the
migration involves lifting call sites into an async context. If a
sync-only wasmos adapter ever lands (Phase 8+) it would preserve the
same trait surface and the migration wouldn't need to be undone.

## Version dimensions

Post-migration, girder declares three independent version
dimensions per ADR §11:

1. **`wasmos-runtime-api`** — the trait contract (`1` today).
   Rarely changes.
2. **`implementation_version`** on the runtime metadata — the
   underlying wasmtime version. Girder should not read this except
   for diagnostics.
3. **`RuntimeCapabilities`** — what the runtime provides. Girder
   guards on this at construction time (see `required_capabilities`
   above), not at call sites.

## Conformance coverage

The girder-shape composite check
(`shared_memory.girder_shape_composite_end_to_end`) is part of the
conformance suite that runs on every wasmos PR. If any of the six
migration categories above breaks — including subtle regressions
where individual primitives work but their composition doesn't —
wasmos CI fails, not girder's.

## Not yet exercised

- **Wasmtime version bumps.** The abstraction is designed so a
  version bump inside `wasmos-runtime-wasmtime-v48` (48.0.1 →
  48.0.2 → …) is invisible to girder. First bump will be the
  smoke test.
- **Adapter swap** (v48 → edge). Once girder migrates, testing
  against edge is a `wasmos-runtime-select` feature flip. No
  girder-code edit.
- **Non-wasmtime adapter.** A future WAMR adapter would test the
  abstraction end-to-end against a genuinely different runtime.
  Girder gets that validation for free.
