# Phase 6.2 — `datalink-dynlink` disposition: design

## Landed 2026-08-29 — D1 (rewrite to abstraction) selected under wasmos-only commitment

After the disposition discussion, the earlier "recommend D3" reasoning
was superseded by user direction: **`wasmos-runtime-api` is the sole
intended interface across the wasmos ecosystem.** Wasmtime was only
used in ducklink historically because wasmos didn't exist at the time;
going forward, all projects consume the abstraction.

That commitment removes the objections that made D1 look expensive in
the original analysis:

- **No dual-API compatibility burden.** D1 as originally scoped
  assumed we had to maintain the wasmtime-shaped API alongside a new
  portable one (so raw-wasmtime consumers wouldn't break). Under the
  wasmos-only commitment there are no raw-wasmtime consumers to
  preserve — the current three (ducklink, sqlink, plus wasmos's
  `[patch]` block for identity coherence) all migrate together.
- **The abstraction already has the primitives.** SelectedRuntime,
  CompiledComponent, Instance, HostImports/HostCall, Value::Resource
  (Phase 5.2), imported_instance_names (Phase 6.1), WasiEnvironment
  with preopens + network — every capability datalink-dynlink
  currently reaches for through wasmtime primitives has a portable
  counterpart. The bindgen surfaces need hand-writing rather than
  code generation, but that's ~4 methods × 2 flavours (sync+async),
  not a whole new tool.
- **The two `#[macro_export]` codegen macros retire in favour of
  runtime registration.** `HostImports::new().register("compose:dynlink/linker",
  Arc::new(MyBackend))` at each call site replaces the compile-time
  trait-impl generation. Simpler at the consumer side, no macro
  hygiene shenanigans.

**Phased execution plan (see § "Landing plan" below for the full
sequence):**

- **6.2.a** (this design revision) — landed with the landing decision.
- **6.2.b** — wasmos-runtime-api abstraction growth: recon + implement
  any primitives datalink-dynlink needs that aren't already there.
  Small — most is present.
- **6.2.c** — rewrite `~/git/datalink/crates/datalink-dynlink/`
  against wasmos-runtime-api. Bounded to one crate; testable with the
  existing eight prebuilt `.wasm` fixtures.
- **6.2.d** — migrate `~/git/ducklink/` (crates/ducklink-runtime +
  native-extension/ducklink/runtime).
- **6.2.e** — migrate `~/git/sqlink/host/`. Biggest of the three by
  usage volume.

Each of b/c/d/e is independently landable + reversible. Sections 1-4
below (the crate / coupling / consumers / architectural pattern)
stay as-is — they're recon facts. Sections 5-7 (the three-options
analysis + landing plan) are superseded by the "Concrete D1 plan"
section further down.

---


**Status:** design landed 2026-08-29 with D1 executing per revised plan.
**Peer repo:** `~/git/datalink/crates/datalink-dynlink/`
**Preceded by:** [Phase 4.7 wasmos-component-manager migration](./phase-4-7-component-manager-migration.md) (same architectural shape); [Phase 4.6 girder-continuity](./phase-4-6-girder-continuity-migration.md) (same peer-repo framing); [Phase 6.1 component-metadata](./phase-6-1-component-metadata-introspection.md) (opens Phase 6 consumer-migration workstream).

## The crate

`datalink-dynlink` is a shared, store-generic wasmtime host implementation of the `compose:dynlink/linker` WIT interface — *"dlopen for wasm components."*

A guest imports `compose:dynlink/linker`, calls `resolve-by-id` / `resolve-by-digest` to get an opaque host-owned `instance` handle, then `invoke(method, payload)`s the resolved provider component through that handle. The host forwards the payload bytes verbatim to the provider's `compose:dynlink/endpoint.handle` export — no typed WIT values cross the boundary, sidestepping nominal-resource type identity across independently-compiled components.

The crate ships:

1. **Four wasmtime `bindgen!` trees** for the two worlds × sync/async matrix (`bindings`, `provider`, `provider_async`, `async_bindings`) — all publicly re-exported.
2. **Generic host-side routing bridges** — `DynLinkBridge<B>` and `AsyncDynLinkBridge<B>` — that own the opaque-handle `ResourceTable` and route resolve/invoke/drop through a consumer-supplied `ProviderBackend` / `AsyncProviderBackend` trait.
3. **Ready-made resident backend** — `ResidentBackend` / `AsyncResidentBackend` (instantiate-once-and-reuse a provider component into its own wasmtime `Store`, with WASI preopens and optional network-egress grant).
4. **Two `#[macro_export]` macros** — `impl_datalink_dynlink_host!` and `impl_datalink_dynlink_async_host!` — that generate the wasmtime bindgen `Host` + `HostInstance` trait impls on a caller's store type, inlining `::wasmtime::component::Resource<..>` and `::wasmtime::Result<()>` at expansion sites.
5. **A separate `reentrant` module** — 789 lines re-implementing the sync/async host with deep nested reentrancy, an engine-as-provider pattern, `sqlite:extension/cli-*` streaming capture, and a `run_cli_dlopen` helper that instantiates and drives a `wasi:cli/run` guest end-to-end.

## Wasmtime coupling shape

**Public API surface leaking wasmtime types** (full recon in the design-note history; summarised here):

| Surface | Shape | Consumers | Portable equivalent? |
|---|---|---|---|
| 4× `pub mod bindings*` (bindgen trees) | Whole generated trees re-exported | sqlink: `pub use ::async_bindings::{compose, sys}`; ducklink: `pub use datalink_dynlink;` | None — bindgen outputs wasmtime `Host` traits over `wasmtime::component::*` primitives. Not modelable by the abstraction's runtime-registered `Arc<dyn HostCall>` shape without regenerating everything through a different generator. |
| `DynLinkBridge<B>` + `AsyncDynLinkBridge<B>` methods | Return `Resource<Instance>`, take `&mut ResourceTable`, return `wasmtime::Result<()>` | Both peers | The opaque-instance handle IS the crate's public vocabulary. Portable equivalent (abstraction-owned handle table) would need a whole new type mirror. |
| `ProviderRegistry::new(engine: Engine)` + `AsyncProviderRegistry::new(engine: Engine)` | `wasmtime::Engine` by value + internal `HashMap<String, Component>` storage | Both peers | 1:1 map to `SelectedRuntime` — mechanically portable if the crate migrates internally. |
| `add_to_linker<T>(linker: &mut Linker<T>)` + async variant | `wasmtime::component::Linker<T>` in public sig | Both peers via macro expansion | Doesn't fit — the abstraction has no `Linker<T>` primitive; `HostImports` is the runtime-Arc-per-interface counterpart. |
| Two `#[macro_export]` macros | Emit `::wasmtime::component::Resource<..>` and `::wasmtime::Result<()>` at expansion sites into consumer code | Both peers | Doesn't fit — compile-time codegen macro vs runtime-registered `Arc<dyn HostCall>`; different design axes. |
| `imports_linker(engine: &Engine, component: &Component) -> bool` | `wasmtime::Engine + Component` in sig | Not a public API consumer (used internally in reentrant module) | Portable — same shape as the Phase 6.1 `imported_instance_names` surface (could reuse it). |
| `stub_component_item` private helper | `wasmtime::component::LinkerInstance`, `ComponentItem`, `ResourceType` | Internal | Not consumer-facing. |

**Custom trap-stubber duplication.** `define_missing_imports_as_traps` (lib.rs:865) reimplements wasmtime's own `Linker::define_unknown_imports_as_traps` because the stock impl double-defines `wasi:*/*@0.2.x` `ComponentInstance` imports (guard only fires on `ComponentFunc`). Wasmtime-version-tied bug workaround — moves with wasmtime upstream fixes.

**FsPerms migration site.** lib.rs:962 (sync) and lib.rs:1389 (async) both use `FsPerms::ReadWrite` — the wasmtime-wasi 47→48 API. Same migration lift as the wasmos-side `runtime/wasmtime/{v48,edge}/src/host_state.rs::build_wasi_ctx`.

## Consumer shape

