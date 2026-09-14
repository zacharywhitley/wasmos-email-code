# wasmos-crdt-host

Wasmtime host-side WIT bindings for the `wasmos:crdt@0.1.0`
capability. Wire a [`CrdtRegistry`] into a wasmtime [`Linker`] once
and every guest component importing `wasmos:crdt/doc + map-ops +
array-ops + text-ops + counter-ops + set-ops` gets its calls
dispatched to the registered provider (Loro, yrs, Automerge,
rust-crdt).

Targets the `crdt-consumer` world — the common case: baseline
`doc` plus the five typed sub-interfaces every provider implements.
The extension-heavy `crdt-consumer-full` world (`tree-ops`,
`movable-list-ops`, `awareness-ops`) is a straightforward widening
of `CONSUMER_SUB_CAPS` and one more `bindgen!` invocation; deferred
to a follow-up.

## Use

```rust,no_run
use std::sync::Arc;
use wasmtime::{Config, Engine, Store};
use wasmtime::component::{Component, Linker};

use wasmos_crdt_host::HostCrdt;
use wasmos_crdt_registry::{CrdtRegistry, RankHint};
use wasmos_crdt_loro_provider::LoroProvider;

fn main() -> wasmtime::Result<()> {
    let mut cfg = Config::new();
    cfg.wasm_component_model(true);
    let engine = Engine::new(&cfg)?;

    let mut reg = CrdtRegistry::new();
    reg.register(Arc::new(LoroProvider::new()), RankHint::Prefer);
    let registry = Arc::new(reg);

    let mut linker: Linker<HostCrdt> = Linker::new(&engine);
    wasmos_crdt_host::add_to_linker(&mut linker)?;

    let mut store = Store::new(&engine, HostCrdt::new(registry));

    // With a compiled guest component:
    // let bytes = std::fs::read("path/to/guest.component.wasm")?;
    // let component = Component::from_binary(&engine, &bytes)?;
    // let _instance = linker.instantiate(&mut store, &component)?;

    Ok(())
}
```

## Resource-table shape

Every WIT resource lives in wasmtime's `ResourceTable`:

- `document` → `DocEntry { inner: Result<Box<dyn CrdtDocument>,
  CrdtError>, fallback_document_id, fallback_provider_id }`. The WIT
  constructor cannot return a result, so a failed
  `CrdtRegistry::open` is stored in-place; the first fallible method
  call surfaces the error.
- `map-handle` / `array-handle` / `text-handle` / `counter-handle`
  / `set-handle` → `HandleEntry { doc_rep, path }`. Every guest call
  re-opens the container through the parent document's `open_map` /
  `open_array` / … trait method. The `Box<dyn CrdtMap + '_>` returned
  by those methods borrows the document, so it cannot outlive a
  single guest call — the ephemeral-handle shape is the only design
  that composes with wasmtime's owned-resource semantics.

## Non-scope for 0.1

- No JS / WAMR bindings.
- No guest-side `wit-bindgen` scaffold.
- No `wasmos_capability::Provider` fluent-builder bridge — that
  crate does not exist in this repo yet.
- No compiled-guest integration test — deferred pending a
  `wit-bindgen` guest crate.

[`CrdtRegistry`]: https://docs.rs/wasmos-crdt-registry
[`Linker`]: https://docs.rs/wasmtime/latest/wasmtime/component/struct.Linker.html
