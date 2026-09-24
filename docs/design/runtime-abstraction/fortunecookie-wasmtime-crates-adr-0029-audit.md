# FortuneCookie `-wasmtime` crates: ADR-0029 audit + migration plan

**Date opened:** 2026-09-23
**Status:** **COMPLETE** — all four crates migrated 2026-09-23.
**Anchors:** ADR-0029 §Phase 6.6 (`#[host_iface]` macro),
`docs/design/runtime-abstraction/api-surface-discipline.md`,
`docs/design/runtime-abstraction/phase-6-8-wasm-cm-recon.md`
(the analogous migration for `wasm-cm/hosts/wasmos-cm`).

## Closing summary

All four FortuneCookie `-wasmtime` crates now conform to ADR-0029.
`fc-broker-attenuation-host`, `fc-broker-fs-host`, and
`fc-broker-http-host` landed earlier the same day
(`05f78e76`/`ffa3300b`/`2186e7cc`+`b00c8027`). The remaining crate,
`fc-runtime-wasmtime-v48`, closed its arc through six slices:
grants/registry/signatures/state-cleanup (Slices 1–4), all five guest
exports on raw `Func::call` (Slice 5, `2068e0c3` + `5faed0ad`), and
`wasmtime::component::bindgen!` fully retired (Slice 6, `6ceea918`).
Slice 6 required two additions to `wasmos-runtime-wasmtime-*`
(`InstalledResources::mint_resource_any` and
`install_host_call_multi`) mirrored across the v46 sync, v48 sync,
and v48 async bridges (`4c69b8fe`). Both additions are
runtime-agnostic and generally useful — see the
`_(wasmos-api additions Slice 6)_` row below for the justification
that satisfied the "secure + generally useful, not fc-specific" bar.

The per-crate audit table below is preserved as the historical
record of what was migrated and how; the "In progress" rows are
resolved by the "landed" rows above them.

## Background

Four FortuneCookie crates carry `-wasmtime` in their names and
depend on the `wasmtime` crate directly:

- `fc-runtime-wasmtime`
- `fc-broker-attenuation-wasmtime`
- `fc-broker-fs-wasmtime`
- `fc-broker-http-wasmtime`

Each of these uses `wasmtime::component::bindgen!` to generate
host trait bindings. That is exactly the pattern ADR-0029 forbids:
FortuneCookie crates must go through
`wasmos_runtime_api::#[host_iface]` + adapter install paths and
never `wasmtime::bindgen!` directly. The pattern was already
demonstrated at `wasm-cm/hosts/wasmos-cm` — a runtime-independent
CM host binding that replaced a bindgen! site with
`#[host_iface]` + `WitBridge` derives across four sessions.

## Per-crate audit

Numbers surveyed 2026-09-23. `src/*.rs` line count + count of
symbol occurrences matching
`wasmtime::.*bindgen!|wasmtime_wasi|wasmtime::component::bindgen|wasmtime::Store|wasmtime::Engine`.

