# Phase 6.2.d — ducklink migration to datalink-dynlink v0.2.0

**Status:** design + recon, 2026-08-29.
**Blocks:** datalink-dynlink v0.2.0 merge to datalink main (breaking API change; ducklink must migrate first).
**Preceded by:** [Phase 6.2 disposition](./phase-6-2-datalink-dynlink-disposition.md), [Phase 6.2.b.2 fresh-host-resource](./phase-6-2-b-2-fresh-host-resource.md).

## The gap

Datalink-dynlink v0.2.0 (on branch `runtime-abstraction-adr-0029-dynlink-rewrite`,
datalink commit `1082f3e`) replaces the wasmtime bindgen API with a
`HostImports`-based one:

- **OLD (v0.1.x):** `impl_datalink_dynlink_host!(StoreTy, Backend, accessor)`
  macro expands to wasmtime `Host` + `HostInstance` trait impls on the
  consumer's store type. Registered on a wasmtime `Linker` via
  `add_to_linker`.

- **NEW (v0.2.0):** `install_host_imports(host_imports, Arc::new(backend))`
  registers the bridge as an `Arc<dyn HostCall>` on a
  `wasmos-runtime-api::HostImports`. Requires the consumer's compile
  + instantiate path go through `wasmos-runtime-api`.

Ducklink today integrates at the wasmtime linker level (native
runtime host with `wasmtime::Engine` + `wasmtime::Store<Ty>` +
`wasmtime::component::Linker<Ty>`). To consume datalink-dynlink
v0.2.0, ducklink must move its component-compile + component-
instantiate paths onto `wasmos-runtime-api::Runtime`.

## Coupling density

Wasmtime call-site count (via `grep -cE 'wasmtime::|Component::|Engine::|Store::|Linker::|WasiCtx|ResourceTable'`):

| File | count |
|---|---|
| `crates/ducklink-runtime/src/extension.rs` | 64 |
| `crates/ducklink-runtime/src/lib.rs` | 22 |
| `crates/ducklink-runtime/src/compose_dynlink.rs` | 7 |
| `crates/ducklink-runtime/src/contract_guard_bridge.rs` | 5 |
| `crates/ducklink-host/src/lib.rs` | 120 |
| `crates/ducklink-host/src/driver_exec.rs` | 15 |
| `crates/ducklink-host/src/cron_cli.rs` | 8 |
| `crates/ducklink-host/src/handler.rs` | 6 |
| others (misc) | ~10 |

**Total: ~260 wasmtime references across ducklink's public surface.**
Most of these are runtime-host category (native `wasmtime::Store`
construction, `wasmtime::Config` tuning, `wasmtime::component::Linker`
composition) — genuinely wasmtime-shaped work that has to be moved
en bloc to the abstraction, not surgically replaced.

## Ducklink's public API blast radius

Public fns taking wasmtime types by reference (external ducklink
consumers pass these):

- `ducklink_runtime::load_component_with_dynlink(engine: &Engine, component: &Component, ...)` — production loader.
- `ducklink_runtime::component_contract_major(engine: &Engine, component: &Component) -> Option<u64>` — Phase 6.1b bridged wrapper.
- `ducklink_runtime::component_contract_version(engine: &Engine, component: &Component) -> Option<(u64, u64)>` — same.
- `ducklink_runtime::check_component_contract(engine: &Engine, component: &Component, ext_name: &str) -> wasmtime::Result<()>` — same.

The contract-guard wrappers were preserved unchanged in Phase 6.1b
via `contract_guard_bridge.rs`. Their signatures stay
wasmtime-shaped forever unless migrated separately.

`load_component_with_dynlink` is the production loader — external
callers (dot-command runner, extension registry, at5 intercept
path) invoke it with wasmtime types. Migrating its signature means
migrating every caller.

## Three phased sub-landings

Rather than one big-bang migration, split ducklink's compose:dynlink
consumption into three sub-phases:

### 6.2.d.1 — DynState (the standalone dlopen test path)

`compose_dynlink.rs::DynState` is documented as "the standalone
dlopen test store." It has ONE consumer — presumably an integration
test. Migrating it independently proves the pattern works without
touching the production ExtensionStoreState + DotcmdState paths.

Scope:
- Rewrite `compose_dynlink.rs` to use `wasmos-runtime-api::Runtime` +
  `install_host_imports` instead of `impl_datalink_dynlink_host!`.
