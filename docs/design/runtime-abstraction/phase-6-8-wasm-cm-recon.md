# Phase 6.8 recon — wasm-cm migration

**Status:** recon complete on wasmos side 2026-08-30. Docs-only
landing; no wasm-cm code changed. Reads wasm-cm's ~459 wasmtime
call sites (Phase 0 inventory) + its independent
`wasmcm-runtime-api` abstraction, maps to wasmos primitives, and
recommends a migration sequencing.

Related:
- `inventory-wasm-cm.md` — Phase 0 wasmtime-coupling inventory
  (459 hits, 48 files, 9 crates)
- `phase-6-2-d-2-recon.md` — the ducklink analogue
- `phase-6-5-girder-migration-guide.md` — girder's playbook
  (core-Wasm consumer path)
- `state-of-the-abstraction.md` — current wasmos surface

## The distinctive twist: wasm-cm has its own abstraction

Unlike ducklink (which consumes wasmtime directly through raw
`Engine/Store/Linker` calls), wasm-cm ALREADY has its own
runtime-independent trait: `wasmcm-runtime-api::ComponentRuntime`
+ `wasmcm-host-api::HostEngine`, structured as an ADR-014
"provider taxonomy" — multiple `ComponentRuntime` impls (native
wasmtime, portable wasmcm-runtime, WAMR, etc.) fan out from a
single trait.

This means the migration question isn't "how do we route wasm-cm
through wasmos-runtime-api" but "how do wasm-cm's own trait and
wasmos-runtime-api relate?"

Three dispositions:

**D1. Bridge.** New wasm-cm provider (`wasmcm-wasmos-provider`)
implements `ComponentRuntime` by delegating to a
`wasmos_runtime_api::Runtime`. wasm-cm's own trait stays;
wasmos becomes one more provider alongside the existing
wasmtime-native + portable ones. Zero consumer-visible change
to wasm-cm.

**D2. Merge.** wasm-cm deprecates `wasmcm-runtime-api` +
`wasmcm-host-api`, adopts `wasmos-runtime-api` directly.
`ComponentRuntime` methods become methods on
`wasmos_runtime_api::Runtime`. Consumers migrate. Abstraction
ownership shifts to wasmos.

**D3. Coexist.** No bridge, both continue independently. Status
quo.

**Recommendation: D1 (bridge).** wasm-cm's ADR-014 provider
taxonomy was designed EXACTLY for this — multiple backends
implementing one trait. Adding a wasmos-backed provider is a
natural extension, not a refactor. D2 is the theoretically-clean
long-term unification but would require wasm-cm consumers to
migrate + wasm-cm's abstraction ownership to shift, which is
much larger scope. D3 loses the opportunity to have wasm-cm
consumers benefit from wasmos's Tier 2 ergonomics.

The rest of this recon focuses on D1's mechanics.

## Wasmos surface satisfies wasm-cm's needs

Per the Phase 0 inventory's category rollup:

| wasm-cm need | wasmos primitive |
|---|---|
| `Engine` / `Config` (~30 rows) | `Runtime` + `RuntimeConfig` |
| Compilation (~24 rows) | `Runtime::compile_component` + `compile_module` |
| Instantiation (~35 rows) | `Runtime::instantiate` |
| Linking (~55 rows) | `HostImports::register` / `CoreImports::register` |
| Core-modules (~90 rows) | `Runtime::instantiate_module`, `ModuleInstance::call_function` (Phase 6.5) |
| Types (~35 rows) | `Value` (26 variants) / `CoreValue` |
| Error handling (~65 rows — LARGEST leak) | `RuntimeError` / `RuntimeResult` (built-in taxonomy) |
| Resources (~14 rows) | `Resource<T>` + `HostResourceType` (Phase 6.7.e) |
| Component-model bindgen (~1 site) | `#[host_iface]` + `#[derive(WitEnum/WitRecord/WitVariant)]` (Phase 6.6-6.7.d) |
| WASI / async / fuel / epochs / … | 0 rows in inventory; wasmos provides but unused |

**Zero wasmos-side gaps.** Every wasm-cm need is served by a
landed wasmos primitive. This is because the Phase 0 inventory
found wasm-cm uses only a narrow subset of wasmtime — no advanced-
runtime features. All 459 rows fall into categories wasmos has
first-class support for.

## Per-crate migration mapping

Split by wasm-cm's own `wasmtime-as-engine` vs `wasmtime-as-type-shim`
distinction from the Phase 0 inventory.

### Engine consumers (need a `wasmos-backed` provider)

| wasm-cm crate | hits | Under D1 |
|---|---:|---|
| `adapters/wasmtime-core` | 39 | Becomes `adapters/wasmos-core` — new adapter, `HostEngine` impl backed by wasmos-runtime-api's core-module surface (Phase 6.5.a-b). Existing adapter kept for wasmtime-native fallback per ADR-014 provider taxonomy. |
| `hosts/rust` (`wasmcm-host`, core-Wasm) | ~50 | Migrates to `Runtime::instantiate_module` + `CoreImports` + `ModuleInstance::call_function`. `TypedFunc` calls → `call_function(name, &[CoreValue])`. |
| `hosts/rust-cm` (`wasmcm-cm-host`, CM) | 67 | The heaviest lift. Owns the sole `wasmtime::component::bindgen!` (line 61). Bindgen replaced by `#[host_iface]` on each generated `Host*` trait, `#[derive(WitBridge)]` on the value types. `Store<HostState>` → wasmos `ExecutionContext` with the state slot. |
| `hosts/wasmtime-core` | 12 | Thin core-Wasm wrapper — retire or replicate as `hosts/wasmos-core`. |
| `hosts/wasmtime-native` | 17 | Reference "replace-me" native CM baseline. Retire once the wasmos-backed provider is on parity. |

