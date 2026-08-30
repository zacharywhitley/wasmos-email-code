# Adapter-development guide

How to implement a new [`wasmos_runtime_api::Runtime`] backend against a
specific WebAssembly runtime (WAMR, Endive, browser JS, wasmtime edge,
a hypothetical Wasmer adapter, …). Companion to
[ADR-0029](../../adr/ADR-0029-runtime-abstraction-wasmtime-versioning.md)
(see the "Crate topology" section for the adapter-crate layout that
this guide walks through).

Following this guide, an adapter becomes a `wasmos-runtime-<name>` crate
that:

- Satisfies the `wasmos_runtime_api::Runtime` trait
- Passes the `wasmos_runtime_conformance` suite unchanged
- Gets a feature flag in `wasmos-runtime-select`
- Enters `runtime/dep-check/src/policy.rs::ADAPTER_ALLOWLIST` (if the
  adapter depends on a Wasm runtime crate)
- Automatically inherits the Phase 5 dep-graph + public-API gates —
  regressions land as a red CI test, not a silent leak

## The reference adapter: `wasmtime-v48`

Every new adapter follows `runtime/wasmtime/v48/`'s shape. Rough file
map:

```
runtime/<runtime>/<major>/
├── Cargo.toml           feature list, one dep on the underlying runtime
├── src/
│   ├── lib.rs           module tree; `pub` surface names ZERO runtime types
│   ├── error.rs         translate <runtime>::Error → wasmos_runtime_api::RuntimeError
│   ├── compiled.rs      <runtime>::Component → CompiledComponentImpl wrapper
│   ├── host_state.rs    the T in <runtime>'s Store<T>; carries WasiCtx + ResourceTable
│   ├── host_imports.rs  iterate the guest's imports + install HostCall closures
│   ├── instance.rs      InstanceImpl impl: call_wasi_command + call_export
│   ├── value.rs         Value ↔ <runtime>::component::Val marshalling
│   └── runtime.rs       Runtime trait impl (new + metadata + 3 async methods)
└── tests/
    ├── end_to_end.rs    compile smoke + capability negotiation
    ├── instantiate.rs   instantiate under WASI
    ├── call_export.rs   dynamic invoke with Value round-trip
    ├── host_imports.rs  HostCall dispatch — Phase 4 unblocker fixture
    └── conformance.rs   run_conformance(&YourRuntime).await; assert!(report.all_passed())
```

## The nine steps

### 1. Create the crate skeleton

```
mkdir -p runtime/<runtime>/<major>/src
mkdir -p runtime/<runtime>/<major>/tests
```

Add the crate to `[workspace.members]` in the root `Cargo.toml`.

### 2. Cargo.toml

Modelled on `runtime/wasmtime/v48/Cargo.toml`. Key points:

- Depends on `wasmos-runtime-api = { workspace = true }`.
- Depends on the specific runtime crate (e.g. `wamr-rust-sdk`, `wasmer`
  — pin the version explicitly in the crate name via the crate name
  itself, e.g. `wasmos-runtime-wamr-v2`).
- No dev-dep on `wasmos-runtime-conformance` needed for
  `cargo check`, but you'll want it as a dev-dep for the test.

Only the crates named on the [`ADAPTER_ALLOWLIST`] may pull a
wasmtime-family dep. If you're adding a non-wasmtime adapter, it
should also depend on ZERO wasmtime crates — the dep-graph check
already permits any workspace crate to pull non-wasmtime runtime
deps.

### 3. Error translation (`src/error.rs`)

Every fallible call into the underlying runtime translates to a
`wasmos_runtime_api::RuntimeError`. Copy the four functions from
`wasmtime/v48/src/error.rs`:

- `compilation(err, anchor) -> RuntimeError`
- `instantiation(err) -> RuntimeError`
- `internal(err, code) -> RuntimeError`
- `map_internal(result, code) -> RuntimeResult<T>`

The runtime's own error type stays behind this file — outside `error.rs`
you never `use <runtime>::Error`.

### 4. Compiled-artefact wrapper (`src/compiled.rs`)

Two `pub(crate)` structs — one per artefact type your runtime
supports:

```rust
pub(crate) struct <Runtime>CompiledComponent {
    pub(crate) inner: <runtime>::Component,   // your runtime's native type
    pub(crate) name: String,
}
impl CompiledComponentImpl for <Runtime>CompiledComponent {
    fn name(&self) -> &str { &self.name }
    fn as_any(&self) -> &dyn Any { self }
}
```

