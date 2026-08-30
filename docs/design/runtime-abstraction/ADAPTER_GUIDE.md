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

## Pattern: sync adapter behind async trait

The `wasmos_runtime_api::Runtime` trait's fallible methods are
`async` (`compile_component`, `instantiate`, etc.), and
`HostCall::call` / `CoreImportFn::call` are `async`. Wasmtime
adapters have async execution modes; not every runtime does.
WAMR is sync-only; a browser-JS adapter would call synchronous
`WebAssembly.instantiate`. This section documents the
"async trait, sync adapter" pattern.

### The `spawn_blocking` boilerplate

Every `Runtime` trait method wraps its inner sync call in
`tokio::task::spawn_blocking`:

```rust
#[async_trait]
impl Runtime for MySyncRuntime {
    async fn compile_module(
        &self,
        source: ComponentSource,
        options: CompileOptions,
    ) -> RuntimeResult<CompiledModule> {
        // Take everything the sync inner needs by-value; the
        // spawn_blocking closure is 'static.
        let engine = self.engine.clone();  // adapter-native
        let bytes = match source {
            ComponentSource::Bytes { bytes, .. } => bytes,
            ComponentSource::Path { path, .. } => {
                tokio::fs::read(path).await.map_err(compilation_from_io)?
            }
            ComponentSource::Precompiled { .. } => {
                return Err(RuntimeError::CapabilityUnavailable(/* … */));
            }
        };
        tokio::task::spawn_blocking(move || {
            let module = my_sync_runtime::compile(&engine, &bytes)
                .map_err(|e| compilation(e, None))?;
            Ok(CompiledModule::from_impl(Arc::new(
                MySyncCompiledModule { inner: module, name: "…".into() },
            )))
        })
        .await
        .map_err(|join_err| internal(join_err, Some("join")))?
    }
    // …
}
```

Each spawn_blocking hop is ~few microseconds on a shared
tokio pool. Fine for compile / instantiate / one-shot invoke.
Notable when guest invocation is on a hot path (girder-TVM
per-request; tvm-wasm micro-benchmarks); measure with
`just perf-report` if the workload suggests it matters.

### Host-import reentrancy — the deadlock trap

The specific hazard is: a sync guest running under
spawn_blocking calls back into a `CoreImportFn::call` /
`HostCall::call` that is itself async. The adapter must
`Handle::current().block_on(future)` to drive the async
callback from the sync guest execution:

```rust
// Inside the sync guest's host-import trampoline:
let handle = tokio::runtime::Handle::current();
let result: RuntimeResult<Vec<CoreValue>> =
    handle.block_on(async move {
        host_call.call(args).await
    });
```

`Handle::block_on` inside a `spawn_blocking` closure works on
the tokio multi-threaded runtime, DEADLOCKS on the current-
thread runtime. The adapter's `compile*` / `instantiate*`
implementations that consumers reach through the async trait
therefore MUST document that they require the multi-threaded
runtime, OR the adapter's host-import trampoline MUST use
`Handle::spawn` + a oneshot channel instead of `block_on`.

Reference: WAMR adapter recon
(`phase-6-11-wamr-adapter-recon.md`) — the flagged concern for
Phase 6.11.a.

## Pattern: partial-capability adapters

Not every runtime supports every wasmos capability. WAMR has
no Component Model. Endive has no async. A browser adapter has
no filesystem WASI. The abstraction expects this — the ADR §13
capability-negotiation contract makes partial-capability
adapters first-class citizens.

### The capability-declaration rule

The adapter's `default_capabilities()` fn returns the set of
capabilities the adapter ACTUALLY supports — not "would like
to." Consumers guard on `runtime.metadata().capabilities()`
at construction; asking for a component-model operation on an
adapter that doesn't declare `WASM_COMPONENT_MODEL` returns
`RuntimeError::CapabilityUnavailable` and the caller knows to
try a different adapter.

The `WasmtimeV48Runtime::new(config)` constructor already
implements this — a config's `required_capabilities` that
names a capability the adapter doesn't provide fails at
construction time with the same `CapabilityUnavailable`
error. Any new adapter inherits the pattern by returning the
same error type from methods it doesn't support.

### Example — a Component-Model-less adapter

Every CM-touching trait method returns:

```rust
async fn compile_component(
    &self,
    _source: ComponentSource,
    _options: CompileOptions,
) -> RuntimeResult<CompiledComponent> {
    Err(RuntimeError::CapabilityUnavailable(CapabilityError::new(
        WASM_COMPONENT_MODEL,
        self.metadata.capabilities.iter().cloned().collect(),
    )))
}
```

`default_capabilities()` omits `WASM_COMPONENT_MODEL` from
the returned set. Consumers see the omission via
`runtime.metadata().capabilities()`; the conformance suite
skips CM-only checks; consumers who insisted via
`required_capabilities` failed at construction time.