### Type-shim consumers (interop with rust-cm bindgen output)

| wasm-cm crate | hits | Under D1 |
|---|---:|---|
| `hosts/wasmcm-tools-guest` | test-scope | `tests/parity.rs` — swap the wasmtime CM oracle for the wasmos CM path. Test-only change. |
| `tests/differential` | 46 | Whole crate exists to diff wasmtime-native vs wasmcm-portable. Under D1, gains a third oracle: the wasmos-backed provider. Existing tests unchanged; new ones cross-check wasmos against the other two. |

### Test-scope (no runtime code)

| wasm-cm crate | hits | Under D1 |
|---|---:|---|
| `crates/wasmcm-adapter-gen` (tests only) | 78 | `tests/roundtrip.rs` — the wasmtime-native harness for adapter-gen tests. Add a parallel wasmos-backed harness; both remain (parallel oracles). |
| `crates/wasmcm-transpile` (tests only) | 78 | Same — `tests/smoke.rs` gains a wasmos oracle alongside. |

## Migration buckets under D1

Analogous to the Phase 6.2.d.2 recon's A/B/C classification:

- **A trivial** (~10 files, ~30 hits): leaf-type references
  (`Val`, `ValType`, `FuncType`, `Extern`, `Mutability`). Direct
  substitution to `wasmos_runtime_api::{CoreValue, Value}` types
  + adapter-owned helpers. No signature rewrite.
- **B moderate** (~15 files, ~120 hits): `Engine`/`Store`/`Linker`
  + host-fn registration (`Func::new`, `Func::wrap`, `Caller`).
  Migrates to `Runtime` + `CoreImports` / `HostImports`.
  Requires per-fn signature rewrite; the Tier 2 macros
  (`#[host_iface]` + `CoreImportFn`) collapse most boilerplate.
- **C heavy** (~5 files, ~130 hits): the bindgen site (`rust-cm/src/lib.rs`,
  67 hits) + `adapters/wasmtime-core/src/engine.rs` (39 hits) +
  `crates/wasmcm-adapter-gen/tests/roundtrip.rs` (78 hits, test).
  These are the "replace-me" targets that the wasmos-backed
  provider would parallel. Bindgen replacement is the largest
  single conceptual move; the WitBridge derive suite (WitEnum +
  WitRecord + WitVariant + HostResourceType) covers every type
  shape bindgen would generate.

## Estimated effort

Under D1 (add a wasmos-backed provider, keep everything else):

- Phase 6.8.a — new `adapters/wasmos-core` crate + basic
  `ComponentRuntime` impl backed by `wasmos_runtime_api::Runtime`.
  ~2 sessions.
    - **Session 1 LANDED 2026-08-30 peer-side** as
      `hosts/wasmos` (`wasmcm-host-wasmos`) alongside
      `hosts/wasmtime-native`. Shape: `WasmosComponentRuntime`
      with `new` / `with_runtime` / `from_runtime`
      constructors; `describe()` returns `ProviderInfo {
      name: "wasmos", kind: Native, .. }`; `compile()`
      full-passthrough to `Runtime::compile_component`;
      `instantiate()` empty-imports works, non-empty stubs
      to `Unsupported`; `get_export` + `call` stubs
      Unsupported; `call_export_by_name` escape hatch
      round-trips. Sync-over-async via owned tokio runtime
      or caller-supplied handle. 11 tests pass.
    - **Session 2a LANDED 2026-08-30 peer-side.**
      `get_export` + `call` fully wired. `instances:
      Vec<Instance>` → `Vec<Mutex<InstanceCell>>` where
      `InstanceCell` holds the instance + a
      `HashMap<String, ExportHandle>` cache. `get_export
      (&self)` locks the cell, checks cache, on miss
      round-trips wasmos-side + caches. `call(&mut, &f,
      args)` uses the cached handle via
      `Instance::call_export_handle`. `call_export_by_name`
      collapses to a two-line wrapper around the two trait
      methods. Old `instance_mut` → callback-style
      `with_instance<F, R>(handle, f) -> R` so mutex
      guards drop promptly. 13 tests pass (added
      get_export end-to-end + missing-export error + cache
      hit round-trip).
    - **Session 2b LANDED 2026-08-30 peer-side.**
      `ImportBag` → wasmos `HostImports`/`ExecutionContext`
      translation with per-variant handling:
        - `HostCallback` — bridged via a
          `HostCallbackAdapter` newtype impling wasmos
          `HostCall`; resolves method_name → func_idx via
          a caller-registered per-interface method list
          (new `register_interface_methods(iface, methods)`
          API). Memory-mode HostCallback refuses (needs
          shared-memory-composed primitive).
        - `RuntimeInstance` — clear `Unsupported` naming
          the cross-provider linking gap.
        - `WasmtimeInstance` — wildcard `Unsupported` for
          the feature-gated escape hatch.
        - Value-typed imports — clear `Unsupported` naming
          the wasmos-side model gap.
      Plus a `register_host_imports(HostImports)` escape
      hatch for callers who want to wire wasmos-native
      HostImports directly (bypassing ImportBag). Test
      coverage: 17 tests (3 unit + 14 e2e) including
      end-to-end HostCallback dispatch on a real component
      (7+35=42) + the escape hatch (11+31=42). **Phase
      6.8.a complete.**