| Crate | src LOC | wasmtime touchpoints | `bindgen!` sites | Depth | External consumers |
|-------|---------|----------------------|------------------|-------|--------------------|
| ~~`fc-runtime-wasmtime`~~ → `fc-runtime-wasmtime-v48` | ~~4875~~ (~2400 post-Slice-6) | ~~65~~ (only wasmtime::Store/Engine/Component/Val remain, at the executor boundary) | **0** | **LANDED 2026-09-23** — `wasmtime::component::bindgen!` fully retired. Every guest-facing interface (grants/registry/signatures/context) installs via the wasmos sync-bridge resource path; every role export (verify/produce/explain/delegate/authorize) invokes via raw `Instance::get_export` + `Func::call`. | fc-cli-daemon, fc-admission-component-tests, phase6_exports tests |
| _(rename landed 2026-09-23)_ | | | | Renamed to `fc-runtime-wasmtime-v48` to match the `wasmos-runtime-wasmtime-v48` engine-adapter naming pattern. |
| _(fc-runtime-host slices 1–3 landed 2026-09-23)_ | | | | Runtime-neutral home for the FortuneCookie sibling-package host traits landed as a new crate `fc-runtime-host`. Four interfaces ported via `wasmos_runtime_api::#[host_iface(sync)]`: `fortunecookie:authorization/grants@0.1.0` (grants: 2 methods, commit `5c98903a`), `fortunecookie:broker/registry@0.1.0` (registry: 2 methods, same commit), `fortunecookie:evidence/signatures@0.1.0` (signatures: 9 methods with FC-0006 IANA hash dispatch, commit `db56363d`), `fortunecookie:types/context@0.1.0` (ctx resource: 8 methods + drop, per-ctx side table, commit `30cb1f18`). Integration test proves all four compose cleanly into a `HostImports` (commit `09eb1fea`). |
| _(Slice 4a–4d landed 2026-09-23)_ | | | | 3 of 4 FortuneCookie sibling-package interfaces now route through `fc-runtime-host` at guest-call time via `sync_bridge::install_stateless_host_call` (registry/signatures/grants). bindgen! world switched to a narrower `verifier-runtime-lite`; the `impl wit_registry::Host` + `impl wit_signatures::Host` + all their bridge helpers deleted; `impl wit_grants::Host` kept as `unreachable!()` stub (authorizer WIT `use grants.{...}` transitively requires the trait; `linker.allow_shadowing(true)` lets wasmos install override at runtime). WasmtimeHost's field list collapsed from 10 to 4 (only what bindgen `HostCtx` still reads). Slice 4d unblocked by proving fc-runtime-host's `Constraint` variant works with single-field-tuple wrappers (`Case((K, V))`) — WitVariant DID support tuple-payload cases all along; the earlier fc-broker-attenuation-host "named-record indirection" workaround was unnecessary and has been retrofitted. |
| _(Slice 4c → Slice 5 → Slice 6 landed 2026-09-23)_ | | | | Slice 4c documented empirically that `install_context_via_wasmos` compiles but ctx methods DO NOT route through the wasmos handler under install-and-shadow — wasmtime tracks resource-method dispatch by `ResourceType` identity, so bindgen's `ResourceType::host::<Ctx>()` and wasmos's `ResourceType::host_dynamic(disc)` were different keys with no chain. Slice 5 (`715756d7`, `2068e0c3`, `5faed0ad`) migrated all five guest exports (verify/produce/explain/delegate/authorize) off bindgen's typed wrappers onto raw `Instance::get_export` + `Func::call`, with a new `crate::values` module (~700 LOC) lifting canonical-ABI `Val` directly into native types. Slice 6 (`6ceea918`) then **retired `wasmtime::component::bindgen!` entirely**: `prepare_pre` now builds an `Arc<CtxHost>`, `register_component` allocates the ctx rep, and the ctx `ResourceAny` is minted through a new `InstalledResources::mint_resource_any` helper on the wasmos sync-bridge. WasmtimeHost pruned to `table` + `wasi_ctx` only. |
| _(wasmos-api additions Slice 6)_ | | | | Two secure + generally useful additions to `wasmos-runtime-wasmtime-v48::sync_bridge_resource` (mirrored to v46 sync + v48 async in commit `4c69b8fe`): (a) `InstalledResources { mint_resource_any(name, rep, store) }` lets callers construct host-owned `ResourceAny` values whose type identity matches the bridge's registrations — needed by any host that seeds a resource for the guest (executor-owned ctx, per-invocation state handles). (b) `install_host_call_multi(iface_names, handler)` installs one handler across multiple interface aliases with shared resource-type identity — covers WIT shim re-exports and cycle-break shim interfaces. Neither is FortuneCookie-specific. |
| ~~`fc-broker-http-wasmtime`~~ | ~~2956~~ | ~~24~~ | ~~1~~ | **LANDED 2026-09-23** as `fc-broker-http-host` (narrow FC-0011 facade via wasmos-runtime-api). The wasi:http/types variant (`wasi_http.rs`, 857 LOC) and its sole consumer (a pre-existing broken example, `broker-http-wasi-cookie`) were **removed** rather than migrated — the wasi:http interposition intrinsically requires interoperating with `wasmtime_wasi_http::p2::bindings` resource types, which is out of scope for `#[host_iface]` today. When a use case for a wasi:http-typed broker resurfaces, it will land through a wasi:http-aware extension of `wasmos-runtime-api` (its own arc). Old crate + example removed. | ~~none (only the broken example)~~ |
| ~~`fc-broker-fs-wasmtime`~~ | ~~2116~~ | ~~2 (src) + tests~~ | ~~1 (small surface)~~ | **LANDED 2026-09-23** as `fc-broker-fs-host` (resource marshaling via `#[derive(HostResourceType)]` + side table); old crate removed | ~~none in-tree~~ |
| ~~`fc-broker-attenuation-wasmtime`~~ | ~~891~~ | ~~2 (src) + tests~~ | ~~1 (small surface)~~ | ~~**thin bindings**~~ — **PILOT LANDED 2026-09-23** as `fc-broker-attenuation-host`; old crate removed | ~~**none in-tree**~~ |

