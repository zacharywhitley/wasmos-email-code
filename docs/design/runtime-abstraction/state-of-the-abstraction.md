# State of the ADR-0029 wasmos runtime abstraction

**As of 2026-08-30** (marshalling arc closed — Tier 2 WitBridge
coverage is complete).
Consolidation of where the wasmos runtime abstraction stands,
what's proven, what's known-gap, and what the next work items
are — so a future session can pick up without re-reading the
whole Phase 6 landing chain.

## Executive summary

The wasmos runtime abstraction is **complete on the wasmos
side** — every WIT type shape a consumer needs has a
`wasmos-runtime-api` primitive AND a `#[host_iface]` /
`WitBridge` macro path that eliminates the marshalling
ceremony.

Three complete arcs form the current surface:

1. **Core execution** (Tier 1) — `Runtime` + `Instance` +
   `Value` + host imports + resources + capabilities +
   `ExportHandle` (lookup-once/call-many). The runtime-
   independent contract consumers program against.
2. **Ergonomics** (Tier 2) — `#[host_iface]` proc-macro + the
   `WitBridge` unified trait with blanket impls for every
   common Rust structural type and four derives (WitEnum,
   WitRecord, WitVariant, WitFlags) for consumer-defined WIT
   types. The marshalling arc closed 2026-08-30.
3. **Girder-shape** (Tier 3) — core-module direct-call +
   host-fn imports + shared-memory imports + composite check +
   migration guide + runnable example. Serves girder-runtime's
   TVM path.

`wasmos-runtime-api` + adapters (v48 + edge) + selector +
conformance + differential serve the full compile →
instantiate → invoke lifecycle. Proven end-to-end against a
real consumer workload (datalink-dynlink v0.2.0 via ducklink's
compose_dynlink_dlopen test) and mirrored in wasmos's own
conformance suite:

- **55 conformance checks** across both adapters
- **178 api-crate tests** covering the WitBridge trait,
  derives, host_iface integration
- **24 macro-crate unit tests** covering classifier +
  kebab-case conversions

All green on every push per the runtime-abstraction CI job.

Every remaining task is either (a) publish-related (blocked on
operator credentials), (b) consumer-side migration on peer-team
schedule, or (c) speculative (WAMR adapter for cross-runtime
validation).

## Consumer quickstart

```rust
use std::sync::Arc;
use wasmos_runtime_api::{
    host_iface, ExecutionContext, HostCallContext, HostImports, RuntimeConfig,
    RuntimeResult, WitEnum, WitRecord,
};
use wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime;

#[derive(Debug, WitEnum)]
enum Loglevel { Debug, Info, Warn, Error }

#[derive(WitRecord)]
struct Logfield { key: String, level: Loglevel }

struct LoggingHost;
#[host_iface]
impl LoggingHost {
    async fn log(&self, _: &mut HostCallContext<'_>, f: Logfield) -> RuntimeResult<()> {
        println!("{}: {:?}", f.key, f.level);
        Ok(())
    }
}

# async fn demo(component: wasmos_runtime_api::CompiledComponent)
# -> wasmos_runtime_api::RuntimeResult<()> {
let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default())?;
let imports = HostImports::new().register("app:host/logging", Arc::new(LoggingHost));
let ctx = ExecutionContext::new().with_host_imports(imports);
let _instance = runtime.instantiate(&component, ctx).await?;
# Ok(()) }
```

No `wasmtime::` type in consumer code; the adapter picks up the
translation.

**Runnable form** at `runtime/api/examples/quickstart.rs` —
`cargo run -p wasmos-runtime-api --example quickstart` prints
dispatch results against a stub ctx (no adapter needed). CI-gated
so any drift between this snippet and what actually compiles
regresses on the same PR that broke it. For the full
adapter-plus-real-component path, see
`runtime/wasmtime/v48/examples/girder_shape.rs` (Phase 6.5.d).

## What's landed — three-tier view

### Tier 1: Core execution primitives

These form the runtime-independent contract. Consumers program
against these; adapters (wasmtime v48 / edge / future WAMR)
implement them.