`CompiledComponent::from_impl(Arc::new(WasmtimeCompiledComponent { ... }))`
wraps it in the opaque handle consumers see. The adapter uses
`handle.as_any().downcast_ref::<<Runtime>CompiledComponent>()` to
recover its concrete type. This is the ADR §8 opaque-object pattern.

### 5. Host state (`src/host_state.rs`)

The `T` in your runtime's `Store<T>`. Holds the WASI context + resource
table. Implements whatever runtime-trait binding your runtime requires
(`WasiView`, `HasData`, …). One method: `build(env: Option<&WasiEnvironment>)
-> RuntimeResult<Self>` that reads the portable `WasiEnvironment` and
builds the runtime-native context — this is the ONE place your runtime's
`WasiCtxBuilder` (or equivalent) is named.

### 6. Value marshalling (`src/value.rs`)

Two functions:

- `value_to_wasmtime(&Value) -> RuntimeResult<<runtime>::Val>`
- `wasmtime_to_value(&<runtime>::Val) -> RuntimeResult<Value>`

`Value`'s variants are the WIT type system minus resources and minus
preview3 shapes; if your runtime's `Val` has more variants than we
model, translate them to a `Compilation` error naming the WIT concept
(the wasmtime v48 adapter is the reference — see `Val::Map`,
`Val::Future`, `Val::Stream` handling).

### 7. Instance implementation (`src/instance.rs`)

Implements `InstanceImpl`. Holds the runtime's `Store`, the raw
component instance, and (for wasip2-Command guests) a Command binding
if your runtime provides one. Two methods:

- `call_wasi_command()` — look up `wasi:cli/run/run`, invoke, surface
  `MissingImport` if absent
- `call_export(name, args)` — dynamic invocation with `Value` args

### 8. Host-imports wiring (`src/host_imports.rs`)

The Phase 4 unblocker. Walk `component.imports(engine)`; for every
interface the caller registered a `HostCall` for, install a
`func_new_async`-equivalent closure per method that:

1. Lifts wasm args → `Value`
2. Awaits `handler.call(method, args)`
3. Lowers `Vec<Value>` → wasm results

Runtime-specific: if your runtime doesn't have `func_new_async`
directly, wrap its dynamic host-import API with the same shape.

### 9. Runtime trait impl (`src/runtime.rs`)

The `pub struct <Runtime>Runtime` and `impl Runtime for <Runtime>Runtime`.
Modelled after `WasmtimeV48Runtime`. Copy the pattern:

- `new(RuntimeConfig)` — validate `required_capabilities`, build the
  runtime's engine equivalent
- `metadata()` — return the identity struct pre-computed at construction
- `default_capabilities()` — the set your adapter statically provides
  (see `well_known` in `capability.rs`)
- `compile_component / compile_module` — handle each `ComponentSource`
  variant, translate errors through `error.rs`
- `instantiate` — build linker, wire wasi, wire `host_imports`,
  instantiate, wrap in `WasmtimeInstance::from_impl`

## Verification checklist

Before opening a PR:

- `cargo check -p wasmos-runtime-<name>` clean.
- `cargo test -p wasmos-runtime-<name>` — every test passes.
- `cargo test -p wasmos-runtime-<name> --test conformance` — the ADR §29
  suite passes end-to-end.
- Add the crate to `runtime/dep-check/src/policy.rs::ADAPTER_ALLOWLIST`
  IF it depends on a wasmtime-family crate. Non-wasmtime adapters don't
  need policy changes — the dep-graph check only tracks wasmtime.
- `cargo test -p wasmos-runtime-dep-check --test no_wasmtime_in_pub_api`
  — extend the test file to also scan your new adapter's `src/`.
- Add a Cargo feature to `runtime/selector/Cargo.toml`:

  ```
  <name> = ["dep:wasmos-runtime-<name>"]
  ```

  Plus the corresponding `#[cfg]` block in `runtime/selector/src/lib.rs`
  that resolves `SelectedRuntime` to the new adapter's type. Add a
  compile-error arm to the mutual-exclusion check.

- Add the adapter to the roster table in `runtime/selector/src/lib.rs`
  doc comment.

## The invariant

Every adapter — wasmtime today, WAMR / Endive / browser / any future
runtime — MUST pass the same conformance suite. When they do, the
selector treats them uniformly and consumers program against
`wasmos_runtime_api::Runtime` without knowing which is underneath.
That's the ADR-0029 payoff realised: the platform is wasmos, and the
underlying runtime is a build-time detail.