| Consumer | Location | Coupling depth |
|---|---|---|
| `ducklink-runtime` | `~/git/ducklink/crates/ducklink-runtime/` | `pub use datalink_dynlink;` — whole crate re-exported. Sync flavor. `pub type DynLinkBridge = datalink_dynlink::DynLinkBridge<ResidentBackend>`. `$crate::datalink_dynlink::impl_datalink_dynlink_host!(...)` expansion. Git-pinned at rev `3175f1f3…`. |
| `ducklink` native-extension | `~/git/ducklink/native-extension/ducklink/runtime/` | Mirror of above (separate git rev `c10378e9…`). |
| `sqlink-host` | `~/git/sqlink/host/` | Async flavor, heavy usage. **Public re-export of `AsyncInstance as ComposeInstance`** — the crate's opaque-instance type is part of sqlink's own public API. Three `impl_datalink_dynlink_async_host!` expansions. `pub use datalink_dynlink::async_bindings::{compose, sys};`. Git-pinned at rev `9a150a4b…`. |
| Wasmos root | `~/git/wasmos/` | **Zero source-code use.** Only appearance: `Cargo.toml:879-881` `[patch."https://github.com/tegmentum/datalink.git"]` block that redirects ducklink-runtime's git-rev transitive dep to the local `~/git/datalink/crates/datalink-dynlink` checkout (so crate identity flows through the whole build). |

**Consumer-side reality:** both peers pin distinct git revs; wasmos has a `[patch]` block to force identity coherence for its own build. This is already a nontrivial coordination cost — every wasmtime major bump on any of the three (datalink-dynlink itself, ducklink, sqlink) requires the others to bump their pins in lockstep.

**The five endpoint harnesses** at `~/git/datalink/components/{compression,gdal,http,redis,s3}-endpoint/harness-rs/` — all self-contained `[[bin]]` binaries with private `bindgen!`, empty `[workspace]` blocks, no dep on `datalink-dynlink`. They're runtime-host-category (per Phase 4.5): standalone testbeds that duplicate the wasmtime instantiation pattern. Not in scope for this disposition.

## Three options

### D1 — Rewrite to abstraction

`datalink-dynlink` migrates its host-side surface from wasmtime primitives to `wasmos-runtime-api`. `Linker<T>` → `HostImports`. `Resource<Instance>` → abstraction-owned handle type (new). `wasmtime::Engine + Component` → `SelectedRuntime + CompiledComponent`. The two `#[macro_export]` macros are replaced with a runtime-registration pattern.

**Wins:** the crate becomes portable — a WAMR / browser / out-of-repo abstraction consumer could use it against their runtime of choice.

**Costs:**
- The four bindgen trees are wasmtime `bindgen!` outputs — replacing them means either (a) building a portable bindgen equivalent (weeks of design + a whole new tool), or (b) hand-writing the `Host` / `HostInstance` trait impls against `HostCall`. Either path breaks the crate's current public API entirely.
- The `Resource<Instance>` opaque-instance handle type is the crate's PUBLIC vocabulary, re-exported by sqlink and ducklink. A rewrite cascades into both peers' public APIs.
- The two `#[macro_export]` macros are compile-time codegen — the abstraction's runtime-Arc-per-interface shape doesn't replicate that. The macros' three known expansion sites (ducklink, sqlink runtime, sqlink RunBackend) would need to be restructured.
- `ProviderRegistry` compiles wasmtime `Component`s internally and drives their `Store`s. Rewriting this means every provider lifecycle path (register → compile → instantiate → invoke → drop) migrates to the abstraction — which requires the abstraction to also grow provider-store cross-invoke coherence semantics that `HostCall` doesn't have today.
- Both peers' git-rev pins would need to bump in coordination; every downstream test suite (`dedup_postgis_provider.rs` at both peers, plus sqlink's dozens of host-side test files) would need review.

**Effort:** months, not weeks. Fundamentally reshapes a crate that has two large external consumers with heavy embedding of its public API.

**Correctness of the reasoning:** same objections as Phase 4.7.b's analysis for wasmos-component-manager, but larger. Wasmos-component-manager had one wasmos-workspace consumer; datalink-dynlink has two external repos plus deep macro-expansion coupling.

### D2 — Additive portable trait alongside existing wasmtime-shaped API

