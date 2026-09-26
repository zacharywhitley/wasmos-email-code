# Second-adapter Path B recon — browser adapter via wit-js-bindgen + vela (2026-09-26)

**Slice 1 of the second-adapter Path B arc** (`second-adapter-path-b-arc.md`,
`1c4c62ed3`). Companion recon doc — sibling to the wamr-cm
recon at `phase-6-11-wamr-adapter-cm-recon.md`. Answers the plan's
7 open architectural questions with concrete decisions so Slice 2
(`runtime/browser/` skeleton) can proceed with a blueprint.

**Headline:** the browser adapter builds as a `wasm32-unknown-unknown`
cdylib compiled with `wasm-bindgen`, wrapping
`@tegmentum/wasmos-browser` (which already boots the wasmcm
runtime-guest in-browser via `wit-js-bindgen`'s `--role
runtime-guest` output). The Runtime trait is satisfied by a
Rust-in-browser crate that JS consumers reach through
wit-js-bindgen'd bindings; async is via `wasm-bindgen-futures`;
`!Send` is handled via a `LocalSet` + `spawn_local` rather than
wamr-cm's worker-thread pattern; the browser adapter's SPI shape
mirrors wamr-cm's translator role but marshals through JS
handles instead of Rust `wasmcm_runtime_api::ComponentValue`.

## Ground truth

- **`wit-js-bindgen`** (`wit-js-bindgen/README.md:1-241`) — WIT →
  JS/TS bindings generator aligned with wasm-cm's canonical ABI.
  Three roles (`consumer`/`implementer`/`runtime-guest`) via
  `--role`; `runtime-guest` is the browser-relevant one. Emitted
  bindings inline the canonical-ABI helpers (no npm runtime dep)
  and include `--role runtime-guest`'s `encodeFrame`/`decodeFrame`
  mirroring `wasmcm-runtime-guest/src/codec.rs`. Async surfaces
  via JSPI (`WebAssembly.Suspending`) opt-in per `--async-imports`.
- **`wit-js-bindgen/examples/wasmos-browser/`**
  (`README.md:1-80`, `src/index.mjs:1-80`) — the
  `@tegmentum/wasmos-browser` npm package. Ships
  `bootRuntimeGuestFromUrl` /
  `bootRuntimeGuest`/`bootComponentGuest`/
  `bootComponentGuestFromUrl` boot scaffolds; wraps the
  runtime-guest's C-ABI (`wasmcm_parse_v2`,
  `wasmcm_register_host_provider`,
  `wasmcm_instantiate_with_imports_v2`,
  `wasmcm_call_export_v2`) in a `driver` object with
  `parseComponent`, `registerHostProvider`, `registerRouter`,
  `instantiateWithImports`, `callExport` methods. Multi-driver
  isolation via `createTransport` /
  `withFreshRuntimeGuest`. JSPI capability probe via
  `jspiAvailable()`. Runtime-guest binary served as a
  separate ~1.7 MB wasm asset (Vite `?url` import shown).
- **`vela-wasm/packages/sdk/src/index.ts:1-50`** — `@wasmos/sdk`
  boots wasm-cm's runtime-guest in-page, loads `wasmos:ui`
  components, exposes typed handles to view sessions.
  Framework-neutral. `InPageTransport` +
  `SharedWorkerTransport` (D-006 cross-tab isolation via
  SharedWorker OUT of tab).
- **`vela-wasm/docs/decisions.md` D-001** (`:1-40`) — capsule
  runs on edge/server; browser is thin; every `@wasmos/sdk`
  call crosses the wire; sync surfaces read from in-memory
  projection maintained by the async layer. Consequence:
  browser-side wasm executes UI components, not application
  logic that dominates elsewhere.
- **`runtime/api/src/runtime.rs:36`** — `pub trait Runtime:
  Send + Sync + 'static` with `#[async_trait]`. `Send + Sync`
  requirement is the primary friction point for the browser
  adapter — everything past `wasm-bindgen` is main-thread
  `!Send`.
- **`runtime/wamr-cm/src/sdk.rs:22-70`** — Path A's worker-
  thread pattern: dedicated OS thread owns the `!Send`
  `WamrPortableRuntime`; async trait methods hop through
  `std::sync::mpsc` (send) + `tokio::sync::oneshot` (receive).
  **Does not apply in browser**: no OS threads on main-thread
  wasm; no `spawn_blocking`. Different pattern needed.
- **`runtime/wasmtime/v48/src/sync_runtime.rs:1-60`** — v48's
  `SyncRuntime` / `SyncInstance` sync facade: owns a private
  `tokio::runtime::Runtime` and `block_on`s each async
  method. Path B doesn't need a sync facade (browsers don't
  have sync consumers of the Runtime trait), but the shape's
  layering pattern (crate holds a runtime handle + adapter
  handle) informs Path B's LocalSet ownership.
