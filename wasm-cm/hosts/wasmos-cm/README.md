# wasmcm-cmhost-wasmos

Runtime-independent CM host bindings for wasmos consumers.

**ADR-014** third provider entry, **ADR-0029** wasmos-runtime-api
integration. See
`docs/design/runtime-abstraction/phase-6-8-wasm-cm-recon.md` in the
sibling wasmos repo for the full multi-session design landing.

## What this crate is

`hosts/rust-cm` uses `wasmtime::component::bindgen!` to generate the
host trait a wasm-cm consumer implements to satisfy `wasmcm:host/*`
imports. That means the trait signature carries wasmtime types
(`ResourceTable`, `wasmtime::Result`, generated resource wrappers)
even though the CM host code the consumer writes is
runtime-independent.

This crate is the wasmos-side alternative: consumers implement plain
async-traits (`ComponentRuntimeHost`, `CoreEngineHost`) against
runtime-independent types (`Value`, `Capability`, `CoreValue`,
`Resource<T>`, `WasmcmError`). Whatever wasmos runtime the consumer
picked — wasmtime v48, WAMR, browser via JSPI, or a future
edge-only runtime — hosts the CM interface with zero wasmtime-linker
coupling on the host side.

## Two host traits

### `ComponentRuntimeHost` — `wasmcm:host/component-runtime`

The CM-level surface: compile / instantiate / invoke a full
Component, plus export-name introspection. 5 methods.

```rust
use std::sync::Arc;
use wasmcm_cmhost_wasmos::{
    add_component_runtime_to_wasmos_imports, Capability, Component,
    ComponentRuntimeHost, Instance, WasmcmError, WasmcmValue,
};
use wasmos_runtime_api::{HostImports, Resource};

struct MyCmHost;

#[async_trait::async_trait]
impl ComponentRuntimeHost for MyCmHost {
    async fn compile(&self, bytes: Vec<u8>) -> Result<Resource<Component>, WasmcmError> {
        // ... your component-compilation backend ...
        Ok(Resource::<Component>::from_raw(1, true))
    }
    async fn instantiate(
        &self,
        _c: Resource<Component>,
        _caps: Vec<Capability>,
    ) -> Result<Resource<Instance>, WasmcmError> {
        Ok(Resource::<Instance>::from_raw(1, true))
    }
    async fn invoke(
        &self,
        _i: Resource<Instance>,
        _name: String,
        _args: Vec<WasmcmValue>,
    ) -> Result<Vec<WasmcmValue>, WasmcmError> {
        Ok(vec![])
    }
    async fn component_export_names(&self, _c: Resource<Component>) -> Vec<String> {
        vec!["run".into()]
    }
    async fn instance_export_names(&self, _i: Resource<Instance>) -> Vec<String> {
        vec!["run".into()]
    }
}

let mut imports = HostImports::new();
add_component_runtime_to_wasmos_imports(&mut imports, Arc::new(MyCmHost));
// Now `imports` dispatches "wasmcm:host/component-runtime" calls to
// MyCmHost via any wasmos runtime.
```

### `CoreEngineHost` — `wasmcm:host/core-engine`

The core-Wasm surface `component-runtime` layers on top of. 33
methods across module / instance / function / memory / table /
global / guest-dispatch. See `core_engine.rs` module docs for the
per-resource / per-method breakdown.

Same authoring pattern as `ComponentRuntimeHost`; register via
`add_core_engine_to_wasmos_imports`.

## Public surface at a glance

| Interface | Trait | Registrar | Types |
|---|---|---|---|
| `wasmcm:host/component-runtime` | `ComponentRuntimeHost` | `add_component_runtime_to_wasmos_imports` | `WasmcmValue`, `Capability`, `Component`, `Instance` |
| `wasmcm:host/core-engine` | `CoreEngineHost` | `add_core_engine_to_wasmos_imports` | `CoreValue`, `CoreValType`, `FuncType`, `MemoryType`, `TableType`, `GlobalType`, `ExternalType`, `TrapCode`, `EngineCapabilities`, `FuncBinding`, `ExternBinding`, `ImportKey`, `ExternImport`, `ImportDescriptor`, `ExportDescriptor`, `V128Payload`, `Module`, `CoreInstance`, `Function`, `Memory`, `Table`, `Global`, `GuestDispatch` |
| — (both) | — | — | `WasmcmError` (10 arms) |

