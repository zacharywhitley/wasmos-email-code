# Migration guide — `hosts/rust-cm` → `hosts/wasmos-cm`

The `hosts/rust-cm` crate uses `wasmtime::component::bindgen!` to
generate `Host*` traits a consumer implements. This crate replaces
the bindgen! generation with plain async-traits over
runtime-independent wasmos types.

Consumers migrate crate-by-crate on their own schedule; the two
crates coexist during transition — see [Coexistence](#coexistence).

## When to migrate

Migrate when either applies:

- You want to run wasm-cm components on a wasmos runtime other than
  wasmtime v48 — WAMR, browser JSPI, a future edge-only runtime.
  `hosts/rust-cm`'s bindgen! bake-in makes wasmtime the only
  supported host runtime today.
- You want to reduce compile-time coupling — wasmos types keep the
  host trait signatures clean of `wasmtime::ResourceTable`,
  `wasmtime::component::Resource<_>` wrappers, and `wasmtime::Result`.

There's no correctness win. `hosts/rust-cm` is the reference host
and continues to be maintained — the wasmtime-native path stays
first-class in the ADR-014 provider taxonomy. Migration is an
optionality choice, not a correctness fix.

## What changes on the consumer side

### 1. Trait names + method signatures

The bindgen!-generated `Host` trait for `wasmcm:host/component-runtime`
becomes [`ComponentRuntimeHost`]. The bindgen!-generated `Host`
trait for `wasmcm:host/core-engine` becomes [`CoreEngineHost`]. All
methods are async (via `#[async_trait]`); every method returns
either `Result<T, WasmcmError>` or `T` directly (never
`wasmtime::Result<T>`).

### 2. Type substitutions

| bindgen! type | wasmos-cm equivalent |
|---|---|
| `wasmtime::component::Resource<Component>` | `wasmos_runtime_api::Resource<Component>` |
| `wasmtime::component::ResourceTable` | (implicit — the wasmos runtime owns it) |
| `wasmtime::Result<T>` | `Result<T, WasmcmError>` |
| generated `Value` enum | `WasmcmValue` |
| generated `Capability` struct | `Capability` (same shape, different crate) |
| generated `CoreValue` enum | `CoreValue` |
| generated `TrapCode` enum | `TrapCode` |
| … | (see [README.md](README.md) for full table) |

### 3. Linker registration

```rust
// Before (hosts/rust-cm)
let mut linker: wasmtime::component::Linker<MyState> = /* ... */;
wasmcm_host_rust::add_to_linker(&mut linker)?;
// ... where `MyState: CoreEngineView + ComponentRuntimeHost + ...`

// After (hosts/wasmos-cm)
let mut imports = wasmos_runtime_api::HostImports::new();
let host = Arc::new(MyHost);
wasmcm_cmhost_wasmos::add_component_runtime_to_wasmos_imports(&mut imports, host.clone());
wasmcm_cmhost_wasmos::add_core_engine_to_wasmos_imports(&mut imports, host);
// Hand `imports` to a wasmos runtime — wasmtime v48, WAMR, browser.
```

`MyHost` in the "after" example implements both
`ComponentRuntimeHost` and `CoreEngineHost` (or you can split them
across two structs and register independently).

### 4. `HostCallContext` — where store-state lives

The bindgen!-generated traits get a `&mut Store<MyState>` implicitly
via the trait's `self`. wasmos-cm's async-traits don't; consumer
state lives inside your `Arc<MyHost>`. The wasmos runtime hands your
host methods a `HostCallContext` for resource-table access
(`ctx.new_typed_resource::<T>(rep)`, `ctx.typed_resource_rep::<T>(&v)`),
but the auto-classifier for `Resource<T>` args + returns hides the
ctx from your trait methods — you receive the typed handle directly
via `handle.handle() -> u32` and look up your own state.

## What stays the same

- WIT source. Both crates target the same `wasmcm:host/*` WIT; the
  generated wire format is what makes them interchangeable at the
  interface level.
- Resource semantics. `Resource<T>` in both is an opaque owned
  handle over an adapter-managed rep; the `handle() -> u32`
  extractor works the same way.
- Component-Model semantics. Neither crate re-interprets
  compile/instantiate/invoke — they're pass-throughs to whatever
  runtime the consumer wired.

## Coexistence

The two crates can coexist in the same workspace. `hosts/rust-cm`
stays required if:

- You have consumers still on the bindgen! trait shapes.
- You use `hosts/wasmtime-native` — the reference wasmtime-only
  provider path — for a fallback lane.

If you're moving a single consumer, you don't need to switch every
consumer; the ADR-014 provider taxonomy already supports parallel
providers.

## Modeling-gap workarounds

The three [known modeling limitations](README.md#known-modeling-limitations)
require consumer-side workarounds when migrating a consumer that
exercises those specific WIT shapes:

- **Resource inside variant payload** — `CoreValue::Funcref` and
  `ExternBinding::{Memory,Table,Global}` today carry opaque `u32`
  handle-id proxies instead of `Resource<T>`. Consumers translate
  between the u32 rep and their own function / memory / table /
  global registries at call boundaries. Not needed for consumers
  that don't use function-import bindings.
- **WIT tuples as records** — `V128Payload`, `ImportDescriptor`,
  `ExportDescriptor` carry named fields where the bindgen! shapes
  are tuples. Field-access is the migration difference (`.hi` /
  `.key` vs `.0`).

Neither workaround affects the CM-level semantics of the migrated
consumer; both surface at differential-oracle testing (Phase 6.8.c)
between the two providers.

## Testing after migration

Run the wasmos-cm test suite against your host impl by using it
directly with a wasmos runtime instead of wasmtime's Linker:

```rust
#[tokio::test]
async fn my_host_smoke() {
    let host = Arc::new(MyHost::new());
    let mut imports = HostImports::new();
    add_component_runtime_to_wasmos_imports(&mut imports, host.clone());
    add_core_engine_to_wasmos_imports(&mut imports, host);
    // ... then compile + instantiate + invoke a real component via
    //     wasmos_runtime_wasmtime_v48 (or wamr, or browser).
}
```

## Follow-up work

- **`WitBridgeCtx` trait** (planned) — will close the
  resource-inside-variant modeling gap by giving `WitBridge` impls
  access to `HostCallContext` during `to_value` / `from_value`.
  Wire-compatibility with bindgen!-hosted core-engine follows.
- **Differential-oracle testing** (Phase 6.8.c) — parallel wasmos-
  backed oracle in `tests/differential` cross-checks
  wasmos-backed against wasmtime-native + wasmcm-portable.
- **CI integration** (Phase 6.8.d) — differential green across all
  three providers.

## Getting help

The `hosts/wasmos-cm` crate is small (~2500 lines) and its tests
(`tests/e2e.rs`, `tests/e2e_core_engine.rs`) exercise every
supported shape. When migrating a consumer, walk the test file for
the closest existing shape and copy the pattern.