- **Existing browser-Rust in tree**:
  `wasm-continuity/crates/wasm-continuity-engine-browser`
  (`Cargo.toml:1-46`) — `cdylib` + `rlib` two-target build,
  `[target.'cfg(target_arch = "wasm32")'.dependencies]` gates
  `wasm-bindgen`/`js-sys`/`getrandom`; `uuid` with `rng-getrandom`;
  `getrandom` v0.4 alias for the transitive-dep problem. This is
  the workspace's precedent for browser-Rust crate wiring.
- **`docs/runtime-guest-role.md:1-60`** — the `--role runtime-guest`
  emitter. Wraps the runtime-guest C-ABI + inlines the tagged
  byte-frame codec (25 tags, self-describing wire). This is
  what makes browser embedding tractable: no jco unbundle
  step, and the runtime-guest handles component parsing +
  instantiation IN the guest.

## Q1 — Rust-in-browser stack

**Answer: Rust-in-browser crate satisfies the trait; JS
consumers reach it through wit-js-bindgen'd bindings; Rust
consumers running in the same browser tab reach it directly.**

```text
     Rust consumer                    JS consumer
     (wasm-bindgen crate)            (React / Elena / …)
             │                              │
             │                              │  wit-js-bindgen'd
             │                              │  bindings
             │                              ▼
             │                     `SelectedRuntime` proxy class
             │                     (auto-generated JS wrapper)
             │                              │
             └──────────┬───────────────────┘
                        ▼
          wasmos-runtime-api::Runtime trait
                        │
                        ▼
             runtime/browser/  ← this arc's crate
             (wasm-bindgen cdylib, wasm32-unknown-unknown)
                        │
                        ▼
             @tegmentum/wasmos-browser
             (bootComponentGuest driver)
                        │
                        ▼
             wasmcm-runtime-guest.wasm (in-browser)
                        │
                        ▼
             browser WebAssembly.instantiate
             (host's own wasm engine — V8/JSC/Spidermonkey)
```

**Key insight** (surfaced during read pass): the browser adapter
does NOT itself run wasm components. It DRIVES the wasmcm
runtime-guest, which runs the components. The runtime-guest is
the "engine" from wasmos-runtime-api's perspective; the browser
adapter is a translator between wasmos-runtime-api and the
runtime-guest's C-ABI (accessible via `@tegmentum/wasmos-browser`'s
JS driver). Architecturally symmetric with wamr-cm: both wrap
wasmcm-runtime, wamr-cm on WAMR-hosted core wasm, browser adapter
on browser-hosted core wasm.

**Consumers write:**

```rust
// Rust in browser (compiled with wasm-bindgen)
use wasmos_runtime_select::SelectedRuntime;

#[wasm_bindgen(start)]
pub async fn main() -> Result<(), JsValue> {
    let rt = SelectedRuntime::new(RuntimeConfig::default())
        .await
        .map_err(to_js_err)?;
    // …
}
```