## Errors

`WasmcmError` mirrors `wasmcm:host/core-engine.error` top-level shape
(9 arms) plus a `Marshal` arm for pre-host `WitBridge` decode
failures. It converts to `wasmos_runtime_api::RuntimeError` via a
blanket `From` impl — return `Result<T, WasmcmError>` from every host
method and let the adapter bridge.

## Resource inside a variant payload

Phase 6.12 (Sessions 1-3c) closed the WIT `resource-inside-
variant` and `resource-inside-Option` gaps. Consumers no longer
work around by carrying `u32` handle-id proxies:

- `ExternBinding::{Memory,Table,Global}` carry real
  `Resource<Memory>` / `Resource<Table>` / `Resource<Global>`
- `CoreValue::Funcref(Option<Resource<Function>>)`
- Any consumer WIT type can `#[derive(WitVariant)] #[wit_ctx]` or
  `#[derive(WitRecord)] #[wit_ctx]` and use `Resource<T>` freely
  in field / payload positions

`CoreValue::Externref(Option<u64>)` stays on `Option<u64>` —
matches the WIT `externref(option<u64>)` shape verbatim
(externref isn't a resource type).

## WIT tuples

Phase 6.12 Session 3d migrated the three tuple-shaped WIT types
from `WitRecord`s to real Rust tuples so the wire matches WIT
`Value::Tuple` exactly:

- `V128Payload = (u64, u64)` — v128 hi/lo
- `ImportDescriptor = (ImportKey, ExternalType)` — module imports
- `ExportDescriptor = (String, ExternalType)` — module exports

Consumers access fields via `.0` / `.1` — a minor ergonomic
regression vs the previous named fields, but matches the WIT
type-system semantics exactly. Wire-compatible with a bindgen!-
hosted `wasmcm:host/core-engine`.

## Migration from `hosts/rust-cm`

See [MIGRATION.md](MIGRATION.md) for the step-by-step transformation
of a consumer that today implements the bindgen!-generated host
traits.

## Testing

45-test suite covering both interfaces end-to-end. Run:

```sh
cargo test -p wasmcm-cmhost-wasmos
```

## Sessions history

- **Session 1** (2026-08-30) — skeleton, `wasmcm:host/types`
  (`WasmcmValue`, `Capability`), one demonstrator method.
- **Session 2** (2026-08-30) — full 5-method `ComponentRuntimeHost` +
  real `Resource<T>` marshaling. Coordinated wasmos extension:
  `Vec<T: WitBridge>` in `#[host_iface]`.
- **Session 3** (2026-08-30) — full `wasmcm:host/core-engine`: 32
  methods, 15 types, 6 resources. Coordinated wasmos extension:
  `Option<T: WitBridge>` + `Option<Resource<T>>`.
- **Session 4** (2026-08-30) — `guest-dispatch` constructor,
  migration guide, README, Phase 6.8.b sign-off.
- **Phase 6.12 Session 3c** (2026-08-30) — merged the sibling
  `ExternBindingCtx` / `ExternImportCtx` back into
  `ExternBinding` / `ExternImport` (real `Resource<T>` payloads);
  `CoreValue::Funcref` upgraded to `Option<Resource<Function>>`.
  All three CM-host modeling gaps closed at the type level.
  Coordinated wasmos extension: classifier `Custom` /
  `VecOfCustom` / `OptionCustom` paths reroute through
  `WitBridgeCtx` (strict superset of the pre-3c behavior).
- **Phase 6.12 Session 3d** (2026-08-30) — WIT tuple modeling
  polish. `V128Payload`, `ImportDescriptor`, `ExportDescriptor`
  migrated from `WitRecord`s to real Rust tuples
  (`type ImportDescriptor = (ImportKey, ExternalType)`); wire
  now `Value::Tuple` instead of `Value::Record`. Matches WIT
  type-system semantics; wire-compatible with a bindgen!-hosted
  `wasmcm:host/core-engine`.