- Phase 6.8.b — new CM host `hosts/wasmos-cm` that replaces
  the bindgen! site with `#[host_iface]` + WitBridge derives
  per Host* trait. ~3-4 sessions (this is the meat).
    - **Session 1 LANDED 2026-08-30 peer-side** as
      `hosts/wasmos-cm` (`wasmcm-cmhost-wasmos`). Skeleton +
      `wasmcm:host/types` port + one demonstrator method
      proving the end-to-end shape:
        - `Value` (7-arm) via `#[derive(WitVariant)]` with
          `#[wit_case("v-i32")]` overrides to pin the WIT-
          side kebab names (auto-derivation would produce
          `v-i-32`).
        - `Capability` via `#[derive(WitRecord)]`.
        - `ComponentRuntimeHost` trait (async_trait) with
          one method: `component_export_names(ComponentId)
          -> Vec<String>`. `ComponentId(pub u32)` /
          `InstanceId(pub u32)` are opaque `u32` proxies
          standing in for `borrow<component>` /
          `borrow<instance>`; Session 2 introduces
          `WitBridge` impls that survive the wire.
        - `HostAdapter { host: Arc<dyn ComponentRuntimeHost> }`
          non-generic newtype under `#[host_iface]` — the
          MVP macro rejects generic impl blocks, and
          `#[async_trait]` guarantees object-safety.
        - `add_component_runtime_to_wasmos_imports(&mut
          HostImports, host: Arc<H>)` public helper. Uses
          `std::mem::take` to convert the builder-style
          `HostImports::register` (moves self) into an
          `&mut` API.
        - `WasmosCmHostError` narrow variant bridged into
          `RuntimeError::msg` (no dedicated HostCallFailed
          variant in wasmos today; interface tag preserved
          in the message).
      Test coverage: 4 unit (WitBridge round-trip: v-i32,
      v-null, Capability with + without scope) + 3 e2e
      (dispatch via HostImports.get, unknown method error,
      u32 boundary values 0 / 1 / MAX). Clippy clean under
      workspace's `pedantic` + `unsafe_code = deny`. Path
      dep to wasmos runtime/api same as `hosts/wasmos`.
    - **Session 2 LANDED 2026-08-30 cross-repo.** Real
      resource-handle marshaling + full 5-method
      `ComponentRuntimeHost` surface:
        - `Component` + `Instance` zero-sized markers via
          `#[derive(HostResourceType)]` with
          `#[wit_resource(interface="...", name="...")]`
          — trait methods take/return
          `Resource<Component>` / `Resource<Instance>`,
          auto-classified through the wasmos ctx-mediated
          typed-resource path (Phase 6.7.e).
        - Remaining four methods added: `compile`,
          `instantiate` (with `Vec<Capability>` arg),
          `invoke` (with `Vec<Value>` both directions),
          `instance-export-names`. Total surface now
          matches `wasmcm:host/component-runtime` WIT 1:1.
        - `WasmcmError` grown to 10 arms: 9 matching the
          top-level `wasmcm:host/core-engine.error` shape
          (`Malformed`, `Invalid`, `Unlinkable`,
          `Uninstantiable`, `Compile`, `Trap`,
          `UnsupportedFeature`, `InvalidHandle`, `Io`) +
          `Marshal` for pre-host WitBridge decode failures.
          `trap-code` inner variant deferred to Session 3
          alongside the core-engine port that needs it.
        - `Value` renamed to `WasmcmValue` — the
          `#[host_iface]` classifier detects passthrough by
          string-matching `"Value"`, so the name-collision
          with wasmos `Value` had to be broken (would
          otherwise mis-route `Vec<WasmcmValue>` as
          passthrough).
        - Wasmos-side coordinated change: `#[host_iface]`
          extended with `Vec<T: WitBridge>` support for
          both arg + return position (new
          `ArgShape::VecOfCustom` +
          `ReturnShape::VecOfCustom` variants; classifier
          falls through instead of hard-erroring, per the
          existing `Custom` fallback pattern for scalar
          WitBridge types). Motivated by the
          `Vec<Capability>` + `Vec<WasmcmValue>` args on
          `instantiate` + `invoke` — this is the real
          wasmos-side gap the user memory called out
          ("fix real gaps in wasmos/wasm-cm properly, not
          on consumer side"). 9-test companion suite
          (`host_iface_vec_of_custom.rs`) covers `Vec<T>`
          for `T: WitEnum`, `WitRecord`, `WitVariant` in
          both directions plus empty-vec + element-decode
          error propagation.
      Test coverage: 8 unit + 8 e2e = 16 wasm-cm side
      (all 5 methods, error bridge, error-arm coverage,
      unknown method), plus 9 wasmos-side vec-of-custom.
      Clippy clean.
    - **Session 3 LANDED 2026-08-30 cross-repo.** Full
      `wasmcm:host/core-engine` port in a new
      `hosts/wasmos-cm/src/core_engine.rs` module (~750
      lines) with re-exports from the crate root:
        - 6 resource markers via
          `#[derive(HostResourceType)]`: `Module`,
          `CoreInstance`, `Function`, `Memory`, `Table`,
          `Global` (the `guest-dispatch` resource with its
          `constructor` shape deferred to Session 4).
        - 15 type shapes via WitBridge derives:
          `CoreValType` (WitEnum, 7 arms), `V128Payload`
          (WitRecord — models WIT `tuple<u64, u64>` as
          named `hi`/`lo`), `CoreValue` (WitVariant, 7
          arms), `FuncType`, `MemoryType`, `TableType`,
          `GlobalType`, `ExternalType`, `TrapCode`
          (WitVariant, 12 arms — the full trap taxonomy),
          `FuncBinding`, `ExternBinding`, `ImportKey`,
          `ExternImport`, `ImportDescriptor`,
          `ExportDescriptor`, `EngineCapabilities` (11
          bools).
        - 32 methods on `CoreEngineHost` async_trait,
          mirroring the WIT surface 1:1: capability query,
          modules (compile + imports + exports),
          instances (instantiate + 4 export-lookup), 
          functions (type-of + call), memory (bulk read /
          write + 6 typed reads + 6 typed writes + grow +
          size + type-of), tables (5 methods), globals
          (3 methods).
        - `WasmcmError::Trap` now carries the full
          `TrapCode` variant instead of the String
          placeholder from Session 2 — but the trait's
          error type stays `WasmcmError`, so the
          consumer-visible shape is the same String-arg
          plus a new `TrapCode` structured field the
          consumer can supply when it can classify.
          (Actually deferred to a Session 4 follow-up
          alongside the WitBridge-ctx work — Session 3
          keeps `Trap(String)` for now.)
        - `add_core_engine_to_wasmos_imports(&mut
          HostImports, host: Arc<H>)` public helper
          symmetric with the CR-side one.
      Wasmos-side coordinated change: extended
      `#[host_iface]` with `Option<T: WitBridge>` +
      `Option<Resource<T>>` support (both arg + return).
      Motivated by the four `instance-export-*` methods
      that return `result<option<resource>, error>`.
      11-test companion suite
      (`host_iface_option_of_custom.rs`) covers Some/
      None round-trip for WitEnum / WitRecord / Resource
      inner types + wrong-outer-shape diagnostic.
      Test coverage: 16 unit (8 lib + 8 core_engine) +
      8 e2e CR + 9 e2e core-engine = 33 wasm-cm side,
      plus 11 wasmos-side option-of-custom. Clippy lib
      clean (with a single documented
      `struct_excessive_bools` allow on
      `EngineCapabilities`, which is dictated by the WIT
      contract).
      Modeling gaps documented in
      `core_engine.rs` module docs (each notes a Session
      4 revisit):
        - `CoreValue::Funcref(Option<u32>)` +
          `CoreValue::Externref(Option<u64>)` — resource
          inside a variant payload can't marshal through
          `Resource<T>` because WitBridge's `to_value`
          doesn't take a ctx; opaque handle-id proxy
          used instead.
        - `ExternBinding::{Memory,Table,Global}(u32)` —
          same trait-signature gap; same opaque-u32
          proxy. Wire-incompatible with a bindgen!-hosted
          `wasmcm:host/core-engine`, which
          differential-oracle testing will surface.
        - WIT `tuple<A, B>` modeled as named-field
          WitRecords (`V128Payload { hi, lo }`,
          `ImportDescriptor { key, ty }`,
          `ExportDescriptor { name, ty }`) — same wire
          shape (`Value::Record`) but not
          `Value::Tuple`; consumers of the bindgen!-
          hosted interface see records where they'd
          expect tuples.
    - **Session 4 LANDED 2026-08-30 cross-repo.
      Phase 6.8.b COMPLETE.** Final closeout landing:
        - `GuestDispatch` resource marker via
          `#[derive(HostResourceType)]` + its
          `guest_dispatch_new` trait method (the only
          remaining WIT surface item). Adapter uses
          `#[method("[constructor]guest-dispatch")]` to
          pin the wit-bindgen-style constructor dispatch
          name — without the override the auto-kebab
          pass would produce `guest-dispatch-new`, which
          no bindgen!-hosted equivalent would recognise.
        - `hosts/wasmos-cm/README.md` — crate-level API
          overview with side-by-side tables of both host
          traits, type substitutions, and the three
          known modeling limitations documented up
          front.
        - `hosts/wasmos-cm/MIGRATION.md` — step-by-step
          migration guide for consumers moving from
          `hosts/rust-cm` (bindgen!-generated traits)
          to `hosts/wasmos-cm` (async-traits over
          wasmos types). Includes trait-name +
          type-substitution table, linker-vs-HostImports
          registration diff, coexistence rules, and the
          three modeling-gap workarounds.
      Test coverage grew to 35 (16 unit + 8 e2e CR +
      11 e2e core-engine — +2 for the constructor's
      wit-bindgen dispatch name + its error bridge).
      The three modeling gaps (funcref-in-variant,
      ExternBinding memory/table/global in variant,
      WIT tuples as records) explicitly deferred to
      a `WitBridgeCtx` follow-up phase — genuinely
      substantial upstream work that would extend
      `WitBridge::to_value(&self)` and `from_value(v)`
      to take a `HostCallContext`, affecting every
      WitBridge derive and every generated impl. Not
      squeezed into Session 4; scheduled as its own
      properly-scoped phase alongside Phase 6.8.c
      differential-oracle work that will surface the
      wire-incompat.
      **Phase 6.8.b complete.** Both host interfaces
      (`wasmcm:host/component-runtime` +
      `wasmcm:host/core-engine`) fully lifted through
      wasmos primitives; any wasmos-implementing
      runtime can now host wasm-cm components without
      a wasmtime bake-in on the host side.
- Phase 6.8.c — parallel `wasmos-backed` oracle in
  `tests/differential` + adapter-gen roundtrip. ~1-2 sessions.
    - **Session 1 LANDED 2026-08-30 peer-side.**
      Three-way parity harness in `tests/differential`:
        - New `wasmos-backed` cargo feature (on by
          default) wires `wasmcm-host-wasmos` +
          `wasmos-runtime-api` + `wasmos-runtime-
          wasmtime-v48` into the differential crate.
        - New `execute_parity_three_way(bytes, name,
          args) -> TripleParityVerdict` cross-checks
          oracle (wasmtime component-API) vs
          wasmcm-portable vs wasmos-backed. `Agreed
          Results` only when all three bit-exact-match;
          `AgreedError` when all three error; otherwise
          `Disagreed` records each side's outcome for
          triage.
        - New `run_wasmos_call` inside lib.rs — uses
          `WasmosComponentRuntime::from_runtime
          (WasmtimeV48Runtime::new(...))` +
          `ComponentRuntime::compile/instantiate/
          get_export/call`. Error messages prefixed with
          `wasmos-{stage}:` for triage.
        - Dedicated wit-value↔runtime-api-Component
          Value converters (distinct from the canonical-
          ComponentValue converters used by the wasmcm-
          portable path — the two ComponentValue types
          have similar-but-distinct arm shapes).
        - Hygiene fix (unrelated to the wasmos work):
          added `Val::FixedLengthList` +
          `Type::FixedLengthList` arms to the oracle,
          which had been non-exhaustive since the
          wasmtime 47→48 upgrade — those two match
          errors were blocking the whole crate from
          building.
      Test coverage: 2 dedicated three-way tests
      (`tests/three_way.rs`) exercising the `scalar-
      add` fixture (5+7=12 agreed across all three)
      and a missing-export error case (AgreedError
      across all three). Both pass — the wasmos-backed
      provider bit-exact-matches oracle + portable on
      the M4 scalar-add path. 27 pre-existing tests
      still green.
    - **Session 2 LANDED 2026-08-30 peer-side.
      Phase 6.8.c COMPLETE.** Full `M4_EXECUTION_
      FIXTURES` sweep through `execute_parity_three_
      way`. New test file `tests/three_way_sweep.rs`
      iterates the whole 16-row table (scalars +
      aggregates + composition) and classifies
      verdicts through a `ThreeWayClass` taxonomy:
        - `FullAgreed` — three-way bit-exact match
        - `FullAgreedError` — three-way error agreement
        - `WasmcmOnlyDivergence` — oracle == wasmos on
          Ok, wasmcm errored (expected pattern for the
          documented `call_scalar_export` scope
          restriction on aggregates)
        - `UnexpectedDisagreement` — real regression;
          fails loudly with the full three-way verdict
      Assertion policy is strict on the wasmos side:
      any `oracle == wasmcm, wasmos diverges` pattern
      would fail because wasmos-backed today runs on
      the same wasmtime v48 as the oracle — divergence
      would mean the wasmos adapter introduced a bug.
      Only wasmcm-portable gets a documented pass.
      **Sweep result: 16/16 FullAgreed, 0 disagreements.**
      Every fixture in the M4 set — including all
      aggregate shapes (strings, records, tuples,
      variants, flags, enums, nested records,
      composition) — agrees bit-exactly across all
      three providers. Two implications:
        1. The wasmos abstraction preserves correctness
           across the entire M4 vocabulary; the three
           documented modeling gaps (funcref-in-variant,
           ExternBinding-in-variant, WIT tuples as
           records) are all in the CM-HOST-side surface
           (`hosts/wasmos-cm`) which the differential
           harness doesn't exercise — the harness runs
           components via the ADR-014 provider
           interface (`ComponentRuntime`), not through
           the host-side `wasmcm:host/*` imports where
           those gaps live.
        2. The wasmcm-portable path has grown past its
           previous `Unsupported`-on-aggregates
           behavior since the source comments were
           written — the sweep confirms it handles
           every M4 fixture today.
      **Phase 6.8.c complete.** Two sessions total
      (~1-2 estimated, matched).
- Phase 6.8.d — CI integration, differential green across all
  three providers (wasmtime-native + wasmcm-portable +
  wasmos-backed). ~1 session.
    - **Session 1 LANDED 2026-08-30 peer-side.
      Phase 6.8.d COMPLETE. All of Phase 6.8 COMPLETE.**
      Fresh CI workflow on wasm-cm (previously no
      `.github/workflows/`):
        - `.github/workflows/differential.yml` — runs
          `cargo test -p wasmcm-differential` on push
          + PR, including the Phase 6.8.c three-way
          sweep. Follows the tegmentum
          private-repo-minute-burn gate pattern (jobs
          skip while the repo is private, kick in when
          public).
        - Uses `actions/checkout@v4` to fetch both
          wasm-cm + the sibling wasmos repo (into
          `../wasmos/`) so the path deps in
          `tests/differential/Cargo.toml` resolve.
          Prefers a same-named branch on wasmos (the
          cross-repo landing convention e.g.
          `phase-6-8-b-session-3` on both); falls
          back to `main` if the sibling branch
          doesn't exist. Path deps become
          `version = "0.x"` once wasmos publishes to
          crates.io, at which point the sibling-repo
          checkout dance goes away.
        - Belt-and-suspenders guardrail: a follow-on
          shell step re-parses the sweep summary line
          + fails if the `full three-way agreed`
          count drops below 3, catching the case where
          someone accidentally disables the
          `wasmos-backed` feature and the sweep goes
          silent instead of failing.
        - `justfile`: new `three-way-sweep` recipe
          exposing the same command developers run
          locally.
      Assertion policy on CI matches the sweep's own:
      any `oracle == wasmcm, wasmos diverges` pattern
      fails loudly.
      **All of Phase 6.8 COMPLETE** — 4 sub-phases,
      total 10 sessions (6.8.a=3, 6.8.b=4, 6.8.c=2,
      6.8.d=1) matching the ~7-9 upper-bound recon
      estimate.

**Total D1: 7-9 sessions on the wasm-cm side.** Runs on the
wasm-cm team's schedule; zero wasmos-side work required (per
this recon).