```typescript
// JS in browser — wit-js-bindgen'd bindings, --role consumer
import { instantiate } from './my-app.mjs'
import { SelectedRuntime } from '@wasmos/runtime-select'  // wit-js-bindgen'd

const rt = await SelectedRuntime.new(defaultConfig())
const app = await instantiate(await WebAssembly.compile(bytes), {
  'wasmos:runtime/api': rt,   // rt satisfies the imports
})
```

The JS surface for `SelectedRuntime` is emitted by wit-js-bindgen
from a WIT description of the Runtime trait (a mechanical
transliteration; Slice 3 lands the WIT). The Rust side of the
adapter is authored directly.

## Q2 — Async model

**Answer: `wasm-bindgen-futures` composes cleanly. Async Rust
methods invoke JS-returning-Promise APIs via `JsFuture::from(...)`.**

wit-js-bindgen ships bindings that return `Promise<T>` for async
functions (Phase C landed the async lift/lower). The browser
adapter's Runtime trait methods:

```rust
#[async_trait(?Send)]  // ← ! Note the (?Send) — see Q3.
impl Runtime for BrowserRuntime {
    async fn compile_component(&self, source, opts)
        -> RuntimeResult<CompiledComponent>
    {
        let bytes = read_source(source).await?;
        // JS side: driver.parseComponent(bytes) — synchronous C-ABI
        //          wasmcm_parse_v2 call. Returns handle.
        let handle: JsValue = self.driver
            .parse_component(js_sys::Uint8Array::from(&bytes[..]))
            .into();
        Ok(component_from_handle(handle))
    }

    async fn instantiate(&self, component, ctx)
        -> RuntimeResult<Instance>
    {
        // Async — driver.instantiateWithImports may go async when
        // the host provider callbacks resolve through JSPI.
        let promise = self.driver.instantiate_with_imports(…);
        let handle = JsFuture::from(promise).await?;
        Ok(instance_from_handle(handle))
    }
}
```