## Root cause

Every one of the four `-wasmtime` crates today uses:

```rust
#[allow(missing_docs)]
mod generated {
    wasmtime::component::bindgen!({
        world: "…",
        path: "wit",
        imports: { default: trappable },
    });
}
```

That single `bindgen!` invocation produces a wasmtime-typed host
trait signature every host implementer must live with. Every
consumer that would want to run these bindings on WAMR, on a
browser JSPI adapter, or on a future wasmos-only edge runtime
pays for that bake-in even though the host code they write is
runtime-independent.

## Migration blueprint (per `wasm-cm/hosts/wasmos-cm` precedent)

For each `-wasmtime` crate, the migration replaces the bindgen
site with runtime-independent wasmos primitives:

1. **WIT record / variant types** →
   `#[derive(WitRecord)]` / `#[derive(WitVariant)]` — auto-marshal
   to/from `wasmos_runtime_api::Value` via `WitBridge`.
2. **WIT resources** →
   `#[derive(HostResourceType)]` zero-sized markers. Trait methods
   take/return `Resource<T>` which `#[host_iface]` classifies via
   the `HostCallContext` typed-resource path.
3. **Host traits** → plain Rust traits whose async (or sync)
   methods are lifted into `wasmos_runtime_api::HostCall` (or
   `SyncHostCall`) via `#[host_iface]`. No wasmtime types
   appear in the trait signature.
4. **Install fn** →
   `add_*_to_wasmos_imports(&mut HostImports, host)` — the
   wasmos-native equivalent of the bindgen-generated
   `add_to_linker`. The concrete engine (wasmtime v48, edge,
   WAMR, browser) is decided by whichever `wasmos-runtime-*`
   adapter the caller wires in.
5. **Tests** convert from `wasmtime::Engine` / `wasmtime::Store`
   direct construction to `wasmos-runtime-wasmtime-v48` (or
   `-edge`) adapter construction so the same test doubles as
   the acceptance target for any future engine.

Historically each single-crate migration has been a ~4-session
arc:

- **Session 1:** skeleton + one interface, `u32` id proxies for
  resources.
- **Session 2:** real resource-handle marshaling via
  `Resource<T>` + `#[derive(HostResourceType)]`; remaining
  interface methods.
- **Session 3:** full port of any remaining interfaces or
  variant-substructure error types.
- **Session 4:** API polish + migration guide + deprecate the
  old bindgen path.

Four FortuneCookie crates × four sessions each = ~16-session
migration arc.

## Why "rename first, migrate later" is misleading

A tempting shortcut is to rename `fc-*-wasmtime` → `fc-*` (or
`fc-*-wasmos`) mechanically and land it before the migration.
This is misleading:

- The crate would still `wasmtime::component::bindgen!` under
  the hood; the name now HIDES the ADR-0029 violation instead of
  advertising it.