- DynState becomes an abstraction consumer.
- Its test switches to the abstraction-based compile+instantiate path.
- Ducklink-runtime's `pub use datalink_dynlink;` re-export stays;
  the wasmtime-shaped API is still exported for ExtensionStoreState +
  DotcmdState (which don't migrate yet).

**Problem:** datalink-dynlink v0.2.0 doesn't have the old API
anymore. Either ducklink keeps datalink-dynlink at v0.1.x (blocking
merge), OR datalink-dynlink v0.2.0 also ships v0.1.x-compat shims
(complicating the abstraction).

**Resolution:** neither. 6.2.d.1 requires committing to migrate ALL
of ducklink's compose:dynlink consumers to the new API together. If
we do 6.2.d.1 alone, ducklink stays broken.

So 6.2.d must be all-or-nothing.

### 6.2.d.2 — ExtensionStoreState migration (the production loader)

`extension.rs::ExtensionStoreState` + `load_component_with_dynlink`
+ their macro expansion. This is where the bulk of the wasmtime
coupling lives (64 refs in extension.rs).

Scope:
- Migrate `load_component_with_dynlink`'s signature from
  `(engine: &Engine, component: &Component, ...)` to
  `(runtime: Arc<dyn Runtime>, component: &CompiledComponent, ...)`.
- Replace the `impl_compose_dynlink_host!` macro expansion with a
  runtime `install_host_imports` call in the loader.
- Update all callers of `load_component_with_dynlink` in ducklink-
  runtime + ducklink-host (line 5978 in extension.rs is one; expect
  ~5-10 more).

Requires ducklink-host's own instantiate path to also migrate —
since it feeds ExtensionStoreState to a wasmtime Store.

### 6.2.d.3 — DotcmdState migration (dot-command runner)

`ducklink-host/src/lib.rs:1244` — `impl_compose_dynlink_host!(DotcmdState, ...)`.
Ducklink-host has 120 wasmtime refs in lib.rs alone; DotcmdState is
one piece of the puzzle.

Scope: same shape as 6.2.d.2 but for the dot-command path.

## Estimated effort

- **6.2.d.1 alone:** 1-2 sessions, but blocks datalink merge (see above).
- **6.2.d.2:** 3-4 sessions. Migrating `load_component_with_dynlink`
  + all callers + verifying the extension-load flow still works.
- **6.2.d.3:** 2-3 sessions. Dot-command runner migration.

**Full 6.2.d: ~6-9 sessions of focused work in the ducklink repo.**
This is a genuine ducklink refactor — the runtime-host layer of
ducklink moves from wasmtime-native to wasmos-runtime-api-consumer.

## Alternative dispositions (for consideration)

**D1. Accept as long-term ducklink refactor.** Land datalink-dynlink
v0.2.0 branch as the target; ducklink migrates on its own schedule
across the estimated 6-9 sessions. Keep datalink-dynlink v0.1.x on
datalink main until 6.2.d completes. Wasmos meanwhile continues
using v0.1.x via [patch].

**D2. Ship datalink-dynlink v0.2.0 alongside v0.1.x on datalink main.**
Rename to `datalink-dynlink-wasmos` (or `datalink-dynlink` at 0.2.0
in a NEW crate directory). Both live on datalink main. Ducklink
migrates piecewise, opting-in per-callsite. Old crate deprecated
once all consumers migrate.

**D3. Retreat to Phase 6.2.b + 6.2.b.2 + 6.2.b.3 as the wasmos
deliverable, defer 6.2.c-e.** Wasmos abstraction has every
primitive needed. Peer repos migrate on their own timing when a
concrete need arrives. Datalink-dynlink v0.2.0 branch stays as a
proof-of-concept + reference implementation.

## Recommendation

**D3.**

The wasmos-side ADR-0029 goal — a wasmtime-independent runtime
abstraction with every primitive external consumers need — is
COMPLETE as of Phase 6.2.b.3. Datalink-contract migrated (Phase
6.1b). Datalink-dynlink v0.2.0 exists as a reference (branch).
Consumer refactoring at ducklink + sqlink scale is genuinely large
per-repo work; forcing it as a single continuous workstream is not
the right posture. Better: mark the wasmos side complete, publish
the reference migration (datalink-dynlink v0.2.0 branch), and let
downstream consumers pull the trigger when their own priorities
align.

Rationale:
1. **The abstraction is proven.** Deep-harness.wasm end-to-end via
   HostImports + auto-registered resource types + fresh-host-resource
   creation + rep recovery. Not hypothesized — landed + tested.
2. **The consumer-migration path is documented.** This design +
   the Phase 6.2 disposition + the datalink-dynlink v0.2.0 branch
   are the reference for how any peer repo migrates.
3. **Cross-repo refactoring belongs to the consumer team's
   priorities.** Wasmos leading the ducklink refactor from the
   outside isn't sustainable; ducklink's own maintenance schedule
   should drive it.

**Alternative if D3 is rejected:** commit to full 6-9 session
ducklink migration in a dedicated workstream. Not appropriate for
mid-session pickup — needs its own scoped runway.

## Handoff artifacts (for whichever path lands)

- **datalink-dynlink v0.2.0** on branch
  `runtime-abstraction-adr-0029-dynlink-rewrite` at datalink commit
  `1082f3e` (github.com/tegmentum/datalink). Includes rewrite +
  Phase 6.2.b.3 consumer update. `cargo tree | grep -c wasmtime = 0`.
- **Wasmos abstraction primitives** landed on wasmos main tip
  `0eb1ad1`: HostImports, HostCall, HostCallContext (with
  new_host_resource + resource_rep), Value::Resource, Value::Bytes,
  imported_instance_names, auto-registered resource types on
  HostImports interfaces.
- **Design references:** Phase 6.1 (component metadata), Phase 6.2
  (dynlink disposition + concrete D1 plan), Phase 6.2.b.2 (fresh
  host resource), Phase 6.2.b.3 (rep recovery — this doc).
