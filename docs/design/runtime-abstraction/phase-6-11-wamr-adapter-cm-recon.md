# Phase 6.11 CM recon — WAMR-CM adapter (Path A)

**Status:** recon complete on wasmos side 2026-09-26. Slice 1 of
the second-adapter arc (`docs/design/runtime-abstraction/
second-adapter-arc.md`, `866fac4d5`). Sibling to the Path-A
core-Wasm recon
[`phase-6-11-wamr-adapter-recon.md`](phase-6-11-wamr-adapter-recon.md);
that recon explicitly noted CM is out of MVP scope and would be
"a separate crate published as its own peer"
(`runtime/wamr/src/lib.rs:274-278`). This recon plans that peer.

## Ground truth

| Crate / file | Purpose |
|---|---|
| `wasm-cm/hosts/wamr-cm/src/lib.rs:129-207` | `WamrEngine` — impl of `wasmcm_host_api::HostEngine` (core-Wasm engine trait). Six generation-checked handle tables (Module/Instance/Func/Memory/Table/Global); dispatcher pool for callback slots. |
| `wasm-cm/hosts/wamr-cm/src/portable_runtime.rs:24-65,67-112` | `WamrPortableRuntime` — wraps `wasmcm_runtime::Runtime<WamrEngine>` and implements `wasmcm_runtime_api::ComponentRuntime`. **This IS the CM-on-WAMR runtime already**; API: `compile(bytes)`, `instantiate(component, ImportBag)`, `get_export`, `call(func, args)`. |
| `wasm-cm/hosts/wamr-cm/src/trampoline.rs:38-40,60-90` | Core-Wasm hostcall bridge: `ENGINE_TLS` + `wamr_dispatch_trampoline` + `callback_table`. Serves `HostEngine::create_host_func`, NOT the CM host layer. Not a wamr-cm concern here. |
| `wasm-cm/hosts/wamr-cm/src/resources.rs:32-70` | WAMR SDK `GlobalRuntime` singleton via `OnceLock`; per-kind body types (`WamrModule`, `WamrInstance`, …). Core-only. |
| `wasm-cm/crates/wasmcm-runtime/src/lib.rs:329-430` | `Runtime<E: HostEngine>` — portable CM engine composing with any HostEngine. Owns component parsing, canon-lift/lower, resource tables, reentrancy guard. |
| `wasm-cm/crates/wasmcm-runtime/src/provider.rs:80-179` | `impl<E: HostEngine> ComponentRuntime for Runtime<E>`. **Load-bearing limitation at :115** — refuses non-empty `ImportBag` today; a caller with imports must use `Runtime::instantiate_with_imports` directly. |
| `wasm-cm/crates/wasmcm-runtime/src/imports.rs:74-110` | `ImportedInstance` — the richer import-source enum (Instance or HostCallback variants) that `Runtime::instantiate_with_imports` accepts. `HostCallback` (:88-109) is the wasmos-side-glue target: takes `HostProviderId`, `num_funcs`, `HostCallbackDispatch` closure, optional `HostCallbackMemory`. |
| `wasm-cm/hosts/wasmos-cm/src/lib.rs:81-93,COMPONENT_RUNTIME_IFACE` | Defines `#[host_iface]` traits (`ComponentRuntimeHost`, `CoreEngineHost`) that consumers IMPLEMENT to satisfy `wasmcm:host/*` guest imports on any `wasmos-runtime-api::HostImports`. **Orthogonal** to being an adapter — not a wasmos Runtime provider. |
| `runtime/wamr/src/lib.rs:227-325` | Existing WAMR core adapter's `Runtime` impl. `compile_module`/`instantiate_module` real under `wamr-sdk`; `compile_component`/`instantiate` return `CapabilityUnavailable(WASM_COMPONENT_MODEL)` — the gap this arc closes. |
| `runtime/wamr/src/lib.rs:52-57` | Worker-thread pattern (`sdk::WorkerHandle::spawn`) drives WAMR's `!Send` state through the async `Runtime` trait via mpsc+oneshot. The wamr-cm adapter reuses this. |
| `runtime/api/src/runtime.rs:35-271,600-750` | `wasmos-runtime-api::Runtime` trait: CM methods `compile_component`, `instantiate` + `Instance` methods `call_export`, `call_typed_export`. Uses `Value` + `HostImports` (interface-name → `HostCall`). |