- A downstream reader picking `fc-broker-attenuation` (renamed)
  vs. some hypothetical `fc-broker-attenuation-wasmtime`
  (kept) would incorrectly assume the former is runtime-neutral.
- The rename would need to invert once the migration lands
  (because the migrated crate should not carry a `-wasmos`
  suffix — it becomes the neutral crate name).

**Rename lands AFTER the migration lands**, per session, per
crate. The `-wasmtime` suffix stays until the wasmtime coupling
actually leaves.

## Target names

| Current | After migration | Rationale |
|---------|-----------------|-----------|
| `fc-runtime-wasmtime` | `fc-runtime-wasmtime-v48` | Landed 2026-09-23. Refinement of the earlier "keep `-wasmtime`" call: `-wasmtime-v48` matches the `wasmos-runtime-wasmtime-v48` naming pattern used elsewhere in the tree and makes the engine version-pin explicit at the crate level. `fc-runtime` already exists as the runtime-neutral crate, so the `-wasmtime-v48` suffix is the honest engine-adapter marker. The `bindgen!` invocation is still present — that removal is the substantive migration step and remains a multi-session arc (see §Migration priority order §4). |
| `fc-broker-attenuation-wasmtime` | `fc-broker-attenuation-host` | Distinguishes the host binding from the pure-Rust `fc-broker-attenuation`. `-host` is the wasmos convention (see `wasmos-artifact-service-host`). |
| `fc-broker-fs-wasmtime` | `fc-broker-fs-host` | Same convention. |
| `fc-broker-http-wasmtime` | `fc-broker-http-host` | Same convention. |

The `-host` suffix is preferred over `-wasmos` because the
crate hosts a WIT interface — that's the semantic function. The
choice of runtime engine is a caller concern, not a suffix
concern.

## Migration priority order

Order by ascending complexity so the pattern is proven on the
smallest surface first:

1. **`fc-broker-attenuation-wasmtime`** (891 LOC, 2 touchpoints
   in `src/`, no external Rust consumers). Pilot. If the
   migration pattern surfaces any wasmos-runtime-api gap, we
   catch it on the smallest surface.
2. **`fc-broker-fs-wasmtime`** (2116 LOC, thin bindings +
   ResourceTable usage in tests). Second — same shape as the
   pilot, adds resource marshaling.
3. **`fc-broker-http-wasmtime`** (2956 LOC, `wasmtime-wasi-http`
   dependency for outbound HTTP). Third — introduces a
   wasmtime-wasi crate coupling that the wasmos side may need
   to gain equivalent support for (`wasmos-runtime-api` may
   need a wasi-http host-iface analog).

   **Partial completion 2026-09-23:** the narrow FC-0011 facade
   (~580 LOC of `src/lib.rs` — a hand-shaped
   `send-request(record) -> record` ABI on a
   `restricted-outgoing-handler` resource) landed as
   `fc-broker-http-host` using
   `wasmos_runtime_api::#[host_iface(sync)]` +
   `#[derive(WitRecord)]` / `#[derive(WitVariant)]` /
   `#[derive(HostResourceType)]`. The wasi:http/types variant
   (`wasi_http.rs`, 857 LOC — exposes real wasi:http resources
   through `broker-http-wasi-guest`) stays in
   `fc-broker-http-wasmtime` because it intrinsically threads
   `wasmtime-wasi-http::p2::bindings` through
   `wasmtime::component::ResourceTable`; a full migration would
   first require a wasi:http host-iface analog in
   `wasmos-runtime-api` (own arc). Old crate retains its
   `-wasmtime` suffix as ADR-0029 mandates — the coupling is
   still visible in the name.
