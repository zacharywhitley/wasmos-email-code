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

## Known modeling limitations

Three items where the WIT surface has a shape the current wasmos
`WitBridge` trait can't marshal end-to-end. Each has a documented
consumer-side workaround; each is wire-INCOMPATIBLE with a
bindgen!-hosted `wasmcm:host/core-engine`, which differential-oracle
testing (Phase 6.8.c) will surface.

1. **Resource inside a WitVariant payload** —
   `CoreValue::Funcref(Option<own<function>>)`,
   `ExternBinding::{Memory,Table,Global}(borrow<T>)` are modeled as
   opaque `u32` handle-id proxies. `WitBridge::to_value(&self)`
   doesn't take a `HostCallContext`, but `Resource<T>` marshaling
   needs one.
2. **WIT tuples** are modeled as named-field `WitRecord`s
   (`V128Payload {hi, lo}`, `ImportDescriptor {key, ty}`,
   `ExportDescriptor {name, ty}`). Same wire outer shape as
   `Value::Record` but not `Value::Tuple`; the `#[host_iface]`
   classifier doesn't cross tuples.

The follow-up work is a `WitBridgeCtx` trait (or a per-arm
custom-marshal opt-out) that gives WitBridge implementations access
to a `HostCallContext` — planned for a post-6.8.b phase.

## Migration from `hosts/rust-cm`

See [MIGRATION.md](MIGRATION.md) for the step-by-step transformation
of a consumer that today implements the bindgen!-generated host
traits.

## Testing

35-test suite covering both interfaces end-to-end. Run:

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