| Primitive | Since | Purpose |
|---|---|---|
| `Runtime` trait (compile / instantiate / WASI env) | 1a-2b | Core execution contract |
| `CompiledComponent` / `CompiledModule` | 1a, 2a | Opaque compiled artefacts |
| `Instance` + `call_export` + `call_wasi_command` | 2b | Component invocation |
| `Instance::get_export` + `call_export_handle` + `ExportHandle` | post-6.7.e | Lookup-once/call-many; wasm-cm D1 provider pattern (ADR-014). Trait default fallback synthesises a name-carrying handle so pre-existing adapters don't break; v48 + edge override with real `wasmtime::component::Func` handles for the perf win. |
| `Value` enum (26 variants) | 1c, 4-preflight, 5.2, 5.3, 6.2.b | Portable canonical-ABI values |
| `Value::Resource` id-mediated indirection | 5.2 | Cross-store safe opaque handles |
| `Value::Bytes(Bytes)` | 6.2.b | Zero-copy byte-payload path |
| `ExecutionContext` + `WasiEnvironment` | 2b | Per-instance runtime config |
| `HostImports` + `HostCall` | 4-unblocker | Register host-provided WIT interfaces |
| `HostCallContext::new_host_resource` + `resource_rep` | 6.2.b.2, 6.2.b.3 | Mint / recover host-owned resource handles |
| Auto-registered resource types on HostImports | 6.2.b | Adapter handles resource TYPE declaration |
| `imported_instance_names()` | 6.1a | Component-metadata introspection |
| `RuntimeCapabilities` + `RuntimeMetadata` | 1a, 8a-e | Capability negotiation |
| `ResourceLimiter` enforcement (memory + table bounds) | 6.1 | Guest resource enforcement |
| Epoch interruption for execution deadlines | 6.2 | Long-running guest bound |
| Pooling allocator + profiling + cache | 8b-d | Advanced wasmtime knobs |
| `WasiEnvironment::with_stdout_capture` / `_stderr_capture` | 6.2.b.4 | Test-side output capture |
| Preview3-adjacent Val flavours (Map, Future, Stream, ErrorContext) | 5.3 | Zero unmodelled `Val` variants |

### Tier 2: Ergonomics layer

The macros + traits that let consumers write natural Rust
signatures instead of hand-marshalling `Vec<Value>`. Everything
here is optional — Tier 1 works without any of it — but for
non-trivial consumers it dramatically reduces per-method
boilerplate.

#### 2a. Trait + macros + classifier

| Primitive | Since | Purpose |
|---|---|---|
| `HostCallBuilder` + `method_handler!` macro | 6.4 | Per-method registration without a big `match` |
| `#[host_iface]` proc-macro | 6.6 | Generate `impl HostCall` from an inherent-impl block; dispatch by kebab-cased fn name + `#[method("...")]` override |
| `#[host_iface]` typed returns | 6.7.a | `RuntimeResult<T>` for T ∈ Tier-2b types — auto-wrap |
| `#[host_iface]` typed args | 6.7.b | Per-position lift from `Vec<Value>` with arity + variant-mismatch errors naming method/index |
| `#[host_iface]` one-level containers in the classifier | 6.7.c | Direct-classifier support for `Option<T>`, `Vec<u8>` (→ Bytes), `Vec<primitive>` (→ List) alongside the Tier-2b blanket path |
| `#[host_iface]` Custom fallback → `<T as WitBridge>::…` | 6.7.d.1 | Classifier's unknown-type case delegates to WitBridge (serde-per-field-bound pattern) |
| `HostResourceType` trait + `#[derive]` + `HostCallContext::new_typed_resource<T>` | 6.7.e | `Resource<T>` as `#[host_iface]` arg / return; ctx-mediated lift/lower |
| `WitBridge` unified trait + `WitEnum` / `WitRecord` / `WitVariant` / `WitFlags` marker supertraits | 6.7.d.2 | The base bridge (`from_value`/`to_value`); the four marker supertraits carry no methods, they're bounds consumers can use to accept only-enum / only-record / … shapes |

#### 2b. WitBridge coverage — Rust type → Value variant

The marshalling arc is closed as of 2026-08-30. Every common
Rust structural type has a `WitBridge` impl, either via a
blanket or via one of the four derives. Coverage table:

| Rust type | Value variant | Path | Since |
|---|---|---|---|
| `bool`, `i8`-`i64`, `u8`-`u64`, `f32`, `f64`, `char`, `String` | primitive `Value` variants | blanket | 6.7.d.2 |
| `Value` | identity | blanket | 6.7.d.2 |
| `()` | `Value::Unit` | blanket | post-6.7.e |
| `Option<T>` where `T: WitBridge` | `Value::Option` | blanket | 6.7.d.2.b |
| `Vec<T>` where `T: WitBridge` | `Value::List` | blanket | 6.7.d.2.b |
| `Bytes` | `Value::Bytes` | blanket | 6.7.d.2.b |
| `(A, B, …)` arities 2-6 | `Value::Tuple` | blanket | post-6.7.e |
| `Result<T, E>` | `Value::Result` (`Ok(None)`/`Err(None)` via `Value::Unit`) | blanket | post-6.7.e |
| `HashMap<K, V>` | `Value::Map` | blanket | post-6.7.e |
| `BTreeMap<K, V>` | `Value::Map` (sorted wire) | blanket | post-6.7.e |
| Rust unit-variant enum | `Value::Enum(String)` | `#[derive(WitEnum)]` | 6.7.d.1 |
| Rust named-field struct | `Value::Record` | `#[derive(WitRecord)]` | 6.7.d.2 |
| Rust payloaded-case enum | `Value::Variant` | `#[derive(WitVariant)]` | 6.7.d.3 |
| Rust all-bool-field struct | `Value::Flags(Vec<String>)` | `#[derive(WitFlags)]` | post-6.7.e |
| `Resource<T>` (via marker `T: HostResourceType`) | `Value::Resource` | ctx-mediated in `#[host_iface]` | 6.7.e |

Naming convention across all four derives: Rust
`PascalCase` variants → WIT `kebab-case`; Rust `snake_case`
fields → WIT `kebab-case`; per-variant/field override via a
family of `#[wit_variant("...")]` / `#[wit_field("...")]` /
`#[wit_case("...")]` / `#[wit_flag("...")]` attributes.

`Value` variants without a Rust structural counterpart — and
therefore without a blanket or derive — remain accessible via
manual `WitBridge` impl or `Vec<Value>` passthrough:
`FixedLengthList`, `ErrorContext`, `Future`, `Stream`. None
blocks a known consumer.

### Tier 3: Core-module + shared-memory surface (girder-shape)

These serve the girder-runtime TVM path (core Wasm modules with
shared memory, host-fn imports, and TypedFunc-shaped direct
calls). Distinct code path from the component-model tier.

| Primitive | Since | Purpose |
|---|---|---|
| `CoreValue` + `ModuleInstance::call_function` | 6.5 | Core-module TypedFunc-style direct call |
| `CoreImports` + `CoreImportFn` | 6.5.a | Core-module host-provided fn imports |
| `SharedMemoryImports` + `SharedMemory::read` / `::write` | 6.5.b | Shared-memory into core-module linker + host byte access |
| Shared memory via `SharedMemoryDescriptor` | 8e | wasm:threads primitives |
| Girder-shape composite conformance check | 6.5.c | Proves 6.5 + 6.5.a + 6.5.b compose in one instantiation |
| Girder migration guide | 6.5.c | `phase-6-5-girder-migration-guide.md` — wasmtime→wasmos primitive mapping |
| Runnable `girder_shape` example on v48 + edge | 6.5.d | Executable public-API surface check (CI-gated) |

## Architectural infrastructure

- **`wasmos-runtime-api`** — zero wasmtime dep; api_scan
  mechanically enforces the invariant.
- **`wasmos-runtime-api-macros`** — proc-macro companion for the
  Tier 2 derives + `#[host_iface]`. Zero wasmtime dep.
- **`wasmos-runtime-wasmtime-v48`** — LTS adapter (wasmtime
  48.0.1).
- **`wasmos-runtime-wasmtime-edge`** — edge adapter (currently
  pinned to v48 too; bumps first when wasmtime 49 ships).
- **`wasmos-runtime-select`** — feature-gated
  one-adapter-at-a-time selector.
- **`wasmos-runtime-conformance`** — **55 checks** across
  metadata, capabilities, compilation, instantiation,
  invocation, limits, shared-memory. Runs against every adapter.
- **`wasmos-runtime-differential`** — asserts LTS + edge agree
  check-by-check. Post-Session-5 landing (2026-08-30) also
  carries a `DiffMode::IntersectionOnly` mode for comparing
  adapters with deliberately different capability sets
  (wasmtime vs WAMR), where a `Skipped` outcome on either
  side is agreement-by-inapplicability rather than a
  disagreement. Gated behind a `wamr` cargo feature, the
  `tests/v48_vs_wamr.rs` integration test uses this mode
  to assert v48 + WAMR agree on every check they both ran
  (15 compared, 40 inapplicable-to-one-side, zero
  disagreements).