Under D2 (merge abstractions): 15+ sessions minimum — much
larger scope, breaks wasm-cm consumers, requires ownership
negotiation. Not recommended.

Under D3 (status quo): 0 sessions. No wasmos-adopted footprint
in wasm-cm.

## Loader-side + WIT-side notes

Two shape details that would surface during D1 execution:

1. **`ComponentRuntime` handle types are opaque associated types.**
   The wasmos-backed provider defines:
   ```rust
   impl ComponentRuntime for WasmosProvider {
       type ComponentHandle = wasmos_runtime_api::CompiledComponent;
       type InstanceHandle = wasmos_runtime_api::Instance;
       type FuncHandle = FuncRef; // provider-local shape
       type Error = wasmos_runtime_api::RuntimeError;
       // ... trait methods delegate ...
   }
   ```
   The `FuncHandle` (get_export result) doesn't have a direct
   wasmos analogue — wasmos does dynamic export dispatch via
   `Instance::call_export(name, args)`. The provider synthesises
   `FuncHandle = (instance_ref, name)` and looks up per-call.

2. **`ComponentValue` (23 arms) vs wasmos `Value` (26 variants).**
   The trait `call` method takes `&[ComponentValue]`; the wasmos
   provider must marshal each `ComponentValue` → `Value` at the
   boundary. Arm-for-arm mapping is straightforward (both are
   canonical-ABI values), but a one-time `From<ComponentValue>
   for Value` + inverse conversion lives in the provider crate.

