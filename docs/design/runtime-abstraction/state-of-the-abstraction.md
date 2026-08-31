# State of the ADR-0029 wasmos runtime abstraction

**As of 2026-08-31** (Phase 6.9.a raw-path arc complete —
tvm-wasm now on `raw_linker_wasmos`, wasmos-overhead measured).
Consolidation of where the wasmos runtime abstraction stands,
what's proven, what's known-gap, and what the next work items
are — so a future session can pick up without re-reading the
whole Phase 6 landing chain.

## Recent completions

Four arcs landed since the marshalling-arc closure:

**Phase 6.9.a — tvm-wasm raw-path portability** (4 sessions,
2026-08-31): `tvm-wasm/crates/tvm-wasmtime/src/raw_linker_wasmos.rs`
lands alongside the existing wasmtime-native `raw_linker.rs` —
26 `CoreImportFn` structs mirroring `add_raw_imports*` +
`add_raw_shared*` aliases delegating to them (Session 2 finding:
the wasmos abstraction unified the two batches). Cross-instance
integration test proves shared-host semantics through the alias.
Consumer audit reclassified 17 call sites (13 wasmtime-native
tests + 5 benchmarks + 1 TvmBuilder site — none are raw-path
migration targets themselves). Phase 6.9.b head-to-head bench
lands as `benches/wasmos_overhead.rs`: **~700-900ns constant
per-call overhead on the wasmos path across all payload sizes**
(Arc<dyn> + Vec<CoreValue> boxing + tokio block_on +
SharedTvmHost::lock + Caller::get_export lookup). Perf-critical
hot loops stay on `raw_linker`; portable/cross-adapter code uses
`raw_linker_wasmos`. See `phase-6-9-tvm-wasm-recon.md` §Sessions
1-4 for detail + `tvm-wasm/docs/wasmos-overhead.md` for the
numbers table.

Two Phase 6.13 arcs also landed 2026-08-31 (CoreImportContext
extension for guest-exports-memory host imports + WAMR real
Instance access via TLS-guarded wamrx safe API); the raw-path
arc consumed them. See `project_runtime_abstraction_adr_0029`
memory for the compressed history.

Two arcs from the 2026-08-30 sprint:

**Phase 6.8 (a/b/c/d) — CM host lifting** (10 sessions, 2026-08-30):
`wasm-cm` gained a wasmos-backed provider (`hosts/wasmos`) that
delegates its ADR-014 `ComponentRuntime` trait to
`wasmos_runtime_api::Runtime`, plus a runtime-independent CM
host-imports crate (`hosts/wasmos-cm`) that replaces
`wasmtime::component::bindgen!` with `#[host_iface]` +
`WitBridge` derives across both `wasmcm:host/component-runtime`
(5 methods) and `wasmcm:host/core-engine` (33 methods).
Three-way differential parity harness (wasmtime-native vs
wasmcm-portable vs wasmos-backed) on CI — **16/16 M4 fixtures
agreed bit-exactly**.

**Phase 6.12 — WitBridgeCtx** (6 sessions, 2026-08-30):
Introduced `WitBridgeCtx` as the ctx-aware sibling / supertrait
of `WitBridge`, letting `Resource<T>` marshal transitively
inside variant payloads / record fields / container types. All
four derives (`WitEnum`/`WitRecord`/`WitVariant`/`WitFlags`)
emit both `WitBridge` and `WitBridgeCtx` forwarders; container
ctx impls (Option/Vec/tuples/Result/HashMap/BTreeMap) with
`T: WitBridgeCtx` bounds coexist with the WitBridge counterparts.
`#[host_iface]` classifier's `Custom`/`VecOfCustom`/`OptionCustom`
paths route through WitBridgeCtx (strict superset — every
WitBridge type satisfies via forwarder). All three CM-host
modeling gaps closed; WIT tuple wire shapes reshaped to real
Rust tuples.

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

**Wasmos side** — `.github/workflows/ci.yml` `runtime-abstraction`
job:

- builds the Phase 3b cargo-component fixture,
- runs both adapters' conformance suites,
- runs the differential harness,
- runs the girder-shape example on both adapters (Phase 6.5.d).

Runs on every push / PR. The general `test` job also runs
`cargo test --workspace` but skips fixture-backed checks; the
dedicated job catches fixture-only regressions.