Keep every current public API (`DynLinkBridge<B>`, `add_to_linker`, `impl_datalink_dynlink_host!`, all four bindgen trees) unchanged. Add parallel wasmos-runtime-api-facing counterparts: `PortableDynLinkBridge<B>`, `install_host_imports(&mut HostImports)`, etc. Consumers pick which side to use.

**Wins:** existing consumers unaffected. New consumers get a portable path.

**Costs:**
- API doubling — every public surface has to grow a portable counterpart. The bindgen trees especially: how do you provide a portable equivalent of `provider::DynlinkProvider::instantiate` that returns a portable-instance handle instead of a wasmtime one?
- The abstraction's `HostImports` shape only models the host-installed-imports side of what datalink-dynlink does. Provider-lifecycle (compile + store + invoke) needs abstraction growth (provider-store coherence, cross-invoke resource ownership, WASI preopen + network configuration for provider stores).
- Two sets of tests to maintain; two sets of docs; two sets of consumer guidance.
- No consumer today is asking for the portable side — the Phase 4-preflight discipline is "don't build until a workload asks."

**Effort:** substantial; more than D1 in raw code volume (double API), less in ripple (existing peers unaffected).

### D3 — Accept as a wasmtime-native peer-distribution crate

Same architectural framing that Phase 4.7.b applied to wasmos-component-manager and Phase 4.6.a applied to wasmos-girder-continuity: `datalink-dynlink` IS wasmtime-native by design of the ecosystem. It's a shared wasmtime host implementation of a specific WIT interface, using wasmtime's `bindgen!` compile-time codegen; consumers embed its wasmtime-shaped output into their own wasmtime-shaped hosts.

**Wasmos-side implication:** none. The wasmos workspace has zero source-code use of `datalink_dynlink::` — the `[patch]` block at `Cargo.toml:879-881` is identity-coherence plumbing, not consumption. There's nothing on wasmos-side to reclassify or drain; `datalink-dynlink` is not on `MIGRATION_EXCEPTIONS` and never was (it's a peer repo).

**Documentation-only landing:** add a design note (this file, once decided) documenting that datalink-dynlink is out of scope for the ADR-0029 abstraction workstream — a wasmtime-native peer distribution crate analogous to `girder-runtime` (Phase 4.6.a G2) and `wasmos-runtime` root (Phase 4.8). The escape hatch is the same trigger as those: a concrete non-wasmtime consumer with actual demand for portable dlopen. Until that trigger fires, the crate stays what it is.

**Costs:**
- Ducklink + sqlink stay on wasmtime's version cycle for their compose-dynlink surface. Cross-repo coordination cost for wasmtime bumps continues to exist on that specific axis (though it's already been paid — the three git revs and the `[patch]` block are the existing coordination artifact).
- A future non-wasmtime consumer (WAMR-based ducklink, browser-based sqlink) would need to either drive Option D1 (rewrite) or Option D2 (additive) at that point, rather than getting it "for free" from a completed Phase 6.2 today.

**Effort:** documentation landing only. Zero code.

## Recommendation

**D3 — accept as wasmtime-native peer-distribution crate.**

Same reasoning as Phase 4.7.b (component manager) and Phase 4.6.a G2 (girder-continuity):

1. **Architectural honesty.** Datalink-dynlink IS an installer of wasmtime linker imports for a specific WIT world, plus a wasmtime-Store-owning provider lifecycle engine. Its `#[macro_export]` codegen pattern and its four bindgen surfaces are wasmtime-shaped by design of the ecosystem, not incidentally. The crate isn't hiding wasmtime under a portable interface it hasn't gotten around to writing; it's exposing wasmtime as its interface deliberately.

2. **Phase 4-preflight discipline.** No consumer today is asking for portable dlopen. Both existing consumers (ducklink, sqlink) embed the wasmtime-shaped API deeply — including public re-exports (`pub use datalink_dynlink::AsyncInstance as ComposeInstance` in sqlink). "Don't build until a workload asks" applies.

3. **Wasmos-side cost is zero.** No wasmos code uses `datalink_dynlink::*`. The `[patch]` block is identity-coherence plumbing; it stays regardless of disposition.