The core-Wasm surface (`compile_module` / `instantiate_module`
/ `ModuleInstance::call_function` — the Phase 6.5.x
primitives) works fine — this is the "core-Wasm-only
adapter" shape the WAMR recon recommends.

### Fine-grained capability splits

When you're implementing a coarser capability and discover the
adapter can support HALF the operations under that capability
but not the other half, don't declare the coarse capability —
propose splitting it into finer-grained sub-capabilities.

**The Phase 6.11 Session 4 precedent.** `WASMOS_SHARED_MEMORY`
originally conflated two operations:

1. Allocate a shared memory + host-side `read` / `write` it.
2. Wire a host-allocated shared memory into a guest as an
   imported memory at instantiate time (`SharedMemoryImports`).

Wasmtime supports both (`Linker::define(...
ExternType::SharedMemory)`). WAMR supports only (1) — WAMR's
C API has no `register_memory` counterpart to
`wasm_runtime_register_natives_raw`. So the WAMR adapter
declaring `WASMOS_SHARED_MEMORY` as a coarse capability would
then fail two conformance checks that gate on it and try to
do (2).

The fix: **a new well-known capability
`WASMOS_SHARED_MEMORY_IMPORTS`** covers (2) specifically.
Wasmtime adapters declare both; WAMR declares only
`WASMOS_SHARED_MEMORY`. The two `shared_memory_import_*`
conformance checks gate on `WASMOS_SHARED_MEMORY_IMPORTS`
instead of the coarser cap and skip cleanly on WAMR.

**When you hit this pattern:**

- Propose the split in the adapter PR + wire the new
  capability through `runtime/api/src/capability.rs` +
  gate the affected conformance check(s) on the finer
  capability.
- Wasmtime adapters (LTS + edge) always declare both the
  coarse + fine caps — they support the full surface, so
  they satisfy both.
- Your partial-capability adapter declares only the caps
  it actually supports.

The alternative (declaring the coarse capability then failing
the sub-operation at runtime) breaks the capability-negotiation
contract — consumers guard on capability presence and expect
declared operations to work.

## Gotchas surfaced during WAMR execution

The Phase 6.11 WAMR-adapter execution surfaced four issues
that any new-adapter author should know about. Each was a
correction to the recon's initial analysis + is a hazard the
wasmtime-only inventory couldn't predict:

### 1. SDK crate names on crates.io vs GitHub

The recon named the WAMR Rust binding as `wamr-rust-sdk` (a
Bytecode Alliance GitHub repo, not published to crates.io).
The actual crates.io-published crate is `wamrx` (safe
wasmi-labs bindings) + its `wamrx-sys` FFI companion. **Verify
the exact crate name via `cargo search` before writing the
Cargo.toml + dep-check-scanner-registration.** GitHub repo
names and crates.io package names diverge in this ecosystem
more often than you'd expect.

### 2. `!Send` types in the underlying runtime SDK

Many embedded-runtime SDKs (wamrx included) enforce
single-threaded-per-runtime structurally via `Rc<...>`,
making their types `!Send` + `!Sync`. This breaks the
`spawn_blocking` pattern documented in the "sync adapter
behind async trait" section above — `spawn_blocking` requires
`Send` closures.

**The correct architecture for a `!Send` SDK:** a dedicated
OS worker thread per `Runtime` owns every SDK handle;
async trait methods route to it via `std::sync::mpsc` +
`tokio::sync::oneshot`. See `runtime/wamr/src/sdk.rs` for
the ~350-line implementation. Same net effect as
`spawn_blocking` (one thread hop per call) but honours the
SDK's threading contract.

### 3. Import-resolution timing varies across runtimes

Wasmtime resolves imports at `linker.instantiate(module)`
time. WAMR resolves imports at `Module::new(bytes)` time.
This means the order of operations for a WAMR adapter that
takes host-import registrations is:

1. Register every host function on the `Linker` FIRST.
2. THEN call `Module::new(engine, bytes)` — WAMR looks up
   the registered natives during load.
3. THEN call `linker.instantiate(module)`.

Getting the order wrong (loading the module before all
imports are registered) fails at call time with "failed to
link import function (name)" — a runtime error rather than
a load error. Check your SDK's docs for import-resolution
timing before assuming the wasmtime shape.

### 4. Safe SDK surface may cover more than the recon assumed

The Phase 6.11 recon called Session 4 "blocked on wamrx API
surface" for shared memory. Execution found that wamrx does
expose the read/write half via `Instance::get_memory(name)`
returning a safe `wamrx::Memory<'_>` with `data()` /
`data_mut()`. The recon read of the SDK's public API missed
this.

**Before assuming an SDK is missing a capability, check its
public API surface exhaustively.** Grep for terms in the SDK's
`src/`; read the module-level docs; look at every type
implemented for the corresponding operation. Reaching for the
raw FFI (`wamrx-sys` etc.) is a last resort — it forces
unsafe code + carries struct-layout-transmute risk that safe
wrappers avoid.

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