**JSPI requirement.** wit-js-bindgen's async surfaces
(async imports, streams, futures) need JSPI or a fallback
(`asyncify`) to actually suspend the caller. For the browser
adapter's own trait methods:
- `compile_component`, `instantiate` — call into JS
  synchronously (the runtime-guest's C-ABI is sync); no JSPI
  needed at this layer.
- `call_export` — the runtime-guest's `wasmcm_call_export_v2`
  is sync at the C-ABI. If a host-import callback (registered
  via `driver.registerHostProvider`) is async, THAT callback
  needs JSPI to suspend the guest during its await.

**Consequence:** the browser adapter itself doesn't need JSPI to
implement the Runtime trait; only consumers whose HostImports
have async handlers need JSPI at runtime. The adapter probes
via `@tegmentum/wasmos-browser`'s `jspiAvailable()` at
construction and reports `WASMOS_ASYNC` (adapter's own async
surface) always + a new capability like
`wasmos:async-host-imports` conditional on JSPI availability.

## Q3 — !Send answer

**Answer: `wasm-bindgen`'s `JsValue` is `!Send`; the adapter uses
`async_trait(?Send)` + tokio `LocalSet` + `spawn_local` for
async orchestration. There is no worker-thread pattern —
browser-main-thread is the only thread.**

Wamr-cm's `mpsc` + `oneshot` + dedicated OS thread pattern
solves the `!Send` inside wasmrx. In browser, `!Send` types
ARE the whole surface (JsValue, all wit-js-bindgen'd handles);
there's no "cross into a Send-capable thread" option.

**Two consequences for the trait**:

1. **`Runtime: Send + Sync + 'static`** — the wasmos-runtime-api
   trait bound. `BrowserRuntime` cannot satisfy this: it holds
   `JsValue` for the driver + `Rc<RefCell<…>>` for per-instance
   state. Options:
   - **(a)** Weaken the trait's Send + Sync bounds behind a
     `runtime-single-threaded` cfg-feature; browser adapter
     satisfies the weakened trait, other adapters satisfy the
     stronger. Cross-adapter code paths use the weaker bound.
   - **(b)** Wrap `BrowserRuntime` in `Send + Sync` unsafe-impl
     shims that panic on cross-thread access (single-threaded
     wasm has no cross-thread access anyway; the bound is a lie
     on this platform but the panic path is unreachable).
   - **(c)** Add a parallel trait `LocalRuntime: 'static` (drop
     Send + Sync entirely) that the browser adapter implements;
     `wasmos-runtime-select` exposes `SelectedLocalRuntime`
     alongside `SelectedRuntime`, gated on the browser feature.

   **Recommend (b)** for Slice 2 skeleton — pragmatic, no
   trait-surface churn — with (c) tracked as a follow-on if
   real consumers hit the `Send + Sync` panics under
   feature-flag testing tooling that thinks the assertion is
   real.

2. **`async_trait(?Send)`** — some methods on the Runtime trait
   need `?Send` async because their futures hold `JsValue`.
   `async_trait`'s default marks futures Send; the adapter uses
   `#[async_trait(?Send)]` for its own impl. This works because
   the trait's OWN futures don't cross-thread — they run on the
   same main-thread `LocalSet` that spawned them.

**Runtime shape**:

```rust
pub struct BrowserRuntime {
    driver: JsValue,                            // @tegmentum/wasmos-browser driver
    instances: Rc<RefCell<HashMap<u64, JsValue>>>,
    local_set: Rc<tokio::task::LocalSet>,
    // SAFETY: single-threaded browser main-thread execution;
    // JsValue is Send + Sync in the wasm32-unknown-unknown
    // build's linker view because wasm-bindgen has no thread
    // model at all. See the module doc-comment for the panic
    // path (unreachable on this platform).
}
unsafe impl Send for BrowserRuntime {}
unsafe impl Sync for BrowserRuntime {}
```

## Q4 — Resource marshaling

**Answer: `Value::Resource { store_id, handle_id }` maps to JS
`Symbol.dispose`-lifecycle objects held in a Rust-side handle
table. `store_id` is a per-`BrowserRuntime` synthetic
counter; `handle_id` is a table slot.**

wit-js-bindgen emits guest-exported resources as JS class
instances with `[Symbol.dispose]` lifecycle
(`wit-js-bindgen/README.md:1-20`). Host-imported resources
use a handle table on the JS side. Bidirectional bridging:

```rust
struct BrowserResourceTable {
    next_slot: u64,
    slots: HashMap<u64, JsValue>,  // handle_id → JS resource
    // Rust-side finalizer registered via
    // FinalizationRegistry — a JS built-in exposed by js-sys, NOT
    // web-sys. When the JS GC collects the wrapper, we drop the
    // Rust-side slot too. Corrected from an earlier draft that
    // named `web_sys::FinalizationRegistry`; the real path is
    // `js_sys::FinalizationRegistry`, available since js-sys
    // ~0.3.60. The workspace's transitive js-sys pin
    // (0.3.104 at this writing) already covers it, so what an
    // earlier draft of this recon called out as a "web-sys pin
    // bump" blocker is a phantom — no dep upgrade is needed.
    finalizer: js_sys::FinalizationRegistry,
}
```

Wamr-cm's `Own`/`Borrow` handle passing was punted to a
friction-ledger entry (`marshal.rs` docstring); Path B does the
same for Slice 2/3. Real handle-passing lands when a workload
asks.

## Q5 — HostImports plumbing

**Answer: same funcref-idx-vs-interface-name pattern as wamr-cm's
HostImports plumbing (`aae346e63`), but the dispatch closure
lives in Rust and invokes JS-side wasmos-runtime-api HostCalls
via `wasm-bindgen`.**

wamr-cm's Slice 3-follow-on landing did the hard bridging work
already:
- Walk the component's declared imports (via
  `wasmcm_ir::Component::imports` filtered to `ExternType::Instance`)
- Build an `ImportedInstance::HostCallback` per interface with
  a `HostCallbackDispatch` closure that maps func-idx →
  method-name → `HostCall::call(…)`.

Path B reuses that shape. The dispatch closure:
- Receives `(func_idx, canonical_args)` from
  `@tegmentum/wasmos-browser`'s `registerHostProvider` callback.
- Looks up the method-name from the cached
  `interface_methods` map.
- Converts canonical args (JS byte frame) → wasmos `Value`
  (via a JS-side transcoder that mirrors the codec).
- Calls the Rust-side `HostCall::call(...)` (Rust-in-browser).
- Awaits the result (`JsFuture` if async), converts back to
  canonical, returns.

**The JS boundary crossing is the new mechanism** — wamr-cm
crosses a Rust→Rust boundary (worker thread), Path B crosses a
Rust→JS→Rust boundary. `wasm-bindgen-futures::spawn_local`
schedules the async work on the browser's microtask queue.

## Q6 — Build target

**Answer: `wasm32-unknown-unknown` with `wasm-bindgen`.**

Rationale:
1. `@tegmentum/wasmos-browser` IS a `wasm32-unknown-unknown` JS
   consumer already; matching the target keeps the ABI clean.
2. `wasm-bindgen`'s toolchain is
   `wasm32-unknown-unknown`-native; `wasm32-wasip2` adds
   preview-2 imports the browser doesn't natively provide (no
   `wasi:cli`, no `wasi:filesystem` in the browser).
