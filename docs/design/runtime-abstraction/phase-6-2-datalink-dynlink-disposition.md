# Phase 6.2 — `datalink-dynlink` disposition: design

**Status:** design ready for disposition, 2026-08-29.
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
