# State of Path B (2026-09-27)

Snapshot of the browser-adapter arc's landing state after the
Slice 3 through Slice 3.9 Option 1 push. Sibling to
`state-of-the-abstraction.md` (which covers the runtime
abstraction as a whole).

**Parent arc:** `second-adapter-path-b-arc.md`
**Runtime crate:** `runtime/browser/`
**JS-side driver:** `wit-js-bindgen/examples/wasmos-browser/` (in-tree)

## Executive summary

Path B is **usable for scalar + full-canonical-ABI-flat-form
WIT-typed workloads in a browser or Node.js host**, including:

- Component parsing + instantiation with real WIT signatures.
- End-to-end `call_export` for the entire WIT container
  surface within canonical-ABI flat form: scalars, `string`,
  `list<u8>`, `option<T>`, `result<T,E>`, `variant`, `enum`,
  `tuple`, `record`.
- Import bindings via `ExecutionContext.host_imports` —
  automatically installs trap-routers per interface, so
  components with imports instantiate cleanly. Consumers who
  need real router bodies wire them via
  `BrowserRuntime::with_driver` +
  `SharedDriver::install_import_provider_with_router` before
  calling `Runtime::instantiate`.
- Both `wasm-pack test --node` and `wasm-pack test --headless
  --firefox` run against this in CI (see `.github/workflows/
  ci.yml`'s `browser-wasm-pack` job).

**Not yet supported** (all workload-triggered — none are user-
blocking):

- Memory-passed values (records exceeding `MAX_FLAT_PARAMS = 16`
  flat slots, or returns exceeding `MAX_FLAT_RESULTS = 1`).
  Needs `wasmcm-canonical::mem::load/store` integration or a
  hand-rolled layout math + `SharedDriver::write_guest_bytes`
  path.
- Async router bodies (JSPI `Promise<Uint8Array>` return).
  Current `install_import_provider_with_router` accepts a
  sync `FnMut(u32, &[u8]) -> Vec<u8>` only.
- Cross-adapter differential (Slice 4) — architectural
  decision needed on headless-browser-hosted vs. fake-
  browser-under-wasmtime.
- Cross-adapter smoke via vela-wasm SDK (Slice 6) — external
  integration.

## Architecture

```
wasmos-runtime-api::Runtime          ← consumer surface
            ↓
wasmos_runtime_browser::BrowserRuntime
            ↓ (wasm-bindgen)
@tegmentum/wasmos-browser JS driver ← wit-js-bindgen
            ↓
wasmcm-runtime-guest.wasm ← the CM engine, running IN the browser
            ↓
browser's WebAssembly.instantiate ← the actual engine
```

**Symmetric with `runtime/wamr-cm/`** (Path A). Both wrap
`wasmcm-runtime`; wamr-cm hosts it on the WAMR C engine
natively, browser hosts it on a browser's own JS-native
WebAssembly implementation.

## Key modules

- **`src/lib.rs`** — `BrowserRuntime` (Runtime trait impl),
  `with_driver` accessor, host_imports auto-wire, boot via
  `try_new(runtime_guest_bytes)`.
- **`src/sdk.rs`** — wasm-bindgen extern block for the JS
  driver's `RuntimeGuestDriver` interface. `SharedDriver`
  Arc-cloneable wrapper with `install_import_provider_with_router`
  + `write_guest_bytes` / `read_guest_bytes` helpers.
- **`src/manifest.rs`** — parses the JS `ComponentIntrospection`
  object into Rust structs via `js_sys::Reflect`. Called from
  `instantiate` to populate the CompiledComponent's
  `imported_instance_names` cache.
- **`src/wit_sig.rs`** — mini WIT signature-string parser.
  Handles scalar + string + list<T> + option<T> + result<T,E>
  + tuple + variant + enum + record inline syntax. Unknown
  refs (`type-<N>`) degrade cleanly.
- **`src/codec.rs`** — canonical-ABI flat-form byte-frame
  encoder + decoder. `encode_value_frame_typed` /
  `decode_value_frame_typed` walk `&[WitType]` specs;
  `GuestMemory` trait abstracts alloc + read/write.
- **`src/value_convert.rs`** — bidirectional Value ↔
  ComponentValue mapping for `wasmcm-canonical`. Supports
  case_index computation with WIT type context.

## Consumer integration

**Simple case — no imports:**

```rust
use bytes::Bytes;
use wasmos_runtime_browser::BrowserRuntime;
use wasmos_runtime_api::{ComponentSource, ExecutionContext, Runtime};

let rt = BrowserRuntime::try_new(runtime_guest_bytes).await?;
let compiled = rt.compile_component(
    ComponentSource::Bytes { bytes: component_wasm, name: None },
    Default::default(),
).await?;
let mut instance = rt.instantiate(&compiled, ExecutionContext::default()).await?;
let result = instance.call_export("hello", &[]).await?;
```

**With imports (trap-routers via auto-wire):**

```rust
use wasmos_runtime_api::host_imports::HostImports;

let ctx = ExecutionContext::default().with_host_imports(
    HostImports::new().register("wasi:cli/environment@0.2.0", my_host_call)
);
// BrowserRuntime::instantiate walks context.host_imports +
// installs a trap-router provider per interface. Guests that
// don't invoke any imported function run through cleanly.
let mut instance = rt.instantiate(&compiled, ctx).await?;
```

**With real router bodies (per-interface):**

```rust
rt.with_driver(|d| {
    d.install_import_provider_with_router(
        "my:iface/name",
        3, // num_funcs
        |func_idx, args_bytes| {
            // Rust closure — decode args, dispatch,
            // encode result. Sync only (Promise<Uint8Array>
            // return via JSPI is a follow-on).
            dispatch(func_idx, args_bytes)
        },
    )
});
// Then Runtime::instantiate. Note: the trap-router auto-wire
// path still runs, so a consumer that wants an interface
// handled ONLY by the pre-installed real router needs to NOT
// register that interface on ExecutionContext.host_imports.
// TODO(follow-on): reconcile pre-installed vs. auto-installed
// providers for the same interface.
```

## What was landed in the 2026-09-27 session

Commits under `origin/main`:

- **`ad8e7b8c0`** — Slice 3 scaffold (wasm-bindgen-test smoke
  + @tegmentum/wasmos-browser package)
- **`e5b9bd05b`** — extern block + sdk_mode helpers
- **`95158e60a`** — trait-impl wiring
- **`2f99d7117`** — Slice 3.7(b) scalar codec
- **`e5bdc4863`** — Slice 3.7(d) in-browser test
- **`459f2cd99`** — Slice 3.9(a) String + Bytes lowering
- **`0382ccbc6`** — Value ↔ ComponentValue converter
- **`d3f565ede`** — introspect manifest wiring
- **`03e52a2cf`** — WIT signature parser + typed decode
- **`5f5cbfff1`** — in-browser test extended
- **`4190871da`** — Slice 5 selector + Slice 34 CI + Slice 35 async HTTP
- **`0c2ad0ee5`** — variant/enum + case_index
- **`224bdfe45`** — Option/Result scalar payload decode
- **`71d98fd24`** — variant + tuple payload decode
- **`707de6cc6`** — record parsing + flat decode
- **`b985ed7f5`** — headless Firefox CI
- **`013d54065`** — symmetric encode side
- **`722c5858a`** — Slice 3.7(c) import bindings scaffold
- **`71bd5b9a8`** — install_import_provider_with_router
- **`159e8b8f3`** — expose SharedDriver + auto-wire host_imports
- **`830d2c264`** — wasm_bindgen_test for host_imports auto-wire

## Test coverage

- **76 native lib tests** (`cargo test -p wasmos-runtime-browser
  --lib`) — codec + wit_sig + value_convert coverage runs
  host-side without any browser dependency.
- **4 `#[wasm_bindgen_test]` cases** exercised via `wasm-pack
  test --node runtime/browser --features browser-sdk` + the
  headless-firefox variant:
  - `skeleton_reports_browser_implementation`
  - `try_new_boots_and_advertises_component_model_capability`
  - `compile_component_parses_import_free_fixture`
  - `instantiate_populates_imported_instance_names_via_introspect`
  - `instantiate_with_host_imports_auto_wires_trap_routers`

## Follow-on work (all workload-triggered)

1. **Memory-passed values**. Needed for records exceeding
   `MAX_FLAT_PARAMS = 16` flat slots or return-value shapes
   exceeding `MAX_FLAT_RESULTS = 1`. Approach: extend
   `codec.rs` with a `store_value_at` / `load_value_at`
   pair implementing canonical-ABI in-memory layout, or
   integrate `wasmcm-canonical::mem` (needs a `&mut [u8]`
   view over guest memory; wasm-bindgen doesn't expose one
   directly — would go via `js_sys::Uint8Array.copy_to` /
   `copy_from` on `SharedDriver`).

2. **Async router bodies**. `install_import_provider_with_router`
   accepts sync `FnMut(u32, &[u8]) -> Vec<u8>` today. For
   host imports that need to await async work (fetch, DB
   query, canvas paint), wire JSPI: the router callback
   returns `Promise<Uint8Array>` and the guest suspends via
   `WebAssembly.Suspending`. Requires reworking the
   `Closure` wrapper.

3. **Slice 4 — differential**. Compare the browser adapter's
   conformance-suite output against a stored snapshot from
   wasmtime-v48. Architectural question: does the
   differential runner run headless-browser-hosted (executes
   the browser conformance suite in-browser and diffs
   against a JSON snapshot generated on the native side),
   or fake-browser-under-wasmtime (runs the browser
   adapter's Rust code under a mock JS environment)?
   Recommendation: the snapshot-vs-in-browser approach —
   it's the strongest falsification signal.

4. **Slice 6 — cross-adapter smoke**. Instantiate vela-wasm's
   SDK-published component through Path B end-to-end. Needs
   vela-wasm's SDK to reach the browser adapter (its current
   consumers use the JS-side `@tegmentum/wasmos-browser`
   directly, not through wasmos-runtime-api's Runtime
   trait).

5. **`num_funcs` per interface in HostImports**. The auto-
   wire path passes `num_funcs=0` to `registerHostProvider`.
   If a guest invokes function index `>= num_funcs` the
   driver may refuse (or return an undefined-behavior
   result depending on the version). Needs a runtime-api
   change to expose `HostCall::func_count()` or similar.

6. **Reconcile pre-installed vs. auto-installed providers**.
   If a consumer pre-installs a real router for interface X
   via `with_driver` + `install_import_provider_with_router`
   AND registers a HostCall for X on
   `ExecutionContext.host_imports`, the auto-wire path
   installs a SECOND provider on the same interface. Follow-
   on: teach `instantiate` to skip auto-install for
   interfaces the consumer already handled.