## Trait shape mapping

| `wasmos_runtime_api::Runtime` method | Path-A implementation |
|---|---|
| `metadata()` | Return `RuntimeMetadata { implementation: "wamr-cm", channel: Dev, capabilities: {WASMOS_ASYNC, WASM_COMPONENT_MODEL} + WAMR core caps }` |
| `identity()` | Default impl; override later if config hashing needed |
| `compile_component(source, opts)` | Route to `WamrPortableRuntime::compile(bytes)` via worker thread. `ComponentSource::Bytes` unpacks trivially; `ComponentSource::Path` reads the file first; `ComponentSource::Precompiled` returns `CapabilityUnavailable(WASMOS_COMPILE_CACHE)` |
| `compile_module(source, opts)` | Delegate to the existing `WamrRuntime` (core adapter). wamr-cm can either compose it or reimplement via the same worker |
| `instantiate(compiled, ctx)` | Translate `ctx.host_imports` → `wasmcm_runtime::ImportedInstance::HostCallback` map, call `wasmcm_runtime::Runtime::instantiate_with_imports` (NOT the provider trait's `instantiate` which refuses non-empty bags at `provider.rs:115`). Return `Instance::from_impl(Box::new(WamrCmInstance { ... }))` |
| `instantiate_module(compiled, ctx)` | Delegate to core adapter |
| `create_shared_memory(desc)` | Delegate to core adapter |
| `instantiate_dylink_pair(...)` | Default `CapabilityUnavailable(WASMOS_DYLINK_PAIR)` |
| `deserialize_module(bytes)` | Default `CapabilityUnavailable(WASMOS_COMPILE_CACHE)` |
| `engine_extension()` | Default `None`; override later if consumers need it |

| `wasmos_runtime_api::InstanceImpl` method | Path-A implementation |
|---|---|
| `name()` | Stored at instantiate time |
| `call_wasi_command()` | `CapabilityUnavailable(WASI_CLI)` — WAMR has no WASI wiring today |
| `call_wasi_http_incoming_handler(req)` | `CapabilityUnavailable(WASI_HTTP)` (default) |
| `call_export(name, args)` | Translate `&[Value]` → `Vec<ComponentValue>`; `WamrPortableRuntime::get_export(instance, name)` + `.call(func, &canon_args)`; translate `Vec<ComponentValue>` → `Vec<Value>`. Both directions have `provider.rs:184-360` as the reference marshaling table. |
| `memory_limit_tripped()` | Default `false` |
| `consumer_state_mut()` | Default `None` for Slice 3 MVP; wired if a workload asks (file friction-ledger entry per docs/design/database-api/friction-ledger.md) |
| `as_any_mut()` | Default `None` |
| `install_preemption_handler()` / `call_export_preemptible()` | `CapabilityUnavailable(WASMOS_COOPERATIVE_PREEMPTION)` |

## Composition question

**Chosen: Option A — new `runtime/wamr-cm/` crate wrapping `WamrPortableRuntime`.**

Rationale:

- `WamrPortableRuntime` (`portable_runtime.rs:24`) already composes
  `WamrEngine` + `wasmcm_runtime::Runtime<WamrEngine>` and satisfies
  the ADR-014 `wasmcm_runtime_api::ComponentRuntime` trait. That's
  exactly the CM half we need; the new crate is a thin translator.
- Option B (`wasm-cm/hosts/wasmos-cm`) is NOT an adapter path.
  `wasmos-cm` is for consumers IMPLEMENTING `wasmcm:host/*` WIT
  traits on any wasmos runtime — orthogonal to being a Runtime
  provider (`wasm-cm/hosts/wasmos-cm/src/lib.rs:14-35` documents
  this).
- Option C (extend `runtime/wamr/` in place) rejected: the core
  adapter's `Runtime` impl documents CM as permanently
  unavailable under Path A (`runtime/wamr/src/lib.rs:271-278`).
  Peer crate matches that architectural intent.

The new crate wraps `WamrPortableRuntime` and translates between
`wasmcm_runtime_api::{ComponentValue, ImportBag, ComponentRuntime}`
and `wasmos_runtime_api::{Value, HostImports, Runtime}`.

## Consumer state carrier answer

`wasmcm-runtime::Runtime<E>` does NOT thread an opaque
consumer-state slot; state lives in the `HostCallbackDispatch`
closures a caller supplies via `ImportedInstance::HostCallback`
(`wasm-cm/crates/wasmcm-runtime/src/imports.rs:88-109`). The
wasmos-side `ExecutionContext::consumer_state` would need the
adapter to build its HostCallback closures capturing a
`Box<dyn Any>` and expose it through `WamrCmInstance::consumer_state_mut`.

**Slice 3 recommendation:** return `None` from
`consumer_state_mut`; file the first friction-ledger entry
(category: `Host state carrier`) noting the wiring gap. Land
wiring in a follow-on once a consumer needs it, per the
"one occurrence is not evidence" rule
(`docs/design/database-api/friction-ledger.md`).

## Value::Resource marshaling answer

Bidirectional at the `Value` ↔ `ComponentValue` boundary via a
new `wamr_cm::marshal` module modeled on
`wasm-cm/crates/wasmcm-runtime/src/provider.rs:184-360`
(`api_to_canonical` / `canonical_to_api`):

- `wasmos_runtime_api::Value::Resource { store_id, handle_id }`
  → `wasmcm_runtime_api::ComponentValue::Own(handle_id)` or
  `Borrow(handle_id)`. `store_id` is a synthetic per-`WamrCmRuntime`
  namespace (increment a `next_store_id: AtomicU32` on `instantiate`).
- Reverse:
  `wasmcm_runtime_api::ComponentValue::{Own(h), Borrow(h)}` →
  `Value::Resource { store_id: this_instance_store_id, handle_id: h }`.

Note `provider.rs:253` rejects Own/Borrow at the caller-supplied
lower boundary. That matches wasmos-runtime-api's "resource
handles minted by the runtime" invariant, so our forward marshal
does the same — `Value::Resource` in `call_export` args returns
`RuntimeError::Unsupported(...)` for now, deferred to when a
workload needs handle-passing.

## HostImports plumbing answer

**Largest Slice 3 risk item.** The two abstractions do not line
up 1:1:

- `wasmos_runtime_api::HostImports` maps interface-name-string →
  `Arc<dyn HostCall>` (async closure returning
  `RuntimeResult<Vec<Value>>` given interface + method name +
  args; `runtime/api/src/host_imports.rs`).
- `wasmcm_runtime::ImportedInstance::HostCallback` supplies a
  `HostCallbackDispatch` closure that dispatches by
  **funcref-index** within a provider (bounded by `num_funcs`;
  `imports.rs:94-100`).

Bridging plan for Slice 3:

1. At `instantiate` time, walk the component's declared imports
   via `wasmcm_ir::Component` (already parsed by
   `WamrPortableRuntime::compile`). For each import interface,
   enumerate its `(method-name, FuncType)` slots in declaration
   order — that ordering IS the func-idx numbering.
2. Look up the wasmos-side `HostCall` by interface name in the
   caller's `HostImports`.
3. Build an `ImportedInstance::HostCallback` whose
   `HostCallbackDispatch` closure takes `(func_idx,
   canonical_args)`, reverses the func-idx → method-name lookup,
   translates canonical args → wasmos `Value`s, calls
   `HostCall::call(interface, method, args, ctx)`, translates
   results back.

Async model interaction: the dispatch closure lives on the
worker thread; it needs a way to run the async `HostCall::call`
synchronously. Use `WorkerHandle`-owned `Handle::block_on` (same
shape as `runtime/wamr/src/sdk.rs`'s `install_host_imports`
Session 3 landing).

`HostCallContext` fields (`consumer_state`, `deadline`, etc.)
map to defaults (`None` / `false`) at Slice 3; wire per
friction-ledger evidence.

## Async model answer

Reuse `runtime/wamr/src/sdk.rs`'s worker-thread pattern:

- `WamrCmRuntime::new` spawns a dedicated OS thread carrying the
  `WamrPortableRuntime` state (which owns `WamrEngine` + `wasmcm_runtime::Runtime<WamrEngine>`
  — both `!Send` transitively via `wamrx`).
- Async `Runtime` methods send commands via `std::sync::mpsc`;
  responses arrive via `tokio::sync::oneshot`.
- `HostCallbackDispatch` closures run ON that worker (WAMR calls
  them synchronously during `wasm_runtime_call_wasm`). Inside,
  awaiting an async `HostCall` requires `Handle::block_on` on a
  runtime handle captured at worker spawn.

`WamrPortableRuntime`'s sync `ComponentRuntime` trait
(`compile(&self, bytes)` returns `Result<..., RuntimeError>` — no
`.await`) fits this shape cleanly.

## Recommended Slice 2 shape

### Cargo.toml sketch

```toml
[package]
name = "wasmos-runtime-wamr-cm"
version = "0.1.0"
edition = "2024"
description = "Component-model WAMR adapter for wasmos-runtime-api. Composes runtime/wamr's core-Wasm path with wasmcm-runtime's portable CM layer via wasm-cm/hosts/wamr-cm's WamrPortableRuntime. Session 1 skeleton returns CapabilityUnavailable from every gated method."
license = "MIT OR Apache-2.0"

[lib]
name = "wasmos_runtime_wamr_cm"
crate-type = ["rlib"]

[features]
default = []
# Session 3+: pull the wamrx-backed WamrPortableRuntime path.
# Off by default so `cargo check` on hosts without the WAMR C
# toolchain stays clean (mirrors runtime/wamr/Cargo.toml pattern).
wamr-cm-sdk = ["dep:wasmcm-cm-host-wamr", "wasmcm-cm-host-wamr/wamr", "dep:wasmos-runtime-wamr", "wasmos-runtime-wamr/wamr-sdk"]

[dependencies]
wasmos-runtime-api = { workspace = true }
async-trait = "0.1"
# Session 3+ optional deps.
wasmcm-cm-host-wamr = { path = "../../wasm-cm/hosts/wamr-cm", optional = true }
wasmos-runtime-wamr = { path = "../wamr", optional = true }
```

### Module skeleton

```rust
// runtime/wamr-cm/src/lib.rs
//! wasmos-runtime-wamr-cm — CM adapter over WAMR via wasmcm-runtime.
//! Session 1 skeleton (this landing): every gated method returns
//! CapabilityUnavailable.

pub struct WamrCmRuntime {
    metadata: RuntimeMetadata,
    #[cfg(feature = "wamr-cm-sdk")]
    worker: sdk::WorkerHandle,
}

impl WamrCmRuntime {
    pub fn new() -> Self { /* skeleton */ }
    pub fn try_new() -> RuntimeResult<Self> { /* SDK init */ }
    fn skeleton_metadata() -> RuntimeMetadata { /* only WASMOS_ASYNC */ }
    fn sdk_metadata() -> RuntimeMetadata { /* + WASM_COMPONENT_MODEL + WAMR core caps */ }
    fn unavailable(&self, required: CapabilityId) -> RuntimeError { /* ... */ }
}

#[async_trait]
impl Runtime for WamrCmRuntime {
    fn metadata(&self) -> &RuntimeMetadata { &self.metadata }
    async fn compile_component(...) -> RuntimeResult<CompiledComponent> {
        #[cfg(feature = "wamr-cm-sdk")]
        { sdk::compile_component(&self.worker, source).await }
        #[cfg(not(feature = "wamr-cm-sdk"))]
        { Err(self.unavailable(WASM_COMPONENT_MODEL)) }
    }
    // ... every other method returns Err(self.unavailable(...))
}

// runtime/wamr-cm/src/sdk.rs — Slice 3 lands the worker + real bodies.
```

## Risks + open questions surviving recon

1. **`ImportBag` support in the provider trait.** `wasmcm_runtime::provider::ComponentRuntime::instantiate` at `provider.rs:104-130` refuses non-empty bags. Slice 3 bypasses by calling `wasmcm_runtime::Runtime::instantiate_with_imports` directly — but that method's ImportedInstance shape carries a `&'a mut RuntimeInstance` alt (Instance variant, `imports.rs:76-81`) that wasmos-runtime-api's HostImports abstraction cannot supply. Only the `HostCallback` variant is usable from the wasmos side. Verify at Slice 3 that pure-HostCallback import satisfaction covers the initial fixture; if the fixture has cross-component instance-satisfying imports, punt to a follow-on.

2. **HostImports ↔ HostCallback funcref bridging.** Interface-name-based dispatch (wasmos) vs func-idx-within-provider dispatch (wasmcm). The bridge walks the parsed component's declared imports to enumerate func-idx per method. Failure modes: interfaces exported by the component that the caller's `HostImports` doesn't register; method-name mismatch (kebab vs snake); function-type mismatch. Slice 3 fixture should be import-free to skip this until Slice 4/5.

3. **`WamrPortableRuntime`'s own fixture coverage.** The crate has one test (`portable_runtime_tests::describe_returns_wamr_portable_provider_info`, `portable_runtime.rs:126-134`) that only pokes `describe()`. Real compile+instantiate+call end-to-end hasn't been demonstrated against this specific composition (only against `wasmtime-core` sibling). Slice 3's tiny fixture (import-free hello-export) will be the first component through `WamrPortableRuntime::{compile, instantiate, get_export, call}` in the workspace.

4. **`WamrEngine`'s Blocker 2 residue.** `wasm-cm/hosts/wamr-cm/src/lib.rs:16-30` documents Blockers 1 (missing SDK surface, `ffi.rs` wraps around) and 2 (import model, dispatcher pool "wiring the pool into `HostEngine::create_host_func` is a follow-up landing"). Slice 3's import-free fixture avoids both; Slice 4+ imports will hit Blocker 2 and may need first-landing wasmcm-cm-host-wamr fixes.

5. **`Value::Resource` store_id namespacing.** Choosing a global `AtomicU32` vs per-runtime counter has implications for cross-instance resource passing (currently unsupported; deferred). Pick per-runtime for simplicity.

6. **Compile cost estimation.** No profiling for the wamr-cm path. Recon expects interpreter-tier slowness. Not a Slice 3 blocker; note for Slice 4 differential test timeout tuning.

7. **`wasmcm-runtime`'s M4 scope.** Documented in `wasm-cm/crates/wasmcm-runtime/src/lib.rs:14-20`: variant / option / result / resources / async are out of M4. The differential test in Slice 4 will hit those as `RuntimeError::Unsupported` from wasmcm-runtime; they filter out via `IntersectionOnly` mode just like Blocker-2 gaps did on the core-Wasm side.

## Cross-references

- Path-A core-Wasm recon: [`phase-6-11-wamr-adapter-recon.md`](phase-6-11-wamr-adapter-recon.md) (Sessions 1-5 LANDED 2026-08-30)
- Arc plan: [`second-adapter-arc.md`](second-adapter-arc.md)
- Engine-independence arc: [`engine-independence-arc.md`](engine-independence-arc.md)
- ADR-0029 §7.1 (engine independence claim), §13 (capability negotiation)
- ADR-014 (`wasm-cm/docs/decisions/ADR-014-provider-architecture.md`) — the wasmcm-runtime portable CM design this arc composes with