**Wasm-cm side** (Phase 6.8.d, 2026-08-30) —
`.github/workflows/differential.yml` runs `cargo test -p
wasmcm-differential` on every push + PR, exercising the
three-way parity sweep (wasmtime-native oracle vs
wasmcm-portable vs wasmos-backed). Belt-and-suspenders shell
step guards against accidental `wasmos-backed` feature disable
by failing when the `full three-way agreed` count drops below 3.
Path deps to the sibling wasmos repo resolve via a co-checkout
step (prefers same-named branch, falls back to `main`) — dance
dissolves once wasmos publishes to crates.io.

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
- **`wasm-cm`** (Phase 6.8, 10 sessions across a/b/c/d) — D1
  wasmos-backed provider (`hosts/wasmos`) + runtime-independent
  CM host-imports crate (`hosts/wasmos-cm`) replacing
  `wasmtime::component::bindgen!` with `#[host_iface]` +
  WitBridge derives across both `wasmcm:host/*` interfaces.
  Three-way differential parity 16/16 fixtures agreed. CI on
  push + PR. Wire-compatible with bindgen!-hosted equivalents
  after Phase 6.12 Session 3d tuple polish. See
  `phase-6-8-wasm-cm-recon.md`, `hosts/wasmos-cm/README.md`,
  `hosts/wasmos-cm/MIGRATION.md`.
- **`tvm-wasm` raw path** (Phase 6.9.a, 4 sessions, 2026-08-31)
  — new `tvm-wasmtime::raw_linker_wasmos` module lands
  alongside the existing wasmtime-native `raw_linker` (both
  paths coexist). 26 handlers mirroring `add_raw_imports*` +
  `add_raw_shared*` aliases. Cross-instance shared-host test
  green on the v48 adapter. Phase 6.9.b bench measured
  ~700-900ns constant per-call overhead on the wasmos path
  (Arc<dyn> vtable + Vec<CoreValue> boxing + tokio block_on +
  SharedTvmHost::lock + Caller::get_export) — perf-critical
  hot loops stay on `raw_linker`; portable/cross-adapter code
  uses `raw_linker_wasmos`. Consumer picks per workload; the
  crate exports both. Migration of `TvmBuilder`,
  `add_shared_to_linker`, imported-region, and per-actor paths
  remains — those are the ~570 wasmtime hits outside the raw
  path and belong to future sessions. See
  `phase-6-9-tvm-wasm-recon.md` §Sessions 1-4 for detail +
  `tvm-wasm/docs/wasmos-overhead.md` for the numbers table.
- **`sqlink-host`** (Phase 6.2.e, 6 sessions, 2026-08-31) —
  full migration COMPLETE. New `crate::wasmos_imports` module
  covers all 6 wit-bindgen Host interfaces (compression, dns,
  wal_frames, http, s3_base, extension_loader). Composite
  `install_sqlink_imports(imports, dns_policy, http_policy,
  s3_granted)` registers all six. Established the design-tier
  ladder for state capture:
    - Stateless (compression, wal_frames, extension_loader)
    - `Arc<Option<Policy>>` for read-only Clone-shaped policy
      fields (dns, http)
    - Copy field capture (s3_granted: bool for s3_base) —
      simplest possible
    - No `Arc<Mutex<State>>` wraps needed (unlike Phase 6.2.d.2's
      SharedExtensionState) because sqlink's ProviderState
      never mutates the relevant fields after construction.
  Additive alongside the existing wit-bindgen path; wiring the
  wasmos install path into sqlink's actual load flow is Phase
  6.2.e-b follow-up work. Coordination sidestep: only pulled
  wasmos-runtime-api (no datalink coupling, no wasmtime
  version force), so sqlink's 46.0.1 + component-model-async
  pin and its `d1e5984`/`9a150a4` datalink pins stayed intact
  — no rev-alignment needed for the whole arc. Commits:
  compression `981c878c`, dns `ba930b31`, wal_frames
  `e1cf2bea`, http `4ddc97c6`, s3_base `d62df513`,
  extension_loader `c612a4a7`.

### Not migrated — unblocked, awaiting consumer-team schedule