3. The existing precedent
   (`wasm-continuity-engine-browser`) uses
   `wasm32-unknown-unknown`.
4. Nothing in the browser adapter's implementation needs
   WASI — the runtime-guest below it handles everything;
   the adapter's only surface is Rust ↔ JS via wasm-bindgen.

## Q7 — Testing infrastructure

**Answer: `wasm-bindgen-test` (browser variant) + Playwright for
the CI harness. `wasm-bindgen-test-runner` handles the
in-browser test bootstrap via Chrome/Firefox WebDriver.**

Concrete first-experience path:

```
# Rust-side test (Slice 3+)
#[cfg(all(target_arch = "wasm32", feature = "browser"))]
mod browser_tests {
    use wasm_bindgen_test::*;
    wasm_bindgen_test_configure!(run_in_browser);

    #[wasm_bindgen_test]
    async fn slice3_import_free_roundtrip_in_browser() {
        // Same fixture as Path A's Slice 3.
        // …
    }
}
```

```
# Cargo.toml
[target.'cfg(all(target_arch = "wasm32", target_os = "unknown"))'.dev-dependencies]
wasm-bindgen-test = "0.3"

# CI: wasm-pack test --headless --chrome
```

**Alternatives considered:**
- **Playwright standalone**: valid for end-to-end vela-wasm
  smokes (Slice 6), but wasm-bindgen-test is the natural fit
  for unit + integration tests of the adapter's own trait
  impl.
- **Node.js `wasm32-wasip2` polyfill**: wouldn't test browser
  APIs (`WebAssembly.instantiate` semantics differ), so no.
- **Cloudflare Workers as headless-browser proxy**: possible
  down the line (workers-best-practices skill mentions
  Cloudflare browser rendering), but overkill for adapter unit
  tests.

**Slice 4 blocker** (per plan doc): the differential test
against wasmtime v48 can't run in the browser directly (v48 is
a native crate). Options for Slice 4:
- Run wamr-cm ↔ browser differential (both non-wasmtime; use
  the browser as the reference under `IntersectionOnly`).
- Run browser conformance in isolation + compare aggregate
  report shape against wasmtime v48's aggregate manually.
- Extend `runtime/differential/` with a JSON-serialised
  conformance report from the browser side that the native
  test harness diffs after loading.

Slice 4 recon (`browser-adapter-slice-4-recon.md`, later
landing) chooses. Slice 2/3 don't need this answered.

## Recommended Slice 2 shape

### Cargo.toml sketch