- **`wasmos-runtime-dep-check`** — CI enforcement of the
  runtime-abstraction dep graph + a parametric `no <runtime>
  type in a pub API` scan across every publish-candidate crate.
  The pub-API scanner is now adapter-agnostic
  (`api_scan::scan_pub_leaks(crate_src, &[&"wamr_rust_sdk"])`);
  the pre-existing `scan_pub_wasmtime_types` is a thin
  backward-compat wrapper. Enables per-adapter forbidden-prefix
  lists — the WAMR MVP flagged this as its one dep-check
  follow-up (Phase 6.11 recon).
- **`wasmos-runtime-cli`** — operator binary (`info` / `run` /
  `conform`).
- **`wasmos-runtime-perf`** — cross-adapter perf harness
  binary (`just perf-report`). Not published; internal
  diagnostic. Post-Phase-6.9 landing.
- **`wasmos-runtime-wamr`** — WAMR (Bytecode Alliance
  micro-runtime) adapter, first non-wasmtime adapter under
  ADR-0029 §7.1. **Sessions 1 + 2 + 3 + 4 + 5 landed**
  (2026-08-30) — see
  `phase-6-11-wamr-adapter-recon.md` for each session's
  scope. Session 5's cross-runtime differential surfaced +
  fixed 5 conformance-suite + adapter bugs the
  wasmtime-only inventory had missed. Session 4 landed
  shared-memory allocate + host-side read/write via a
  bootstrap-module pattern + wamrx's safe
  `Instance::get_memory` API — no unsafe, no FFI — and
  introduced a new well-known capability
  `WASMOS_SHARED_MEMORY_IMPORTS` for the wire-as-guest-
  import half (WAMR can't provide it — WAMR's C API has
  no `register_memory`; wasmtime adapters do).
  Session 1: `WamrRuntime` + `Runtime` trait impl where every
  capability-gated method returns `CapabilityUnavailable`;
  intersection capability set is `wasmos:async` only. Session
  2: real `wamrx` wiring (safe wasmi-labs bindings; NOT
  `wamr-rust-sdk` as the recon named — that crate isn't
  published) behind the off-by-default `wamr-sdk` cargo
  feature. With `wamr-sdk` on, the adapter compiles + runs
  real core-Wasm guests via a dedicated OS worker thread that
  owns the `wamrx::Engine` (because wamrx types are `!Send`);
  declares `wasm:core-wasm` + `wasm:reference-types` +
  `wasm:bulk-memory` alongside `wasmos:async`. Session 3:
  `CoreImports` binding via `wamrx::Linker::define_func` +
  wasmparser-driven per-import signature discovery +
  `Handle::block_on` async-to-sync bridge for the WAMR
  worker's import trampolines (multi-threaded tokio runtime
  required; see the ADAPTER_GUIDE "sync adapter behind
  async trait" section). Session 4 (shared memory) is
  BLOCKED on wamrx API surface — wamrx exposes no
  shared-memory create/lookup/read/write; see the recon.

## End-to-end verification

Four layers of proof:

1. **API-crate tests** — 178 pass, including the WitBridge
   derives (WitEnum + WitRecord + WitVariant + HostResourceType)
   and their `#[host_iface]` integration. Run under
   `cargo test -p wasmos-runtime-api`.
2. **Macro-crate unit tests** — 24 pass, including the
   classifier for return + arg shapes and the kebab-case
   conversions.
3. **Adapter conformance (55 checks)** — cargo-component
   fixture drives real guests through the abstraction; both
   adapters must pass. `just conform-runtime-abstraction`.
4. **Cross-repo integration** — datalink-dynlink-wasmos v0.1.0
   + ducklink's `compose_dynlink_dlopen` test drives a real
   dlopen guest end-to-end. `just conform-runtime-abstraction-e2e`.

## CI

`.github/workflows/ci.yml` `runtime-abstraction` job:

- builds the Phase 3b cargo-component fixture,
- runs both adapters' conformance suites,
- runs the differential harness,
- runs the girder-shape example on both adapters (Phase 6.5.d).

Runs on every push / PR. The general `test` job also runs
`cargo test --workspace` but skips fixture-backed checks; the
dedicated job catches fixture-only regressions.

## Consumer migration status

### Migrated

- **`datalink-contract`** (Phase 6.1b) — uses
  `CompiledComponent::imported_instance_names()`. `cargo tree |
  grep -c wasmtime` = 0.
- **`datalink-dynlink-wasmos` v0.1.0** (Phase 6.2.c) — full
  compose:dynlink/linker host machinery on wasmos-runtime-api.
  Ships on datalink main alongside `datalink-dynlink` v0.1.x
  (D2 coexistence). `cargo tree | grep -c wasmtime` = 0.