- **Ducklink's `ExtensionStoreState`** (Phase 6.2.d.2) — the
  production extension loader. **27/27 interfaces registered**
  on the wasmos install path 2026-08-31 across fourteen
  sub-sessions in one execution arc. Full-behavior migration
  complete for 26/27 interfaces; the remaining runtime
  interface has its main Host trait migrated (2 methods) with
  10 sub-traits (5 XxxCallback constructors + 5 XxxRegistry
  method-carriers) deferred to Phase 6.2.d.2-p+ pending WIT
  resource-method mangling overrides.
  - `-a` (`b85c1426`): LifecycleHost — first proof of pattern
    via `#[host_iface(sync)]`.
  - `-b` (`28bdeab9`): 4 stateless — types, encoding,
    compression, files-reg. Composite `install_extension_
    imports` fn.
  - `-c` (`6751b736`): 3 state-touching — parser, optimizer,
    settings. Establishes `SharedExtensionState = Arc<Mutex<
    ExtensionStoreState>>` pattern.
  - `-d` (`d8f482d9`): 6 record-carrying — index, collation
    (Unsupported), coordinate_system, storage, log_storage,
    query.
  - `-e` (`d11d9ab0`): 3 services-delegating — config (9
    methods), logging, nested_exec. Adds `services_mut()`
    accessor + Configerror/Loglevel/Logfield/ExecResult mirrors.
  - `-f` (`49710144`): secret — SecretParam mirror, 2 methods.
  - `-g/h` (`1bc91ff4`): macro_ext, types_ext, files. New
    mirrors DetectionMode/ReplacementScan/CopyHandler +
    lookup_table_handle_name accessor.
  - `-i` (`f0133993`): arrow_ext + shared LogicalType/
    DecimalShape/Columndef mirrors (23-arm WitVariant
    covering the WIT logicaltype variant; unblocks 4
    downstream interfaces).
  - `-j` (`11e4143b`): table_stream + shared Funcarg mirror
    (reused by runtime_ext + parts of runtime).
  - `-k` (`3f3c4930`): runtime_ext + Funcflags/Funcopts/
    NullHandling mirrors.
  - `-l` (`3ddfddcc`): catalog PARTIAL — register_logical_type
    + register_macro fully migrated; register_cast stub
    pending Resource<T> integration. New mirrors:
    CatalogLogicalType (distinct from types::LogicalType),
    CastKind, CastSpec, MacroDef.
  - `-m` (`694ef654`): Resource<T> integration —
    catalog::register_cast promoted from stub via
    `#[derive(HostResourceType)]` `CastCallback` marker +
    Resource<T> arg reading `.handle()`. file_lock added with
    `LockHandle` marker + Resource<T> return via
    `Resource::from_raw` + classifier-emitted
    `ctx.new_typed_resource` lowering.
  - `-o` (`6c836723`): runtime main Host trait —
    get_capability + list_capabilities. Exercises Phase 6.12
    Session 3c's Capability variant with 5 Resource<T>-
    payloaded arms via `#[wit_ctx]`. 5 new resource markers
    (ScalarRegistry/TableRegistry/AggregateRegistry/
    PragmaRegistry/MacroRegistry). Capabilitykind WitEnum
    (7 arms). 3 new init_*_registry accessors on
    ExtensionStoreState.
  - `-p` (`85e788c0`): runtime sub-traits — proves the WIT
    resource-method mangling override pattern
    (`#[method("[method]xxx-registry.register-...")]` /
    `#[method("[constructor]xxx-callback")]` /
    `#[method("[resource-drop]xxx-...")]`). 17 new sub-trait
    methods: 5 XxxCallback resources (Scalar/Table/Aggregate/
    Pragma/Cast) × 3 methods each (constructor + call
    Unsupported + drop) + MacroRegistry (register_scalar
    Unsupported + drop). Vec<Value> passthrough for the
    XxxCallback.call args avoids needing Duckvalue /
    Invokeinfo / Rowbatch / Resultset mirrors.
  - `-q` (`63d2973b`): last 4 XxxRegistry sub-traits —
    ScalarRegistry, TableRegistry, AggregateRegistry,
    PragmaRegistry. 8 methods total (register with real body +
    drop each). Validates callback kind, converts wasmos-native
    Funcarg/LogicalType/Funcopts/Extopts to reg::* neutral
    shapes via to_reg(), pushes into per-registry buffer or
    (pragma) direct to pending_pragmas. 6 new pub accessors +
    2 error enums on ExtensionStoreState. Runtime interface
    method-level parity NOW COMPLETE (27/27 methods).

  Enabled by a coordinated rev-alignment step landed same day
  on datalink (`7582f1d`) + ducklink (`7a1fa9e9`) — all 7
  wasmos + datalink git-rev pins across the two repos unified.

  **All 27 interfaces registered on the wasmos install path.**
  Composite `install_extension_imports_stateful` now covers
  every wit-bindgen `impl <iface>::Host for ExtensionStoreState`
  in the extension SPI. Full-behavior parity for 26/27; runtime
  interface method-level parity 27/27 (main Host trait +
  MacroRegistry + 5 XxxCallback resources + 4 XxxRegistry
  resources).

  **Only remaining work**: file_lock's HostLockHandle
  resource-lifecycle trait (Phase 6.2.d.2-n) — release method
  (`[method]lock-handle.release`) + destructor
  (`[resource-drop]lock-handle`). Both blocked on wasmos-side
  gaps (HostImports lacks a destructor-registration API).
  Non-blocking for consumers using the wit-bindgen path for
  real lock lifecycle.

  Non-blocking for consumers who use the wit-bindgen path for
  real lifecycle / sub-trait methods.

  Stateful integration tests still deferred pending an
  `ExtensionStoreState` fixture (WasiCtx + ExtensionServices
  stub + CallbackRegistry).

  See `phase-6-2-d-2-recon.md` §Refresh 2026-08-31.