4. **`fc-runtime-wasmtime`** (4875 LOC, 65 touchpoints). Last —
   the largest surface, includes the full FC-0004 verifier
   executor. Depends on lessons from the first three.

   **Re-analysis 2026-09-23:** rename step is NOT applicable
   here (see "Target names" above — the crate keeps its
   `-wasmtime` suffix as the wasmtime executor adapter). The
   `bindgen!` invocation replaces the FC-0004 verifier host
   traits + five sibling package host traits
   (`fortunecookie:authorization/grants`,
   `fortunecookie:broker/registry`,
   `fortunecookie:evidence/signatures`,
   `fortunecookie:core/types`, `fortunecookie:types/context`)
   plus a WASI baseline (`wasi:random/random`,
   `wasi:clocks/{wall-clock,monotonic-clock}`, `wasi:io/poll`).
   Migration path:

   1. Extract each FortuneCookie sibling package's host trait
      into a runtime-neutral crate using `#[host_iface(sync)]`
      + `WitRecord`/`WitVariant`/`HostResourceType` derives —
      one crate per package (5–6 crates).
   2. Add WASI baseline host-iface analogs to
      `wasmos-runtime-api` OR keep those aliased through the
      wasmos-runtime-wasmtime-v48 adapter's WASI wiring (the
      wasmos-cm precedent leaned on adapter-level WASI wiring
      rather than migrating the wasi:* interfaces themselves —
      that path is probably right here too).
   3. Replace the `bindgen!` invocation with per-interface
      `HostImports::register_sync(INTERFACE_NAME, host)` calls
      inside the wasmtime adapter shim in
      `fc-runtime-wasmtime`, keeping the executor's own
      wasmtime primitives (`Engine`, `Store`, `Component`,
      `Linker`, `InstancePre`, `ResourceTable`) as-is — those
      ARE the wasmtime coupling this crate legitimately owns.

   Estimated 5–6 sessions, one per extracted host trait crate
   plus a final adapter-refactor session. This is its own
   multi-session arc and does not fit in a single turn.

## Multi-session cadence for the pilot

Following the `wasm-cm/hosts/wasmos-cm` pattern:

- **Session 1** (pilot slice A): audit deliverable (this doc);
  first skeleton of `fc-broker-attenuation-host` under a new
  crate name; port the WIT record types to
  `#[derive(WitRecord)]` / `#[derive(WitVariant)]`; establish
  the `#[host_iface]` scaffold. `fc-broker-attenuation-wasmtime`
  stays in place, unchanged, as the reference.
- **Session 2** (pilot slice B): port the `attenuate` method
  itself via `#[host_iface]`. Cover host state + install fn.
  Add unit tests using the wasmos-runtime-wasmtime-v48 adapter.
- **Session 3** (pilot slice C): port existing
  `fc-broker-attenuation-wasmtime`'s tests over so the new
  crate is a drop-in replacement.
- **Session 4** (pilot slice D): deprecate
  `fc-broker-attenuation-wasmtime`. Update the two
  `-wasmtime`-crate consumers (if any surface — the audit
  found none in-tree). Delete the old crate. Rename target
  becomes canonical.

## What lands in this session

Session 1 deliverables:

1. **This audit doc** — records the shape and the plan so any
   session picking up the arc has the same baseline.
2. **Any migration progress that fits in one turn.** The full
   pilot arc is 4 sessions per the precedent; forcing more into
   one turn would either produce broken code or force
   shortcut choices this doc explicitly rejects.

## What does NOT land in this session

- Actual code rename of `fc-*-wasmtime` crates. Per §"Why
  rename first, migrate later is misleading" above.
- Migration of `fc-runtime-wasmtime`, `fc-broker-http-wasmtime`,
  `fc-broker-fs-wasmtime`. These wait for the pilot to prove
  the pattern.

## References

- `docs/design/runtime-abstraction/api-surface-discipline.md`
- `docs/design/runtime-abstraction/phase-6-8-wasm-cm-recon.md`
  (the wasm-cm host precedent)
- `runtime/api/tests/host_iface_macro.rs`,
  `runtime/api/tests/host_iface_typed_return.rs` (the macro's
  own conformance tests)
- `wasm-cm/hosts/wasmos-cm/src/lib.rs` (a completed
  bindgen! → `#[host_iface]` migration; the closest analog)
