# State of Path B (2026-09-27, post-landmine-sweep)

Snapshot of the browser-adapter arc's landing state after the
Slice 3 through Slice 3.9 Option 1 push AND the 2026-09-27
landmine sweep. Sibling to `state-of-the-abstraction.md`
(which covers the runtime abstraction as a whole).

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
- Consumer-driven host imports via `BrowserRuntime::with_driver`
  + `SharedDriver::install_import_provider_with_router` (see
  the "With real router bodies" example below). The
  `ExecutionContext.host_imports` auto-wire path was REMOVED in
  the landmine sweep — see "Landmine sweep" below.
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

**With real router bodies (the only supported import path today):**

The 2026-09-27 landmine sweep removed the
`ExecutionContext.host_imports` auto-wire path — it had two
silent-wrong failure modes (num_funcs=0 out-of-range invocations
+ provider handle ordering not guaranteed to match WIT import
order). Consumers with host imports go through `SharedDriver`
directly:

```rust
rt.with_driver(|d| {
    d.install_import_provider_with_router(
        "my:iface/name",
        3, // num_funcs — supply the real count from your WIT
        |func_idx, args_bytes| {
            // Rust closure — decode args, dispatch,
            // encode result. Sync only (Promise<Uint8Array>
            // return via JSPI is a follow-on).
            dispatch(func_idx, args_bytes)
        },
    )
});
// Then Runtime::instantiate — but pass an EMPTY
// ExecutionContext.host_imports. Non-empty host_imports now
// returns an explicit error pointing here.
let ctx = ExecutionContext::default();
let mut instance = rt.instantiate(&compiled, ctx).await?;
```

**Note**: `Runtime::instantiate` calls
`instantiate_with_imports(component_handle, [])` — it does not
yet surface a way to pass pre-registered provider handles.
Consumers who need to wire pre-registered providers to a
specific instance today must reach through the raw
`SharedDriver::as_driver()` + call
`instantiate_with_imports(component_handle, [handles...])`
themselves. This is a real design gap called out in the
follow-ons list.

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

### Landmine sweep (post-830d2c264)

Foundational-code cleanup — every silent-wrong behavior in
Path B is now an explicit diagnostic error, so consumers can't
step on landmines by accident. All five landmines documented
in the sweep:

1. **JSPI mode default silently returned Promises into sync
   externs** (Node 26+, Chrome 137+). Fixed by forcing
   `{jspi: false}` at `bootRuntimeGuest` — the sdk options
   parameter forces sync-mode, matching the extern block's
   sync return type. See `sdk.rs::boot_runtime_guest` extern
   binding + `lib.rs::sdk_mode::boot_driver`.
2. **Frame encode exceeded `MAX_FLAT_PARAMS=16` silently.**
   `codec.rs::encode_value_frame_typed` now errors when the
   sum of flat slot counts exceeds 16. Decode-side guard
   was NOT added — the JS driver's `#callExportSync`
   normalizes return frames to flat form on our behalf, so
   the decode-side stays permissive.
3. **`ExecutionContext.host_imports` auto-wire installed
   `num_funcs=0` trap-routers with unordered provider
   handles.** Removed. `Runtime::instantiate` now returns an
   explicit error when `host_imports` is non-empty, pointing
   consumers at `with_driver` +
   `install_import_provider_with_router`.
4. **`case_index=0` fallback on unknown variant/enum
   labels.** `codec.rs::encode_typed_into` now errors on
   unknown discriminant with the known-case list. Decode
   side similarly rejects out-of-range case indices instead
   of synthesizing `unknown-case-N` labels. Also fixed:
   `Char` decode used to silently replace invalid code
   points with U+FFFD — now errors.
   `value_convert.rs::value_to_component_with_type` inherits
   the same guardrail when a WIT type is supplied.
5. **UTF-8 string surface audit.** `String` decode already
   errored on invalid UTF-8; the Char landmine (#4) closes
   the remaining silent-replacement path. The JS driver
   uses WHATWG `TextEncoder`/`TextDecoder` which are
   spec-guaranteed UTF-8, so no boot-time driver-encoding
   check is needed.

## Test coverage

- **76 native lib tests** (`cargo test -p wasmos-runtime-browser
  --lib`) — codec + wit_sig + value_convert coverage runs
  host-side without any browser dependency.
- **5 `#[wasm_bindgen_test]` cases** exercised via `wasm-pack
  test --node runtime/browser --features browser-sdk` + the
  headless-firefox variant:
  - `skeleton_reports_browser_implementation`
  - `try_new_boots_and_advertises_component_model_capability`
  - `compile_component_parses_import_free_fixture`
  - `instantiate_populates_imported_instance_names_via_introspect`
  - `instantiate_with_non_empty_host_imports_returns_explicit_error`
    (post-landmine-sweep; asserts the auto-wire removal is
    load-bearing rather than accidental)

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

5. **`num_funcs` + WIT-import-order on HostCall**. Two runtime-
   api gaps that must close together before `host_imports`
   auto-wire can safely return:
   - `HostCall` doesn't expose `func_count()`, so we can't
     pass a correct `num_funcs` to `registerHostProvider`.
     Any guest invocation of an out-of-range funcIdx would
     surface an ambiguous error today.
   - `HostImports` iteration order isn't guaranteed to match
     the component's WIT-declared import order.
     `instantiate_with_imports` binds providers by array
     position, so a mismatched order silently binds the
     wrong interface to the wrong handle. Would need a
     way to look up handles by interface name.

   Landmine-sweep 2026-09-27 turned the auto-wire path into
   an explicit error until both of these gaps close.

6. **Instance-scoped provider registration through
   `Runtime::instantiate`**. The current
   `Runtime::instantiate` calls
   `instantiate_with_imports(component_handle, [])` — no way
   to attach pre-registered provider handles to a specific
   instance. Consumers with host imports use
   `SharedDriver::as_driver()` +
   `instantiate_with_imports([handles...])` themselves,
   bypassing the `Runtime` trait. A `Runtime`-level API
   that carries provider handles (or a builder that binds
   them at instantiate time) is the follow-on to close
   this properly, most likely alongside #5.