- **Ducklink's `DotcmdState`** (Phase 6.2.d.3) — LANDED
  2026-08-31 on ducklink main (`0d04ae7b`). Single-interface
  migration (`duckdb:dotcmd/spi` with 2 methods: query, edit)
  via `crate::dotcmd_wasmos::SpiHost` +
  `install_spi_imports(imports, core, current_connection)`.
  Cleaner than ExtensionStoreState — DotcmdState's fields are
  already `Arc<Mutex<...>>`-shaped so the handler captures the
  two shared handles individually (no wrap-the-whole-state
  pattern needed). Additive alongside the existing wit-bindgen
  path. Behavior tests deferred to Phase 6.2.d.3-b pending a
  live `CoreExecution` fixture.
- **`girder-runtime`** — all wasmos-side primitives landed at
  Phase 6.5.a-d. Consumer refactor per Phase 4.6.a G2
  disposition + the girder team's schedule. Migration guide at
  `phase-6-5-girder-migration-guide.md`.
- **`tvm-wasm` non-raw paths** — the raw-path arc (Phase 6.9.a)
  closed 2026-08-31 and covered the `add_raw_imports*` /
  `add_raw_shared*` surfaces. The remaining ~570 wasmtime hits
  (`TvmBuilder::build` returning `(Engine, Store, Linker)`,
  `add_shared_to_linker`, `add_concurrent_to_linker`,
  `add_per_actor_to_linker`, imported-region setup,
  `RuntimeMemoryRegion<Store<T>>` impl, etc.) need a
  coordinated `TvmBuilder::for_wasmos()` design — likely
  aligning with the girder pickup session since girder is the
  primary intended consumer. No wasmos-side blockers. See
  `phase-6-9-tvm-wasm-recon.md` §Session 3 for the 17-call-site
  audit that classified this remaining work.

### Not yet actively considered

- **`wasm-continuity`** (~79 wasmtime hits, 16 files) —
  Phase 0 inventory + recon landed at
  `inventory-wasm-continuity.md` +
  `phase-6-10-wasm-continuity-recon.md`. Distinctive twist:
  uses wasmtime's cooperative-preemption API
  (`PreemptibleRunner`, `UpdateDeadline::YieldCustom`) —
  the only peer-repo inventory to show advanced-runtime
  feature usage wasmos doesn't model. **D1 (bridge) chosen
  2026-08-30** over the recon's D3 recommendation:
  `-preemption-wasmtime` leaves a wasmtime API exposed
  which is exactly what ADR-0029 exists to eliminate.
  **Sessions 1 + 2 + 3 + 4 all LANDED** (2026-08-30) —
  D1 arc complete. Session 1: API surface +
  `WASMOS_COOPERATIVE_PREEMPTION` capability +
  conformance-check shape. Session 2: wasmtime v48 + edge
  adapter impls end-to-end. Session 3: three positive-path
  conformance checks + two new component fixtures — v48 +
  edge now at 59/59 (100% of the suite, 0 skipped).
  Session 4 (peer-side): the wasm-continuity team's
  `wasm-continuity-preemption-wasmos` crate landed
  alongside their existing `-preemption-wasmtime`.
  Consumers now pick per-workload: wasmtime-native for
  tightest coupling, wasmos-bridged for runtime-swappable
  substrate integration. See the recon's
  "Execution status" section for detail. The historical
  `wasmtime = "47"` pin has been bumped to `48.0.x` on the
  wasm-continuity side as part of the ecosystem-wide
  upgrade — no co-existence blocker remains.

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
- ~~**Sync `HostCall` variant**~~ — LANDED 2026-08-31. See
  "Recently landed" below.