- **Ducklink's dlopen test path (`DynState`)** (Phase 6.2.d.1) —
  the `compose_dynlink_test_support::DynState` migrated via
  datalink-dynlink-wasmos.

### Not migrated — unblocked, awaiting consumer-team schedule

- **Ducklink's `ExtensionStoreState`** (Phase 6.2.d.2) — the
  production extension loader. All 27 Host trait impls have
  clean macro paths after Phase 6.7.e. Estimated 2-3 sessions on
  the ducklink side; no wasmos-side gap. See
  `phase-6-2-d-2-recon.md`.
- **Ducklink's `DotcmdState`** (Phase 6.2.d.3) — similar shape,
  similar scope.
- **`sqlink-host`** (Phase 6.2.e) — largest consumer by usage
  volume; heavy async flavour use. Uses its own path through
  `datalink-dynlink` v0.1.x today. Would use
  `datalink-dynlink-wasmos` once migrated.
- **`girder-runtime`** — all wasmos-side primitives landed at
  Phase 6.5.a-d. Consumer refactor per Phase 4.6.a G2
  disposition + the girder team's schedule. Migration guide at
  `phase-6-5-girder-migration-guide.md`.

### Not yet actively considered

- **`wasm-cm`** (459 sites) — recon landed at
  `phase-6-8-wasm-cm-recon.md`. wasm-cm has its own
  `wasmcm-runtime-api::ComponentRuntime` trait
  (ADR-014 provider taxonomy); the recon recommends D1
  (bridge — add a wasmos-backed provider alongside the
  existing wasmtime + wamr providers). No wasmos-side gap;
  estimated 7-9 sessions on the wasm-cm side. Runs on the
  wasm-cm team's schedule.
- **`tvm-wasm`** (~670 sites) — recon landed at
  `phase-6-9-tvm-wasm-recon.md`. Distinctive shape: the
  `tvm-wasmtime` crate deliberately exposes a wasmtime-shaped
  public API (`TvmBuilder::build` returns
  `(Engine, Store, Linker)`) — not accidental coupling. Recon
  recommends D2 (in-place rewrite) with a perf concern
  flagged around `raw_linker.rs`'s 104 `func_wrap` closures.
  Estimated 6-8 sessions on tvm-wasm side + 2-3 on girder.
  Runs on the tvm-wasm team's schedule.
- **`wasm-continuity`** (~79 wasmtime hits, 16 files) —
  Phase 0 inventory + recon landed at
  `inventory-wasm-continuity.md` +
  `phase-6-10-wasm-continuity-recon.md`. Distinctive twist:
  uses wasmtime's cooperative-preemption API
  (`PreemptibleRunner`, `UpdateDeadline::YieldCustom`) —
  the only peer-repo inventory to show advanced-runtime
  feature usage wasmos doesn't model. Also pins wasmtime
  `47`. Recon recommends **D3 (defer)** — keep
  `-preemption-wasmtime` as wasmtime-native (girder-runtime
  precedent), migrate only the non-preemption bits (1-2
  sessions on wasm-continuity side). D1 (bridge) with a
  new wasmos preemption primitive stays open if a second
  consumer materialises.

## Known gaps

**None blocking any known consumer.**

Component-model consumers: every primitive
datalink-dynlink-wasmos needed is landed; every macro layer that
would reduce ducklink migration cost is landed. The Phase 6.2.b.3
bug class (round-trip parallel-map broken by per-lift handle_id
changes) has both a fix and standing coverage.

Core-module consumers (girder-shape): all three primitive gaps
that blocked girder migration closed at Phase 6.5.a-b, with a
composite conformance check + migration guide + runnable example
at Phase 6.5.c-d.

Nice-to-have (not blocking, no consumer asking):

- **Stdin capture** — analog of stdout capture (6.2.b.4). Some
  consumer flows may want to feed stdin bytes to guests
  programmatically.
- **WitRecord nested containers** — currently a WitRecord
  field's container-type (Option<T>, Vec<T>) works via blanket
  WitBridge impls (Phase 6.7.d.2.b). Deeply nested
  (Option<Vec<T>>, Vec<Option<T>>) rejected at derive-time —
  wrap in an intermediate WitRecord.
- **Sync `HostCall` variant** — every `HostCall` today is async.
  Ducklink's Host impls are sync, forcing an `async fn` wrapper
  per method; not a correctness issue or perf issue at
  ducklink's scale, but a dedicated `SyncHostCall` trait would
  eliminate the wrapper if a workload asked.