```toml
[package]
name        = "wasmos-runtime-browser"
version     = "0.1.0"
edition     = "2024"
rust-version = "1.85"
description = "Browser adapter for wasmos-runtime-api. Composes @tegmentum/wasmos-browser (wit-js-bindgen runtime-guest driver) with the wasmcm-runtime-guest wasm module to satisfy the Runtime trait's CM half in a browser main-thread context. Session 1 skeleton returns CapabilityUnavailable from every gated method. See docs/design/runtime-abstraction/{second-adapter-path-b-arc,second-adapter-path-b-recon}.md."
license     = "MIT OR Apache-2.0"
publish     = false

# Peer to runtime/wasmtime/v48 + runtime/wamr-cm — not a variant of
# either. wasm32-unknown-unknown-only; the workspace `cargo check`
# stays clean by feature-gating the browser body.

[lib]
name       = "wasmos_runtime_browser"
path       = "src/lib.rs"
crate-type = ["rlib", "cdylib"]  # rlib for host workspace-check, cdylib for wasm build

[features]
default = []
# Session 3+: pull wasm-bindgen + the wasmos-browser JS
# adapter bindings. Off by default so the workspace `cargo
# check` on native hosts stays clean. Enable with
# `cargo build --target wasm32-unknown-unknown --features browser-sdk`.
browser-sdk = [
    "dep:wasm-bindgen",
    "dep:wasm-bindgen-futures",
    "dep:js-sys",
    # web-sys NOT needed for FinalizationRegistry — that JS
    # built-in lives on `js-sys::FinalizationRegistry`. Pull
    # web-sys only when the adapter starts touching DOM /
    # browser-specific APIs (Slice 4+).
]

[dependencies]
wasmos-runtime-api = { workspace = true }
async-trait = "0.1"

[target.'cfg(target_arch = "wasm32")'.dependencies]
wasm-bindgen = { version = "0.2", optional = true }
wasm-bindgen-futures = { version = "0.4", optional = true }
js-sys = { version = "0.3", optional = true }

[dev-dependencies]
# Native rlib build has no wasm dev-deps.

[target.'cfg(all(target_arch = "wasm32", target_os = "unknown"))'.dev-dependencies]
wasm-bindgen-test = "0.3"

[lints]
workspace = true
```

### Module skeleton

```rust
// runtime/browser/src/lib.rs
//! wasmos-runtime-browser — browser adapter for wasmos-runtime-api.
//! Session 1 skeleton: every gated method returns
//! CapabilityUnavailable. Session 3+ wires @tegmentum/wasmos-browser.

pub struct BrowserRuntime {
    metadata: RuntimeMetadata,
    #[cfg(all(target_arch = "wasm32", feature = "browser-sdk"))]
    driver: sdk::JsDriver,
}

// SAFETY: single-threaded browser main-thread; JsValue is
// effectively Send+Sync because there is no other thread.
#[cfg(all(target_arch = "wasm32", feature = "browser-sdk"))]
unsafe impl Send for BrowserRuntime {}
#[cfg(all(target_arch = "wasm32", feature = "browser-sdk"))]
unsafe impl Sync for BrowserRuntime {}

impl BrowserRuntime {
    pub fn new() -> Self { /* skeleton */ }
    pub async fn try_new() -> RuntimeResult<Self> { /* SDK init */ }
}

#[async_trait]
impl Runtime for BrowserRuntime {
    fn metadata(&self) -> &RuntimeMetadata { &self.metadata }
    // Every method returns CapabilityUnavailable in Session 1.
    // Session 3 wires bodies.
}