4. **Escape hatch remains open.** If a real non-wasmtime consumer appears (WAMR-based ducklink, browser sqlink, an out-of-repo dlopen consumer against `wasmos-runtime-api`), D1 or D2 can be revisited then — with the concrete consumer's shape informing the design instead of hypothesizing it.

5. **The reclassification pattern is established.** Phase 4.7.b + Phase 4.6.a G2 + Phase 4.8 all applied the same framing to analogous crates (wasmos-component-manager, girder-continuity, wasmos-runtime root). Datalink-dynlink is the peer-repo continuation of that pattern; treating it differently would be inconsistent.

Options D1 and D2 stay on the shelf as **Phase 6.2.c** — a hypothetical future landing gated on a concrete non-wasmtime consumer with actual demand. The trigger is the same one Phase 4.7.b named: a real embedder (WAMR, browser, out-of-repo) that wants to run `datalink-dynlink` against `wasmos-runtime-api` rather than wasmtime directly.

## Landing plan (if D3 selected)

Small documentation commit on the wasmos side:

1. **This design doc lands as-is** (already reflects the recommendation).
2. **ADR-0029 update** — add a Phase 6.2 entry to `docs/adr/ADR-0029-runtime-abstraction-wasmtime-versioning.md` naming datalink-dynlink alongside girder-continuity as a "peer-repo runtime distribution crate we accept as wasmtime-native by design." Link to this design doc.
3. **No code changes.** No wasmos-side crate is modified; `MIGRATION_EXCEPTIONS` and `ADAPTER_ALLOWLIST` are unaffected (datalink-dynlink was never on either — it's a peer repo).
4. **Memory update** — reflect the disposition decision in the ADR-0029 memory file.

Estimated landing size: ~40 lines total across the ADR + memory update. This design doc is the substantive artifact.

## What this doesn't foreclose

- **Datalink-contract stays migrated.** Phase 6.1b landed the isolation win for the *contract-guard* surface, which is genuinely portable (`imported_instance_names` was the smallest api growth needed). That win stands regardless of D3 for datalink-dynlink; the two are separate crates with separate coupling shapes.

- **Ducklink / sqlink can still incrementally migrate.** Their compile-side + instantiate-side migration (Phase 6.1c hypothesized) is independent of datalink-dynlink's disposition. If ducklink adopts `wasmos-runtime-api` for compilation but keeps datalink-dynlink for the dlopen surface, that's a valid intermediate state — the dlopen surface would need wasmtime types at the seam, which is fine because ducklink is a runtime-host-category consumer.

- **A future Phase 6.2.c can revisit.** The recommendation is not "never portable" — it's "not now, absent a concrete consumer." The design doc for Phase 6.2.c would inherit sections 1-4 of this doc and revisit sections 5-6 with the concrete consumer's shape as input.

---

## Concrete D1 plan (executes 6.2.b through 6.2.e)

This section supersedes the "Three options" + "Recommendation" +
"Landing plan (if D3 selected)" sections above. Sections 1-4 remain
authoritative recon facts.

### Per-surface migration mapping

| Current (`datalink-dynlink`, wasmtime) | New (`datalink-dynlink`, wasmos-runtime-api) |
|---|---|
| `wasmtime::Engine` field | `Arc<SelectedRuntime>` (from `wasmos-runtime-select`) |
| `wasmtime::component::Component` (compiled) | `CompiledComponent` |
| `wasmtime::Store<S>` per provider | `Instance` (opaque; owns its store internally) |
| `wasmtime::component::Linker<T>` install | `HostImports::new().register("compose:dynlink/linker", Arc::new(backend))` |
| Four `bindgen!` trees | Hand-written `impl HostCall for ComposeDynlinkLinkerBackend` — dispatches on `method: &str` (resolve-by-id, resolve-by-digest, invoke, drop) with args as `Vec<Value>`. Two impls total (sync-flavor + async-flavor Arc<dyn HostCall> — the abstraction's `HostCall` trait is `async fn call(...)` so one shape covers both). |
| `#[macro_export] impl_datalink_dynlink_host!(ty, backend, bridge_accessor)` | Delete. Consumers construct `HostImports::new().register(...)` at call site. |
| `#[macro_export] impl_datalink_dynlink_async_host!(...)` | Same — delete. |
| `Resource<Instance>` / `Resource<AsyncInstance>` opaque handle | `Value::Resource { store_id, handle_id }` — abstraction's id-mediated indirection (Phase 5.2 R2). Backend keeps `HashMap<u64, ProviderHandle>` keyed by handle_id; the store_id is provided by the adapter's `AdapterHostState`. |
| `DynLinkBridge<B>` + `AsyncDynLinkBridge<B>` internal ResourceTable | Backend impl owns a `HashMap<u64, B::Handle>` directly + a monotonic `next_handle_id: u64`. The store-id guard is enforced by the adapter's marshal layer (as with all Value::Resource today). |
| `ProviderRegistry::new(engine: Engine)` | `ProviderRegistry::new(runtime: Arc<SelectedRuntime>)` |
| `Component::from_binary(&engine, &bytes)` | `runtime.compile_component(ComponentSource::Bytes { bytes, name })` |
| `wasmtime::component::Instance::instantiate` | `runtime.instantiate(&compiled, &ExecutionContext::new().with_wasi(env).with_host_imports(imports))` |
| Provider `endpoint.call_handle(&mut store, method, payload)` | `instance.call_export("compose:dynlink/endpoint#handle", vec![Value::String(method.into()), Value::List(payload_bytes_as_value_u8)])` — returns `Vec<Value>`; extract the returned bytes similarly. |
| `wasmtime::Result<()>` in public fns | `RuntimeResult<()>` |
| `imports_linker(engine, component) -> bool` | `component.imported_instance_names().iter().any(|n| n.starts_with("compose:dynlink/linker"))` — reuses Phase 6.1 surface directly. |
| `HasSelf<T>` + `HasData` | Delete. Not applicable to the runtime-registered `Arc<dyn HostCall>` shape. |
| `define_missing_imports_as_traps` custom helper | Delete or move to the adapter side. This was a workaround for wasmtime's stock impl; the abstraction's `HostImports` doesn't need it (unregistered imports simply fail at instantiate with a clean `MissingImport` error). |
| `FsPerms::ReadWrite` (lib.rs:962, :1389) | `Preopen { read_only: false, ... }` in `WasiEnvironment::preopens` (already portable). |
| `reentrant.rs` — private bindgen + `wasi:cli/run` driver + streaming CLI capture + deterministic-mode gate | Rewrite as a second `Arc<dyn HostCall>` implementation (or a bigger orchestration type) that composes: HostImports + a set of `sqlite:extension/cli-*` HostCall impls for the streaming capture + `Instance::call_wasi_command` for the `wasi:cli/run` driver. Same shape, different primitives. |

### Passing bytes through Value

The abstraction models `list<u8>` as `Value::List(Vec<Value::U8(_)>)`
today. For the dlopen payload (potentially large — provider bytes,
compressed data), that's a per-byte `Value::U8` allocation. **This
is the primitive gap that Phase 6.2.b needs to close.** Options:

- **B1** Add a `Value::Bytes(Bytes)` variant to the api (mirrors `bytes::Bytes` zero-copy handoff). Adapter marshals to/from `Val::List(Vec<Val::U8>)` (structural equivalence to `list<u8>`). Small api growth; clean payload story.
- **B2** Extend `HostCall::call` to accept a side-channel `payload: Bytes` alongside `args: Vec<Value>` — decouples the WIT typed args from the byte payload.
- **B3** Keep `Value::List(Vec<Value::U8(_))` — accept the per-byte allocation. Only acceptable if payloads are always small (they aren't; datalink-dynlink handles arbitrary provider bytes).

Recommend **B1**. Rationale: parallels `ComponentSource::Bytes`'s
zero-copy pattern; matches the WIT type layer 1:1 (`list<u8>` IS
a byte string); consumer usage is `Value::Bytes(payload.clone())`
which is a refcount bump.

### Phase 6.2.b — abstraction growth (wasmos side)

Anticipated additions to `wasmos-runtime-api` (recon in 6.2.b will
confirm; may be smaller):

1. **`Value::Bytes(Bytes)` variant.** With `Value::kind() = "bytes"`; adapter marshals to `Val::List(Vec<Val::U8>)` on the way out (structural), lifts from `Val::List` when every element is `Val::U8` on the way in (heuristic). Adds one variant to `Value`, ~30 lines total across api + both adapters + one conformance check.

2. **HostCall dispatch by method name.** The current `HostCall::call(&self, method: &str, args: Vec<Value>) -> RuntimeResult<Vec<Value>>` already dispatches by method — the backend impl matches on `method` in its body. Confirm this pattern works cleanly for compose:dynlink/linker's four methods; the `HostCall` docs suggest yes.

3. **Cross-invocation state on `HostCall` impls.** Already fine — `HostCall` is `Arc<dyn HostCall>`, so any state lives inside the impl behind the Arc. Backend keeps its `HashMap<u64, ProviderHandle>` there.

4. **Instance handle identity across `Value::Resource` for the opaque instance.** Recon: verify that Value::Resource passes cleanly across `HostCall::call` boundaries when the backend receives it as an arg and returns it. Phase 5.2's marshal path already supports this in the abstract; confirm for the specific dispatch shape.

5. **Provider component compile + instantiate under a HostImports-empty
   context.** Providers don't import compose:dynlink/linker themselves
   (they export compose:dynlink/endpoint) — verify the abstraction
   handles the empty-HostImports instantiate path. Should already
   work per Phase 2b.

### Phase 6.2.c — datalink-dynlink rewrite (datalink side)

Full crate rewrite. Rough shape:

```rust
// datalink-dynlink/src/lib.rs — post-rewrite

use std::sync::Arc;
use wasmos_runtime_api::{CompiledComponent, HostCall, HostImports, Instance, RuntimeResult, SelectedRuntime, Value};

/// The compose:dynlink/linker host implementation. One `Arc<dyn HostCall>`
/// per bridge instance; registers on a HostImports at the interface name
/// "compose:dynlink/linker". Handles four methods:
///   - resolve-by-id(id: string) -> instance
///   - resolve-by-digest(digest: list<u8>) -> instance
///   - invoke(self: instance, method: string, payload: list<u8>) -> list<u8>
///   - drop(self: instance) -> ()
pub struct DynLinkBridge<B: ProviderBackend> {
    backend: Arc<B>,
    handles: parking_lot::Mutex<HandleTable<B::Handle>>,
}

pub trait ProviderBackend: Send + Sync + 'static {
    type Handle: Clone + Send + Sync + 'static;
    fn resolve_by_id(&self, id: &str) -> RuntimeResult<Self::Handle>;
    fn resolve_by_digest(&self, digest: &[u8]) -> RuntimeResult<Self::Handle>;
    fn invoke(&self, handle: &Self::Handle, method: &str, payload: Bytes) -> RuntimeResult<Bytes>;
    fn on_drop(&self, _handle: &Self::Handle) {}
}

#[async_trait]
impl<B: ProviderBackend> HostCall for DynLinkBridge<B> {
    async fn call(&self, method: &str, args: Vec<Value>) -> RuntimeResult<Vec<Value>> {
        match method {
            "resolve-by-id" => { /* extract String, call backend, register handle, return Value::Resource */ }
            "resolve-by-digest" => { /* extract Value::Bytes, call backend, register handle, return Value::Resource */ }
            "invoke" => { /* extract Value::Resource + method + Value::Bytes, lookup handle, dispatch */ }
            "drop" => { /* extract Value::Resource, drop from handle table */ }
            other => Err(RuntimeError::MissingImport(format!("compose:dynlink/linker.{other} not implemented"))),
        }
    }
}

pub struct ProviderRegistry {
    runtime: Arc<SelectedRuntime>,
    providers: parking_lot::Mutex<HashMap<String, ProviderEntry>>,
    // ...
}

pub struct ResidentBackend { registry: ProviderRegistry }

impl ProviderBackend for ResidentBackend {
    type Handle = ResidentHandle;
    // resolve → compile-if-missing + instantiate-once + return handle
    // invoke → route through Instance::call_export on the resolved instance
    // ...
}
```

The async flavor collapses into the sync one — `HostCall::call` is
already `async fn`, so there's no need for a separate
`AsyncProviderBackend` / `AsyncDynLinkBridge`. Callers who want
sync-flavor blocking wrap in `tokio::runtime::Handle::block_on`.

**Test strategy:** the crate's 8 prebuilt `.wasm` fixtures at
`tests/fixtures/` continue to serve as end-to-end validation. The
one integration test at `tests/reentrant_streaming.rs` migrates to
the new API surface.

**Drain check:** `cargo tree -p datalink-dynlink | grep -c wasmtime`
must return 0. This is the Phase 6.2.c exit criterion.

### Phase 6.2.d — ducklink migration (ducklink side)

`~/git/ducklink/crates/ducklink-runtime/` and
`~/git/ducklink/native-extension/ducklink/runtime/` both migrate:

- Drop `pub use datalink_dynlink;` — replace with targeted
  re-exports of the new abstraction-shaped types (`DynLinkBridge`,
  `ProviderBackend`, `ProviderRegistry`, `ResidentBackend`).
- Drop `pub type DynLinkBridge = datalink_dynlink::DynLinkBridge<ResidentBackend>;`
  — the type is now generic over Backend + parametric-agnostic.
- Replace `impl_datalink_dynlink_host!(...)` expansions with
  `HostImports::new().register("compose:dynlink/linker", Arc::new(bridge))`.
- Bump the datalink-dynlink git-rev pin to the post-rewrite commit.
- Verify ducklink test suite green.

Bounded to the compose_dynlink module — the rest of ducklink is
out of scope for this phase (it has its own wasmtime coupling
elsewhere that's a separate migration).

### Phase 6.2.e — sqlink migration (sqlink side)

`~/git/sqlink/host/` — biggest of the three.

- Drop `pub use datalink_dynlink::async_bindings::{compose, sys};`
  — the bindgen trees don't exist anymore.
- Drop `pub use datalink_dynlink::AsyncInstance as ComposeInstance;`
  — the opaque handle is Value::Resource now.
- Rewrite the three `impl_datalink_dynlink_async_host!` expansions
  (host/src/compose_provider.rs:618, :694, host/src/lib.rs:4477) as
  three `Arc<dyn HostCall>` registrations.
- Bump the datalink-dynlink git-rev pin.
- Verify sqlink test suite green.

Ripple: sqlink consumers that touched `ComposeInstance` in their
own signatures need to migrate to `Value::Resource`. Grep sqlink
consumers as part of this phase.

## Risk register

| Risk | Mitigation |
|---|---|
| Ducklink or sqlink test suite reveals abstraction gaps mid-migration | Land phases 6.2.b + 6.2.c first; test extensively at each step. Any surfaced gap becomes a 6.2.b addendum. |
| Value::Bytes marshalling has a corner case that breaks the compose payload path | Adapter unit tests (following the Phase 5.3 pattern) exercise round-trip explicitly before any real payload flows. |
| Cross-store handle safety for provider instances | Value::Resource's store_id guard (Phase 5.2) already catches this. Confirm test coverage. |
| The reentrant module's deep nested reentrancy needs primitives the abstraction doesn't have | Isolated risk — the reentrant module is used only by one integration test. If it doesn't port cleanly, defer as a separate phase and land 6.2.c without it (keep the crate wasmtime-clean but not full-featured). |
| Third-party consumers we don't know about | User has confirmed ducklink + sqlink are the only ones. If a third surfaces during migration, revert and re-scope. |
| Multi-session execution — session boundaries between 6.2.c and 6.2.d could leave the ecosystem incoherent (datalink-dynlink migrated, ducklink still on old API) | Keep the datalink migration on a branch until 6.2.d + 6.2.e are ready to merge together. Wasmos's [patch] block already provides the coherence mechanism; keep it pointing at the old datalink-dynlink until the whole ecosystem is ready to move. |

## Success criterion

`cargo tree -p datalink-dynlink | grep -c wasmtime` returns 0 AND
`cargo tree -p ducklink-runtime | grep -c wasmtime` shows only
wasmtime deps that come from ducklink-runtime's own direct usage
(not through datalink-dynlink) AND same for sqlink-host. When
wasmtime 49 ships, none of the three peers has to bump their
datalink-dynlink dependency in coordination with the wasmtime major.
That's the ADR §48 success criterion realized against a real
cross-repo consumer chain.