## Runtime alternatives — designed for, not exercised

- **WAMR adapter** — recon landed at
  `phase-6-11-wamr-adapter-recon.md`. Three fundamental gaps
  (no CM, no async, smaller Val taxonomy); recommends a
  scoped core-Wasm-only MVP (~4-6 sessions) using the
  capability-negotiation contract to declare "no CM" cleanly.
  Zero wasmos-side changes needed for MVP. Both wasmos-side
  doc / infra follow-ups the recon flagged have LANDED:
  `ADAPTER_GUIDE.md` "sync adapter behind async trait"
  section, and the dep-check pub-API scanner generalisation
  (`scan_pub_leaks(crate_src, &[forbidden_prefixes])`, LANDED
  2026-08-30 — see `wasmos-runtime-dep-check` entry above).
  **Sessions 1 + 2 + 3 + 4 + 5 of the execution have LANDED**
  as the `wasmos-runtime-wamr` crate + differential extension
  (2026-08-30). Execution surfaced four real recon
  corrections (SDK crate name; Gap 2 `!Send` architecture;
  WAMR's load-time import resolution; the Session-4
  "blocked on wamrx" analysis itself — wamrx does expose the
  read/write half via `Instance::get_memory`, which the
  recon missed — so Session 4 needed no unsafe + no FFI).
  Session 5 additionally surfaced + fixed 5 real
  conformance-suite + adapter bugs the wasmtime-only
  inventory had missed. Session 4 also introduced a
  finer-grained capability split (`WASMOS_SHARED_MEMORY`
  vs new `WASMOS_SHARED_MEMORY_IMPORTS`) for the
  wire-as-guest-import half WAMR can't provide. Session 6
  (polish) has no known work items. See the crate entry
  in "Runtime crates" above for the current shape.
- **Browser adapter** — a browser adapter (compile to wasm +
  shim) would validate the abstraction at a very different
  runtime surface. Speculative — no recon yet.

## Publishing

Six publish-candidate crates are prep-complete for crates.io
(license, repository, keywords, categories, rust-version, publish
flag on). `cargo publish -p wasmos-runtime-api --dry-run`
succeeds. Actual publish waits on operator credentials + namespace
ownership resolution.

Publish order (dep-driven; see `publish-to-crates-io.md` for
detail):

1. `wasmos-runtime-api-macros` — leaf, syn/quote/proc-macro2
   only.
2. `wasmos-runtime-api` — depends on `-api-macros` for the
   `#[host_iface]` + `WitEnum` / `WitRecord` / `WitVariant` /
   `HostResourceType` re-exports.
3. `wasmos-runtime-conformance` — depends on `-api`.
4. `wasmos-runtime-wasmtime-v48` — depends on `-api`.
5. `wasmos-runtime-wasmtime-edge` — depends on `-api`.
6. `wasmos-runtime-select` — depends on `-api` +
   `-wasmtime-{v48,edge}`.

Optional 7: `wasmos-runtime-differential` (test-crate; publishing
is a low-value convenience).

## The three coordination breaks + the mitigation

The Phase 6 workstream hit the same class of bug three times:
divergent git-rev pins between wasmos and consumers resolving to
different `wasmos-runtime-api` crate identities in the same dep
graph.

- **Phase 6.1b `[patch]` cascade** — silently broke wasmos main
  until surfaced during Phase 6.2.b work.
- **Phase 6.2.b.2 dep mismatch** — datalink-contract vs ducklink
  git-dep revs diverged.
- **Phase 6.2.d.1 dep mismatch** — datalink-dynlink-wasmos vs
  ducklink-host git-dep revs diverged.

**Root cause:** git-dep-with-rev-pin is fragile across a
multi-repo graph. Two consumers pinning different revs to the
same underlying crate get two crate identities — types don't
unify.

**Long-term fix:** publish `wasmos-runtime-api` to crates.io.
Consumers switch from `git = "...", rev = "..."` to
`version = "0.1"`. Cargo's version resolver ensures a single
crate identity. Prep done; publish is one command.

**Short-term mitigation:** `cargo check --workspace` on wasmos
MUST follow any migration touching the `[patch]` block target.
Documented in the ADR discipline note.

## Recipes

- `just conform-runtime-abstraction` — build fixture + local
  conformance + differential.
- `just conform-runtime-abstraction-e2e` — cross-repo end-to-end
  (needs sibling checkouts of ducklink +
  webassembly-component-orchestration).
- `just conform-runtime-abstraction-all` — the load-bearing
  recipe; workspace check + local conformance + e2e.