#[cfg(all(target_arch = "wasm32", feature = "browser-sdk"))]
mod sdk {
    //! wasm-bindgen bindings to @tegmentum/wasmos-browser's
    //! driver surface. Session 3 lands the real bodies.
    use wasm_bindgen::prelude::*;
    #[wasm_bindgen(module = "@tegmentum/wasmos-browser")]
    extern "C" {
        pub type JsDriver;
        // parseComponent, registerHostProvider, instantiateWithImports,
        // callExport …
    }
}
```

### Selector integration (Slice 5, sketch)

```toml
# runtime/selector/Cargo.toml
browser = [
    "dep:wasmos-runtime-browser",
    "wasmos-runtime-browser/browser-sdk",
]
```

`SelectedRuntime` gains a `browser` variant; mutual-exclusion
alternation extends to 3 * 4 / 2 = 6 pairs
(`wasmtime-lts` × `wasmtime-edge` × `wamr-cm` × `browser`
choose 2). Also update `runtime/selector/tests/no_direct_adapter_dep.rs`
whitelist if browser lands as a peer.

## Risks + open questions surviving recon

1. **`Send + Sync` bound on `Runtime` trait.** The recommended
   `unsafe impl Send + Sync` shim is pragmatic but breaks a
   trait contract. Slice 2 lands with the shim + a module
   doc-comment; if downstream reviewers push back, escalate to
   Q3 option (c) (parallel `LocalRuntime` trait). Not a
   blocker for Slice 3's first roundtrip.
2. **JSPI availability variance across browsers.** Chrome/Edge
   have JSPI behind a flag through mid-2026 timeline; Firefox
   nightly-only; Safari not yet. Consumer capability
   declaration needs to be honest. Slice 3 uses
   `jspiAvailable()` probe at `try_new`; declares
   `wasmos:async-host-imports` conditionally.
3. **`wit-js-bindgen`'s Rust ↔ JS resource-handle bridging.**
   The runtime-guest driver's resource-handle API isn't fully
   documented in `wasmos-browser/README.md`; recon read the
   README + `index.mjs` boot surface but not the internal
   `driver.registerHostProvider` resource-handling. Slice 3
   verifies against the actual driver API when wiring.
4. **Bundle-size for the runtime-guest.** ~1.7 MB per boot;
   real browser deployments will want caching (IndexedDB
   `Cache Storage`), CDN, or wasmos-host-js's continuity
   layer. Not the adapter's problem, but consumers reaching
   for `wasmos-runtime-select --features browser` should
   understand the payload.
5. **Multi-instance isolation on a single page.** The
   `wasmos-browser` package already handles this via
   `createTransport` / `withFreshRuntimeGuest`. Slice 3's
   `BrowserRuntime::new` calls `createTransport` implicitly;
   verify no cross-instance state bleeds through.
6. **Precompiled sources.** `@tegmentum/wasmos-browser`'s
   `preRegisterPrecompiledModules` exists for Cloudflare
   Workers (no dynamic wasm compilation); the browser
   adapter should surface this via a Runtime config option
   or the escape-hatch `engine_extension()`. Recon defers to
   Slice 3 whether to wire it now.
7. **Vela-wasm coupling.** Recon reads the vela SDK as a
   consumer example, not a dependency. The browser adapter
   sits BELOW vela; vela's `@wasmos/sdk` could re-export the
   browser adapter's `SelectedRuntime` and offer it as its
   own runtime backend, but the adapter itself doesn't need
   vela. Slice 6's cross-adapter smoke exercises the vela
   direction.

## Cross-references

- Plan: `docs/design/runtime-abstraction/second-adapter-path-b-arc.md`
- Path A companion recon:
  `docs/design/runtime-abstraction/phase-6-11-wamr-adapter-cm-recon.md`
- wit-js-bindgen: `wit-js-bindgen/README.md` +
  `wit-js-bindgen/docs/runtime-guest-role.md`
- `@tegmentum/wasmos-browser`:
  `wit-js-bindgen/examples/wasmos-browser/README.md`
- vela-wasm SDK: `vela-wasm/packages/sdk/`
- vela-wasm decisions: `vela-wasm/docs/decisions.md` (D-001
  frames the browser-runs-UI shape)
- Existing browser-Rust precedent:
  `wasm-continuity/crates/wasm-continuity-engine-browser/`
- v48 sync facade shape:
  `runtime/wasmtime/v48/src/sync_runtime.rs`
- wamr-cm worker pattern (does NOT apply):
  `runtime/wamr-cm/src/sdk.rs:22-70`
- ADAPTER_GUIDE:
  `docs/design/runtime-abstraction/ADAPTER_GUIDE.md`