## Non-wasmtime adapters

- **WAMR adapter** — LANDED 2026-08-30 as `wasmos-runtime-wamr`.
  See the crate entry under "Runtime crates" for the shape +
  `phase-6-11-wamr-adapter-recon.md` for the design + per-
  session execution notes. Execution surfaced four real recon
  corrections; the cross-runtime differential harness surfaced
  + fixed 5 conformance-suite / adapter bugs the wasmtime-only
  inventory had missed. Session 6 (polish) has no known work.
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
  conformance suite through both wasmtime adapters N times
  (default 5, override via `WASMOS_PERF_RUNS`), prints
  mean/min/max + LTS-vs-edge delta + per-module comparison.
  Release build; ~10-20s per run × N × 2 adapters. Not
  CI-gated; manual trigger before merging changes touching
  marshalling / WitBridge / import machinery.
- `cargo run --release -p wasmos-runtime-perf --features wamr`
  — same harness with the WAMR adapter added as a third row.
  Reports a WAMR-vs-v48 cross-runtime comparison section
  (both a total-time note that flags the partial-capability
  caveat, and a per-module table restricted to modules WAMR
  actually ran). Adds ~30s of WAMR C-library build time on
  the first build. Manual trigger; typically after a change
  to the WAMR adapter or to the `CoreImports` / `SharedMemory`
  path that affects both adapter families.

## Ready-to-execute next sessions

Grouped by category. Within each, ordered by bounded-ness first.

### Blocked on operator

- **Publish the runtime crates to crates.io** — six
  `cargo publish -p ...` commands in dep order (see
  `publish-to-crates-io.md`). Requires operator credentials +
  namespace-ownership decision. Unblocks version-pinning for
  every consumer. Dev + CI gates all in place
  (`publish-check`, `quickstart-example`, `doc`, `doc-md-check`).

### Consumer-side migrations (peer-team schedules)

Every migration below has a landed recon + concrete plan; each
runs on its respective team's schedule. Zero wasmos-side work
remaining for any of them.

- **Ducklink** — Phases 6.2.d.2 (`ExtensionStoreState`), 6.2.d.3
  (`DotcmdState`), 6.2.e (sqlink async). 2-3 sessions each on
  the ducklink team. See `phase-6-2-d-2-recon.md`.
- **Girder consumer migration** — per
  `phase-6-5-girder-migration-guide.md`.
- **wasm-cm D1 wasmos-backed provider** — 7-9 sessions on the
  wasm-cm team. See `phase-6-8-wasm-cm-recon.md`.
- **tvm-wasm D2 in-place rewrite** — 6-8 sessions on tvm-wasm
  side + 2-3 on girder-side pickup. See
  `phase-6-9-tvm-wasm-recon.md`. Perf-sensitive; run
  `just perf-report` (Recipes) before/after to catch
  regressions.
- **wasm-continuity** — team picked **D1 (bridge)** on
  2026-08-30. **Full D1 arc LANDED same day** — Sessions
  1-3 on the wasmos side + Session 4 (peer-side
  `wasm-continuity-preemption-wasmos` crate) all shipped.
  See `phase-6-10-wasm-continuity-recon.md` "Execution
  status" section for detail.

### Session-sized wasmos pickups (no blockers)

- **Runtime metadata additions** — e.g.
  `Runtime::supported_wit_shapes()`, `RuntimeMetadata::features()`.
  Additive; no concrete driver yet.