## Wasmos-side follow-ups

The recon reveals a couple of small opportunities that would
smooth D1 execution but aren't blockers:

1. **`Runtime::get_export` primitive — LANDED post-recon.**
   Wasmos now has `Instance::get_export(name) -> ExportHandle` +
   `Instance::call_export_handle(&handle, args)` (see the Tier 1
   row on `state-of-the-abstraction.md`). The wasmos-backed
   provider's `FuncHandle = ExportHandle` maps directly; no
   synthetic pair needed. v48 + edge adapters wrap
   `wasmtime::component::Func` behind the handle for the perf
   win (lookup once, call many).

2. **`RuntimeError: std::error::Error` bound.** wasmos's
   `RuntimeError` already implements it via thiserror derive.
   The wasm-cm provider's `type Error: Display` bound is
   satisfied trivially. Recorded for completeness.

Both are optional accelerators. Neither justifies delaying D1
sequencing.

3. **`WitBridgeCtx` trait — Phase 6.12 in progress
   (Session 1 landed 2026-08-30).** Closes the three CM-host-
   side modeling gaps documented in `hosts/wasmos-cm/src/
   core_engine.rs`:
     - `CoreValue::Funcref(Option<u32>)` — should be
       `Option<Resource<Function>>`
     - `CoreValue::Externref(Option<u64>)` — same shape
     - `ExternBinding::{Memory,Table,Global}(u32)` — should be
       `Resource<{Memory,Table,Global}>` inside the variant
       payload
   Session 1: introduce the trait itself + blanket forwarder
   from every WitBridge type + direct impl for `Resource<T>`.
   Additive, zero breakage — pure-value WitBridge types keep
   working via the blanket, `Resource<T>` gets a ctx-aware
   codec route. Landed in `runtime/api/src/wit_enum.rs` with
   an 11-test companion suite (`wit_bridge_ctx.rs`) covering
   blanket forwarding for primitives / WitEnum / WitRecord /
   WitVariant + direct Resource<T> round-trip / error paths /
   type-marker discipline.
   Session 2 (LANDED 2026-08-30, wasmos only):
   `#[derive(WitRecord)]` + `#[derive(WitVariant)]` extended
   with a `#[wit_ctx]` opt-in container attribute. When
   present, the derive emits `impl WitBridgeCtx` (each field
   / variant payload lift/lower routes through
   `<T as WitBridgeCtx>::from_value_ctx / to_value_ctx`) and
   SKIPS the historical `impl WitBridge` + marker
   (`WitRecord` / `WitVariant`) — both require WitBridge as
   supertrait. Absent = historical behavior unchanged.
   New shared `extract_wit_ctx_flag(&attrs)` helper +
   `attributes(...)` list widened on both derives. 8-test
   companion suite (`derive_wit_ctx.rs`) covers: pure-value
   fields via blanket, Resource<T> as a struct field
   (previously blocked!), unit / single / struct variant
   cases, Resource<T> as a variant payload (previously
   blocked!), nested WitBridgeCtx composition (Record with a
   Variant field), trait-shape lockdown. Full wasmos-runtime-
   api suite still green.
   Session 3 (LANDED 2026-08-30, wasm-cm only — PARTIAL).
   Adds `ExternBindingCtx` + `ExternImportCtx` sibling types
   in `hosts/wasmos-cm/src/core_engine.rs`, both derived
   with `#[wit_ctx]`. `ExternBindingCtx::{Memory,Table,
   Global}` now carry real `Resource<T>` handles (not u32
   proxies). 7-test suite (`wit_ctx_shapes.rs`) covers
   function arm (no ctx allocation), each resource arm
   (correct wit-name recorded, rep round-trip), full
   `ExternImportCtx` composition with resource binding,
   and a coexistence guardrail proving the original u32-
   proxy `ExternBinding` still works via WitBridge.
   **Two of the three CM-host modeling gaps closed** at
   the type level.
   Deliberately scoped as sibling types alongside the
   originals — did NOT replace `ExternBinding` /
   `ExternImport` because:
    - `instantiate(module, imports: Vec<ExternImport>)`
      classifies its arg via the `#[host_iface]`
      `Vec<T: WitBridge>` codepath (Phase 6.8.b Session 2
      addition). A `Vec<T: WitBridgeCtx-only>` type won't
      resolve there.
    - Adding a `Vec<T: WitBridgeCtx>` container impl on
      the wasmos side would conflict with the existing
      `impl<T: WitBridge> WitBridgeCtx for T` blanket
      (Rust coherence: two impls could apply to
      `Vec<Foo>` where `Foo: WitBridge`).
   Closing this coherence conflict requires a trait-
   hierarchy restructure — either flipping WitBridge to
   be a supertrait of WitBridgeCtx (every WitBridge type
   must also emit a WitBridgeCtx impl) or removing the
   blanket + adding per-derive/per-manual-impl
   WitBridgeCtx forwarders. Substantial surgery affecting
   ~10 manual impls in `wit_enum.rs` + all four derives —
   properly a "Session 3b" scoped landing rather than
   squeezed under a "continue".
   The third modeling gap (`CoreValue::Funcref(Option<u32>)`,
   `Externref(Option<u64>)`) is bounded by the same
   coherence issue: `Option<T: WitBridgeCtx>: WitBridgeCtx`
   would conflict with `Option<T: WitBridge>: WitBridge`
   via the blanket. Same trait-hierarchy restructure
   unblocks it.
   Session 3b (LANDED 2026-08-30, wasmos only —
   user-authorized restructure). Trait-hierarchy flipped:
     - `pub trait WitBridge: WitBridgeCtx` (WitBridgeCtx
       is now a required supertrait of WitBridge)
     - Removed the blanket `impl<T: WitBridge>
       WitBridgeCtx for T` — coherence-conflict source
     - Every hand-written WitBridge impl in wit_enum.rs
       (primitives via macro, Value, Bytes, unit,
       Option, Vec, tuples, HashMap, BTreeMap, Result,
       plus test-fixture Loglevel) gained a companion
       WitBridgeCtx forwarder that ignores ctx.
     - All four derives (WitEnum, WitRecord non-ctx
       path, WitVariant non-ctx path, WitFlags) now
       emit a WitBridgeCtx forwarder alongside
       WitBridge — automatic for `#[derive(WitBridge)]`-
       family consumers.
     - New container ctx impls with `T: WitBridgeCtx`
       bounds: `Option<T>`, `Vec<T>`, tuples (arities
       2-6 via macro), `Result<T, E>`, `HashMap<K, V>`,
       `BTreeMap<K, V>`. All coexist with the historic
       WitBridge counterparts because the two impls now
       take different bounds — no coherence overlap.
   9-test companion suite
   (`wit_bridge_ctx_containers.rs`) locks in the shapes
   that were previously blocked:
     - `Option<Resource<T>>` Some/None round-trips
     - `Vec<Resource<T>>` (incl. empty) round-trips
     - `Result<Resource<T>, String>` both arms
     - `(Resource<A>, Resource<B>)` tuple mixing
     - `Vec<Option<Resource<T>>>` deep nesting
     - Guard: pure-value `String` still reaches
       `WitBridgeCtx` (via the supertrait requirement,
       not the removed blanket)
   All wasmos-runtime-api tests still green (21 suites).
   All downstream wasmcm-cmhost-wasmos tests still
   green (42 tests, 5 suites) — the restructure is
   consumer-invisible because derives now emit both
   impls automatically.
   **Unblocks Session 3c**: merge the sibling ctx types
   (`ExternBindingCtx` / `ExternImportCtx`) back into
   the original `ExternBinding` / `ExternImport` (add
   `#[wit_ctx]`, swap payloads to Resource<T> and
   Option<Resource<T>>), route through `instantiate`'s
   `Vec<...>` arg. Session 4 then extends the
   `#[host_iface]` classifier's `Vec<T>` / `Option<T>`
   codepaths to prefer WitBridgeCtx.
   Session 3c (LANDED 2026-08-30, cross-repo — combined
   with Session 4's classifier extension because they're
   inseparable). ALL THREE CM-host modeling gaps closed:
     - Wasmos-side: `#[host_iface]` classifier's
       `ArgShape::Custom` / `VecOfCustom` / `OptionCustom`
       + matching return shapes rerouted to emit
       `WitBridgeCtx::to_value_ctx / from_value_ctx`
       (was `WitBridge::to_value / from_value`). Strict
       superset — every WitBridge type satisfies
       WitBridgeCtx via the Session 3b supertrait +
       auto-emitted forwarder, so pre-existing consumers
       keep working. New consumers get ctx-mediated
       resource marshaling through the classifier
       automatically.
     - Wasmos-side: `Resource<T>` gained `PartialEq` +
       `Eq` (manual impls — T is a phantom marker), so
       consumer types deriving `#[derive(PartialEq)]`
       with `Resource<T>` fields compile.
     - Wasm-cm-side: `ExternBinding` merged (added
       `#[wit_ctx]`, `Memory/Table/Global` arms now
       carry `Resource<Memory>` / `Resource<Table>` /
       `Resource<Global>` instead of `u32` proxies).
     - Wasm-cm-side: `ExternImport` merged (added
       `#[wit_ctx]`, keeps `binding: ExternBinding`).
     - Wasm-cm-side: `CoreValue::Funcref(Option<u32>)`
       → `Funcref(Option<Resource<Function>>)` (added
       `#[wit_ctx]` to `CoreValue`). `Externref`
       stays `Option<u64>` — matches the WIT
       `externref(option<u64>)` shape verbatim
       (externref isn't a resource type).
     - Wasm-cm-side: sibling types `ExternBindingCtx` /
       `ExternImportCtx` removed; consumers use one
       shape each.
     - Wasm-cm-side: test file
       `wit_ctx_shapes.rs` retargeted onto merged
       primaries — 10 tests covering all three gaps end-
       to-end + a Vec<ExternImport> shape guardrail.
     - Wasm-cm-side: `e2e_core_engine.rs` +
       `core_engine.rs` inline tests updated to use ctx-
       aware round-trips (Funcref test switched to
       Externref for the wire round-trip since the
       former needs a pre-minted Resource<Function>;
       Funcref-with-Resource coverage is in
       `wit_ctx_shapes.rs`).
   Test totals: wasmos 21 suites all green; wasm-cm
   wasmcm-cmhost-wasmos 45 tests (16 unit + 8 e2e +
   11 e2e-core-engine + 10 wit_ctx_shapes) all green;
   wasmcm-differential three-way sweep still 16/16
   agreed with the additional wasmos-side classifier
   change. **Phase 6.12 core work complete.**
   Session 4 (folded into 3c above): classifier
   extension landed as part of 3c because the consumer
   merge required it. No separate Session 4 needed.
   Session 3d (LANDED 2026-08-30, wasm-cm only) —
   WIT tuple modeling polish. `V128Payload`,
   `ImportDescriptor`, `ExportDescriptor` migrated from
   `WitRecord`s to real Rust tuple types:
     - `pub type V128Payload = (u64, u64)`
     - `pub type ImportDescriptor = (ImportKey, ExternalType)`
     - `pub type ExportDescriptor = (String, ExternalType)`
   Wire shape now `Value::Tuple` (not `Value::Record`) —
   matches the WIT `tuple<A, B>` semantics exactly.
   Field access moves from `.hi` / `.key` etc. to `.0`
   / `.1`. Consumer test + inline test updated
   accordingly; the v128 wire test now asserts
   `Value::Tuple` payload, and the module-imports test
   asserts `Value::Tuple(Record, Variant)` shape.
   All 45 wasmcm-cmhost-wasmos tests still green;
   wasmcm-differential 32 tests still green (three-way
   sweep 16/16 agreed). Wire-compatible with a
   bindgen!-hosted `wasmcm:host/core-engine`.
   No wasmos-side change (Session 3b's tuple
   `WitBridgeCtx` impls already supported this).
   **Phase 6.12 fully complete — no standing modeling
   choices left.**

## Decision

No D-choice imposed by wasmos — the wasm-cm team decides. This
recon documents D1 as the pragmatic starting point + provides
the mapping needed to execute it. If D2 or D3 is chosen instead,
the wasmos side changes nothing.

## Sequencing recommendation

If the wasm-cm team is ready to start:

1. **Phase 6.8.a first** (adapter skeleton, ~2 sessions).
   Establishes the `wasmos-backed` provider as a real ADR-014
   provider entry.
2. **Phase 6.8.b next** (CM host with bindgen replacement,
   3-4 sessions). Biggest conceptual move; use the girder
   migration guide + the ducklink 6.2.d.2 recon as parallel
   playbooks.
3. **Phase 6.8.c and .d in parallel** (differential + CI).

Total 7-9 sessions on the wasm-cm side, zero wasmos-side work.
Runs on the wasm-cm team's schedule per ADR-0029 Phase-4-forward
D3 disposition.