- `just girder-shape-example` — runnable composite girder-shape
  example on both LTS + edge adapters (Phase 6.5.d).
- `just publish-check` — dev-time pre-publish sanity: `cargo
  package --no-verify` on the leaf crate + metadata scan on the
  other 5 publish-candidate crates. Catches missing publish
  fields + accidental `publish = false` before the operator's
  actual `cargo publish`.
- `just quickstart-example` — adapter-free consumer quickstart
  (mirrors this doc's snippet); regresses on drift.
- `just doc` — rustdoc for the 7 ADR-0029 runtime crates with
  the workspace `broken_intra_doc_links = "deny"` gate. Catches
  `[SomeType]` intra-doc links that silently rot.
- `just doc-open` — same, then opens the api crate's rustdoc
  index in the local browser.
- `just doc-md-check` — markdown link-check for the
  runtime-abstraction design docs + ADR-0029. Verifies every
  inline `[text]` `(path.md)` reference resolves to a real
  file. CI-gated.
- `just perf-report` — cross-adapter perf harness. Runs the
  conformance suite through both adapters N times (default 5,
  override via `WASMOS_PERF_RUNS`), prints mean/min/max +
  LTS-vs-edge delta. Release build; ~10-20s per run × N × 2
  adapters. Not CI-gated; manual trigger before merging
  changes touching marshalling / WitBridge / import machinery.

## Ready-to-execute next sessions

Grouped by category. Within each, ordered by bounded-ness first.

### Blocked on operator (publish)

1. **Publish the runtime crates to crates.io** — six
   `cargo publish -p ...` commands in dep order (see
   `publish-to-crates-io.md`). Requires operator credentials +
   namespace-ownership decision. Unblocks version-pinning for
   every consumer. Dev + CI gates all in place
   (`publish-check`, `quickstart-example`, `doc`, `doc-md-check`).

### Consumer-side migrations (peer-team schedules)

2. **Phase 6.2.d.2 execution** — ducklink `ExtensionStoreState`
   migration. Wasmos-side primitives + macros complete;
   estimated 2-3 sessions of consumer-side refactor. See
   `phase-6-2-d-2-recon.md`.
3. **Phase 6.2.d.3** — ducklink `DotcmdState` migration
   (similar shape to 6.2.d.2).
4. **Phase 6.2.e** — sqlink async migration.
5. **Girder consumer-side migration** — per
   `phase-6-5-girder-migration-guide.md`.
6. **Phase 6.8 execution** — wasm-cm D1 wasmos-backed
   provider. See `phase-6-8-wasm-cm-recon.md`; 7-9 sessions
   on wasm-cm side, no wasmos-side work required.
7. **Phase 6.9 execution** — tvm-wasm D2 in-place rewrite.
   See `phase-6-9-tvm-wasm-recon.md`; 6-8 sessions on
   tvm-wasm side + 2-3 on girder-side pickup, no wasmos-side
   work required. Perf-sensitive; consider landing the
   cross-adapter perf harness (session-sized pickup below)
   first.

### Session-sized wasmos pickups (no blockers)

7. **Cross-adapter perf harness** — LANDED as `just
   perf-report`. Runs conformance through both adapters N
   times, prints mean/min/max + delta. See Recipes section.
8. **WAMR adapter recon** — LANDED at
   `phase-6-11-wamr-adapter-recon.md`. **Execution Sessions
   1 + 2 + 3 + 4 + 5 LANDED 2026-08-30** as `runtime/wamr/`
   + differential extension. Session 1 skeleton. Session 2
   real `wamrx` + `compile_module` + `instantiate_module`
   + `call_function` end-to-end via a worker thread
   (wamrx types are `!Send`). Session 3 `CoreImports`
   binding — wasmparser-driven per-import signature
   discovery + `Handle::block_on` async-to-sync bridge;
   `square_plus_one(7) = 50` runs through a real
   host-import dispatch. Session 4 `create_shared_memory`
   + host-side `read`/`write` via a bootstrap-module
   pattern; wamrx's safe `Instance::get_memory` API turned
   out sufficient — no unsafe + no FFI dep, contrary to
   the recon's Session-4 analysis. Session 4 also
   introduced a finer-grained `WASMOS_SHARED_MEMORY_IMPORTS`
   capability for the wire-as-guest-import half WAMR
   can't provide. Session 5 differential extended with
   `DiffMode::IntersectionOnly` +
   `tests/v48_vs_wamr.rs` cross-runtime integration test;
   surfaced + fixed 5 real conformance-suite + adapter
   bugs the wasmtime-only inventory had missed. Execution
   surfaced four real corrections to the recon (SDK
   crate name, Gap 2 `!Send`, load-time import
   resolution, "blocked on wamrx" analysis). Current
   differential state: 20 checks compared strictly, 35
   inapplicable-to-one-side, 0 disagreements across 55
   total. Session 6 (polish) is PENDING with no known
   work items (triggered by a specific consumer
   surfacing a gap).
9. **tvm-wasm migration recon** — LANDED at
   `phase-6-9-tvm-wasm-recon.md`. See consumer-migrations
   list for the execution follow-up.
10. **dep-check pub-API scanner generalisation** — LANDED
    2026-08-30. The Phase 6.11 WAMR recon flagged the
    scanner as one of two adapter-independence follow-ups
    the WAMR MVP would need. `api_scan` now exposes
    `scan_pub_leaks(crate_src, &[forbidden_prefixes])` with
    the pre-existing `scan_pub_wasmtime_types` as a thin
    backward-compat wrapper. A future WAMR adapter registers
    a parallel `no wamr_rust_sdk type in a pub API` scan by
    passing its own prefix list. 3 new self-tests + 1
    doctest exercise the generalisation.
11. **Runtime metadata additions** — e.g.
    `Runtime::supported_wit_shapes()`, `RuntimeMetadata::features()`.

### Follow-ups the recon docs flagged

11. **Optional WitBridge shapes not yet needed by any
    consumer** — `FixedLengthList`, `ErrorContext`, `Future`,
    `Stream`. Manual `impl WitBridge` today; land blankets
    if / when a workload asks.

## Session-boundary hygiene

Any session extending this workstream must:

1. **Read this doc first** before starting.
2. **Verify current wasmos main + peer repo main tips** —
   commits land quickly; the SHAs here go stale.
3. **After any wasmos-side change that could cascade via
   `[patch]`:** `cargo check --workspace` on wasmos AND `just
   conform-runtime-abstraction` AND (if sibling checkouts
   present) `just conform-runtime-abstraction-e2e`.
4. **When a new abstraction primitive lands:** bump
   datalink-dynlink-wasmos's wasmos rev, push, then bump
   ducklink's revs, push. Skipping any of these creates the
   divergent-rev bug class.

## Related docs

- `ADR-0029-runtime-abstraction-wasmtime-versioning.md` — the
  authoritative design + phase log.
- `phase-6-1-component-metadata-introspection.md` — 6.1a design.
- `phase-6-2-datalink-dynlink-disposition.md` — Phase 6.2
  disposition.
- `phase-6-2-b-2-fresh-host-resource.md` — 6.2.b.2 design +
  F1 pick.
- `phase-6-2-d-ducklink-migration.md` — original ducklink
  migration scoping.
- `phase-6-2-d-2-recon.md` — ducklink `ExtensionStoreState`
  per-interface migration mapping.
- `phase-6-8-wasm-cm-recon.md` — wasm-cm migration recon:
  the ADR-014 provider-taxonomy question (bridge vs merge vs
  coexist) + per-crate mapping under D1.
- `phase-6-9-tvm-wasm-recon.md` — tvm-wasm migration recon:
  the wasmtime-shaped-public-API question + perf concern on
  the `raw_linker.rs` hot path + D1-D4 dispositions with D2
  (in-place rewrite) recommended.
- `phase-6-10-wasm-continuity-recon.md` — wasm-continuity
  recon: the cooperative-preemption-API-gap question + a
  designed wasmos preemption primitive + D1-D4 dispositions
  with D3 (defer — keep `-preemption-wasmtime` wasmtime-
  native) recommended.
- `phase-6-11-wamr-adapter-recon.md` — WAMR adapter recon:
  the three fundamental gaps (no CM, no async, smaller Val
  taxonomy) + scoped 4-6 session core-only MVP + validation
  the adapter would buy for the abstraction's
  runtime-independence claim.
- `inventory-wasm-continuity.md` — Phase 0 wasmtime-coupling
  inventory (79 hits, 16 files, 5 crates) — the first peer-
  repo inventory to show cooperative-preemption API usage.
- `phase-6-5-girder-migration-guide.md` — wasmtime → wasmos
  primitive mapping playbook for the girder consumer refactor.
- `publish-to-crates-io.md` — publish order + operator steps.
- Phase 0 inventory docs (`inventory-*.md`) — per-repo wasmtime
  coupling maps.