- **Optional WitBridge shapes** — `FixedLengthList`,
  `ErrorContext`, `Future`, `Stream`. Manual `impl WitBridge`
  today; land blankets if / when a workload asks (recon
  discipline: don't speculate).

### Recently landed (this arc)

Compressed history — full detail lives in the recon docs
referenced by each bullet.

- **Phase 6.9.a — tvm-wasm raw-path portability** (4 sessions,
  2026-08-31) — `tvm-wasmtime::raw_linker_wasmos` module with
  all 26 handlers + `add_raw_shared*` aliases; cross-instance
  shared-host test; Phase 6.9.b bench measured ~700-900ns
  constant overhead per call. See
  `phase-6-9-tvm-wasm-recon.md` §Sessions 1-4 +
  `tvm-wasm/docs/wasmos-overhead.md`.
- **`SyncHostCall` sibling** (1 session, 2026-08-31) — new
  sync trait pair `SyncHostCall` + `SyncMethodHandler` +
  `sync_method_handler!` macro + `SyncHostCallBuilder` +
  `HostImports::register_sync` in `runtime/api`. Consumers
  whose Host impls are naturally sync (ducklink's shape) write
  `impl SyncHostCall` instead of `async fn call { sync_body }`;
  registration wraps in `SyncHostCallAdapter` so the adapter
  surface (v48 / edge / WAMR) is unchanged. Sync body runs on
  the poll thread — no tokio bridging (test verifies caller
  thread id). 6-test companion suite covers dispatch, unknown-
  method error, silent-override, register_sync integration,
  async+sync coexistence in one `HostImports`, and the
  poll-thread contract.
- **`#[host_iface(sync)]` attribute variant** (same-session
  follow-on, 2026-08-31) — the `#[host_iface]` macro gains
  a `sync` mode: `#[host_iface(sync)]` emits `impl SyncHostCall`
  (no `#[async_trait]`, no `.await` in dispatch) instead of
  `impl HostCall`. Same classifier + arg-lifting + auto-
  kebab-case + `#[method("...")]` override support as the
  async variant. Wrong-flavour fns carrying `#[method]` now
  error with a mode-aware message. Consumer surface: swap
  the attribute, drop the `async` keyword on each fn, keep
  everything else. 6-test integration suite at
  `runtime/api/tests/host_iface_sync.rs`.
- **Phase 6.13 — CoreImportContext + register_static + WAMR
  Instance access** (4 sessions, 2026-08-31) —
  `CoreImportCtxImpl` + `with_guest_memory{_mut}` zero-copy
  variants + `CoreImports::register_static<F>` monomorphized
  dispatch + WAMR real Instance access via TLS + wamrx safe
  Memory API. Prereqs for Phase 6.9.a; landed in the same
  merge arc. See `project_runtime_abstraction_adr_0029` memory.
- **Phase 6.12 — `WitBridgeCtx`** (6 sessions, 2026-08-30) —
  ctx-aware sibling of `WitBridge` (Sessions 1-2), consumer-
  side sibling shapes on wasm-cm (Session 3), trait-hierarchy
  restructure removing the blanket in favor of explicit
  forwarders (Session 3b), consumer merge + classifier extension
  (Session 3c), WIT tuple wire-shape polish (Session 3d).
  Resource<T> now marshals transitively inside variant
  payloads / record fields / Option / Vec / tuple / Result /
  HashMap / BTreeMap. All three CM-host modeling gaps closed
  + wire-compatible with bindgen!-hosted equivalents. See
  `phase-6-8-wasm-cm-recon.md` §"Wasmos-side follow-ups" #3.
- **Phase 6.8 — wasm-cm CM host lifting** (10 sessions,
  2026-08-30) — 6.8.a wasmos-backed provider skeleton
  (`hosts/wasmos`, 3 sessions), 6.8.b CM host bindgen!
  replacement (`hosts/wasmos-cm`, 4 sessions), 6.8.c three-way
  differential harness (2 sessions), 6.8.d CI integration
  (1 session, fresh workflow — wasm-cm previously had no CI).
  Two coordinated wasmos-side macro extensions along the way:
  `Vec<T: WitBridge>` + `Option<T: WitBridge>` /
  `Option<Resource<T>>` in `#[host_iface]`. See
  `phase-6-8-wasm-cm-recon.md`.
- **WAMR adapter** (Sessions 1-5, 2026-08-30) — first
  non-wasmtime adapter under ADR-0029 §7.1. See
  `phase-6-11-wamr-adapter-recon.md`.
- **Cross-adapter differential + intersection-only mode**
  (2026-08-30) — `DiffMode::IntersectionOnly` +
  `tests/v48_vs_wamr.rs`. Surfaced 5 conformance-suite/adapter
  bugs.
- **Cross-adapter perf harness** — LANDED as `just
  perf-report`; extended 2026-08-30 with a `wamr` feature +
  cross-runtime WAMR-vs-v48 delta section. See Recipes.
- **dep-check pub-API scanner generalisation** (2026-08-30) —
  parametric `scan_pub_leaks(crate_src, forbidden_prefixes)`
  in `runtime/dep-check/src/api_scan.rs`.
- **`ADAPTER_GUIDE.md` sync-adapter + partial-capability
  sections** — WAMR-recon follow-ups.
- **Every peer-repo recon** — ducklink, wasm-cm, tvm-wasm,
  wasm-continuity, WAMR. See related-docs list below.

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

- `coordination-messages/` — drafted messages to each peer-repo
  team + the operator, ready-to-send once you're ready to
  coordinate the migration handoffs + crates.io publish.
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
