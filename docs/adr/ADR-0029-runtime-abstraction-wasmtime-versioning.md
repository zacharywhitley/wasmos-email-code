# ADR 0029 — Runtime abstraction + Wasmtime LTS/edge versioning

- **Status:** Accepted (2026-08-26)
- **Date:** 2026-08-26
- **Supersedes:** —
- **Superseded by:** —
- **Related docs (this repo):**
  `docs/adr/ADR-0006-wasmos-init-bootstrap.md` §4-§5 §31 — the existing
  `RuntimeProvider` abstraction over `wasmos-runtime-provider`; this ADR
  is the multi-crate follow-up that stops leaking `wasmtime::*` above the
  provider seam,
  `docs/adr/ADR-0017-wasmos-delivery.md` §Consequences — engine-selection
  responsibilities of `wasmos-runtime-provider`,
  `docs/adr/ADR-0022-cm-linker-sharing.md` — the linker-sharing model
  this ADR eventually replaces with an import-registration API that
  hides `wasmtime::component::Linker` from consumers,
  `docs/design/runtime-abstraction/README.md` — Phase 0 inventory of
  every current `wasmtime::` / `wasmtime_wasi::` use across the six
  path-dep-linked repos (wasmos, wasm-cm, ducklink, girder, tvm-wasm,
  datalink) that the API design draws from.

## Context

The 2026-08-26 wasmtime 47 → 48 upgrade proved the cost of the current
topology. Six repos — wasmos, wasm-cm, ducklink (+ its
native-extension submodule), girder, tvm-wasm, datalink — all pin
`wasmtime = "…"` directly, and all traffic in `wasmtime::Engine`,
`wasmtime::Component`, `wasmtime::Store`, `wasmtime::Error`, and
`wasmtime_wasi::*` across the boundaries between them. Two side-by-side
majors in the graph is fatal — cargo will happily resolve both, then
every seam that hands a `Component` from one crate to another fails
compilation with `expected wasmtime::Error, found Error` from the
mismatched crate identities. This is what forced the previous upgrade
into a synchronised bump across six repos on the same afternoon.

Wasmtime's release cadence — frequent majors plus a parallel LTS line
— makes this synchronisation cost recurring, not one-off. Every future
major will drag the same six-repo coordinated migration if the
topology stays as it is.

The failure mode is:

```text
Wasmtime major release
        |
        v
wasmos + wasm-cm + ducklink + girder + tvm-wasm + datalink break
        |
        v
coordinated cross-repo migration
```

The target is:

```text
Wasmtime major release
        |
        v
one wasmos runtime adapter breaks
        |
        v
adapter is updated; conformance passes
        |
        v
consumers unchanged
```

## Decision

Introduce a runtime abstraction layer inside wasmos that owns wasmtime
integration exclusively, and ship two parallel wasmtime adapters — LTS
(current: wasmtime 48.x) and edge (current: latest validated wasmtime
major) — selected at build time via cargo features.

### Architectural invariant

> **No wasmtime-owned type may cross the wasmos runtime-adapter
> boundary.**

This applies to public function arguments, return values, fields, trait
bounds, associated types, error types, callback signatures, and
generics constrained by wasmtime traits. Enforced by CI (see below).

### Crate topology

```text
runtime/
    api/           — wasmos-runtime-api           (no wasmtime dep)
    wasmtime/
        v48/       — wasmos-runtime-wasmtime-v48  (LTS adapter)
        edge/      — wasmos-runtime-wasmtime-edge (latest-major adapter)
    conformance/   — wasmos-runtime-conformance   (runtime-independent)
    selector/      — wasmos-runtime               (feature-gated re-export)
```

Version-specific adapter crate names are **immutable in meaning** —
`wasmos-runtime-wasmtime-v48` must never come to mean wasmtime 60. When
wasmtime 60 becomes LTS, create `wasmos-runtime-wasmtime-v60` and
retarget the LTS channel mapping; do not mutate the v48 crate.

### Three independent version dimensions

1. **Runtime API version** — the wasmos execution contract (starts at 1).
2. **Runtime implementation version** — wasmtime patch/major
   (48.0.x today). Consumers normally do not read this.
3. **Runtime capabilities** — namespaced feature identifiers
   (`wasm:component-model`, `wasi:http`, `wasmos:async`, …). Applications
   test capabilities, not versions.

### Runtime channels

- **lts** — default production; wasmtime 48.x.
- **edge** — latest wasmtime major validated by wasmos.
- **dev** — optional CI-only; tracks upstream `main` for early breakage
  warning.

Cargo feature selection:

```text
wasmos-runtime feature = "wasmtime-lts"   # default
wasmos-runtime feature = "wasmtime-edge"
```

Standard distributions ship one adapter, not both, to keep binary
size, compile time, attack surface, and dependency duplication in
check.

### API design principle

The runtime API models wasmos requirements, not wasmtime types. We do
NOT create `WasmOSEngine`/`WasmOSStore`/`WasmOSLinker`/`WasmOSComponent`
one-to-one with wasmtime — that would freeze the wasmtime architecture
into wasmos and defeat the purpose. Instead we derive the surface from
the Phase 0 inventory (see `docs/design/runtime-abstraction/README.md`)
and expose the smallest set of operations wasmos actually needs.

Runtime-owned objects (`CompiledComponent`, `Instance`,
`ExecutionContext`, …) are opaque — consumers cannot see whether the
underlying representation is `wasmtime::component::Component` or some
other implementation.

### Error boundary

`wasmtime::Error` never crosses the adapter. Adapters translate into
a wasmos-owned `RuntimeError` taxonomy (Compilation, Instantiation,
Trap, MissingImport, CapabilityUnavailable, ResourceLimit,
Cancelled, Internal) preserving runtime-specific diagnostic metadata
in the `Internal` arm without leaking the type.

### Native escape hatch

Advanced consumers legitimately needing native wasmtime functionality
use an explicitly nonportable crate — `wasmos-runtime-wasmtime-native`
— rather than escaping through the primary runtime API. This makes
the coupling explicit and analogous to depending on an OS-specific
API beneath a portable OS abstraction.

### Enforcement

Two CI gates:

1. **Dependency graph check** — `cargo metadata` must show no crate
   outside an allowlist (`wasmos-runtime-wasmtime-{v48,edge,native}`)
   with a dependency path to `wasmtime` / `wasmtime-wasi` / related
   crates. A temporary exception list is permitted during migration
   but must trend to zero.
2. **Public API scan** — rustdoc-JSON or `cargo-public-api` sweep
   rejects any wasmtime type in a public signature outside the
   allowlisted adapter crates.

### Conformance suite

`wasmos-runtime-conformance` is the executable specification of the
runtime contract. Every adapter passes the same suite. Differential
testing runs the same workloads through LTS + edge adapters and
compares defined invariants — this is the primary confidence
mechanism for future wasmtime upgrades.

### Cache policy

Portable components (`*.wasm`) remain the authoritative artefact.
Wasmtime-serialised / precompiled artefacts are runtime-private cache
entries. Cache keys include: component content hash, runtime
implementation, runtime version, target arch, target OS, compiler
backend, wasm feature set, engine configuration, adapter version.
Wasmtime patch (48.0.1 → 48.0.2) and major (48 → 49) upgrades may
invalidate the cache; they must NOT require rebuilding application
components.

## Migration phases

The migration is deliberately incremental. See section 41-49 of the
design (persisted in the design doc) for full detail; the phase
skeleton is:

- **Phase 0** — Inventory every direct wasmtime use across the six
  peer repos, classified per section 42. Deliverable:
  `docs/design/runtime-abstraction/inventory-*.md` (this ADR's
  companion) — drives every subsequent design decision.
- **Phase 1** — Define minimum `wasmos-runtime-api` capable of
  representing the inventory's requirements. Validate against
  representative workloads (simple wasmos service, cognition
  component, FijiVM component, WASI-heavy component, async
  component).
  - **Phase 1a (2026-08-26): API scaffold landed** at `runtime/api/`.
    Well-founded parts (error taxonomy, capability model, metadata,
    version dimensions, `RuntimeConfig` + `ExecutionLimits` +
    `CompileOptions`) are complete + tested. Zero wasmtime deps
    in the resolved graph. The [`Runtime`] trait's method surface
    and `Instance` type are placeholders with
    `TODO(phase-1b, workload=<name>)` markers naming the workload
    that will validate the shape.
  - **Phase 1b (next): workload validation.** Run one simple
    workload + one WASI-heavy + one async through the abstraction
    to grow the [`Runtime`] + [`Instance`] method surface. The ADR
    is explicit: derive the API from real workloads, not
    speculatively.
- **Phase 2** — Implement `wasmos-runtime-wasmtime-v48` from the API.
  Establish 48.x as first LTS.
  - **Phase 2a (2026-08-26): LTS adapter compile-path landed** at
    `runtime/wasmtime/v48/`. Implements
    `Runtime::{metadata, compile_component, compile_module}` end-to-end
    through wasmtime 48; `Runtime::instantiate` remains a placeholder
    pending Phase 1b's `ExecutionContext` growth. All error
    translation goes through `error.rs`, so `wasmtime::Error` never
    crosses the boundary. Six e2e tests pass covering the metadata
    surface, capability negotiation, component + module compilation,
    invalid-bytes rejection, and cross-runtime precompiled rejection.
    Consumer-side test file imports zero `wasmtime::*` symbols — the
    architectural invariant holds by construction.
  - **Phase 2b (2026-08-26): instantiate + first invoke landed.**
    `ExecutionContext` grew a `wasi: Option<WasiEnvironment>` slot;
    `WasiEnvironment` is a portable data-only description (args, env,
    stdio flags, preopens, network flags — a `Preopen` uses the
    read-only-vs-read-write model matching wasmtime-wasi 48's
    `FsPerms` collapse). `Runtime::instantiate` is now a real body:
    per-instance `Linker` construction, `p2::add_to_linker_async`
    wiring the wasip2 host trait impls, `Store::new`, best-effort
    `Command::instantiate_async`. `Instance::call_wasi_command`
    surfaces the `wasi:cli/run/run` export or a
    `RuntimeError::MissingImport` when the guest doesn't implement
    the Command world. Ten tests total pass (6 compile + 4
    instantiate); the instantiate test file has zero
    `use wasmtime` imports, so the architectural invariant holds
    end-to-end through the whole compile → instantiate → invoke
    pipeline. Positive-path Command test (a guest that actually
    runs to Ok) deferred to Phase 3 fixture crate that builds a
    cargo-component hello-world.
  - **Phase 3+ deliverables identified from Phase 2b friction:**
    (a) `ExecutionContext` needs a `host_state: Box<dyn Any + Send
    + 'static>` slot once ducklink `ExtensionServices` lands;
    (b) `register_host_interface(&mut self, iface: &str, handler)`
    on `Runtime` to satisfy wasmos service imports beyond wasi;
    (c) a cargo-component test-fixture crate `runtime/fixtures/`
    to build positive-path Command + WASI-heavy + async fixtures
    once; (d) growing `Instance` with typed export invocation +
    resource-passing surface as later workloads (Cognition, FijiVM)
    reach the abstraction.
  - **Phase 4-preflight (2026-08-26): `Value` + `Instance::call_export`
    landed** at `runtime/api/src/value.rs` +
    `runtime/wasmtime/v48/src/{value,instance,runtime}.rs`. Portable
    `Value` type (unit / bool / signed-and-unsigned ints of every
    WIT width / f32 / f64 / char / string / list / record / tuple /
    variant / enum / option / result / flags — every non-resource
    WIT value shape). `Instance::call_export(&mut self, name, args)`
    dynamically invokes an exported function; wasmtime 48's Val
    variants `Map` / `Future` / `Stream` / `ErrorContext` /
    `FixedLengthList` are explicitly rejected with a Compilation
    error naming the WIT concept so a future reader knows what
    Value variant to add. Runtime::instantiate refactored to a
    two-phase pattern: raw `linker.instantiate_async` first (fails
    cleanly on cross-engine handles), then best-effort
    `Command::new` on top for the wasi:cli/run path. Conformance
    suite grew from 20 to 23 checks (3 new positive-path
    invocation.call_export_* checks). This unblocks Phase 4
    migrations — every remaining wasmtime consumer that uses
    `wasmtime::component::Val` (the wasmos-runtime conversions.rs
    module alone has 93 sites) now has a landing zone.
- **Phase 3** — Extract runtime-independent conformance suite from
  the initial adapter.
  - **Phase 3a (2026-08-26): conformance-suite scaffold landed** at
    `runtime/conformance/`. `wasmos-runtime-conformance` exposes one
    public function — `pub async fn run_conformance<R: Runtime>(runtime: &R)
    -> ConformanceReport` — that runs 20 category checks
    (metadata × 6, capabilities × 3, compilation × 4, instantiation × 3,
    invocation × 1, boundary × 3). Every adapter runs the same suite;
    the LTS adapter's `tests/conformance.rs` invokes it, and both
    calls pass. Structured [`ConformanceReport`] with per-check
    `Passed / Failed(msg) / Skipped(msg)` outcomes; suite-level
    `all_passed()` treats a skip as a failure (silent coverage-drop
    is a bigger risk than a loud failure).
    The conformance crate has zero wasmtime deps in its resolved
    graph — the executable specification is itself an example of the
    architectural invariant holding.
  - **Phase 3b (next): positive-path fixtures.** Build
    `runtime/fixtures/` — a cargo-component-based test-guest crate
    tree producing real wasip2 Command / WASI-heavy / async guests
    once. Grows the conformance suite from 20 checks to ~35+ with
    positive-path coverage (a Command guest that runs to Ok, a
    filesystem guest that reads a preopen file, an async guest that
    yields). Deferred here because cargo-component adds toolchain
    dependencies that shouldn't be a prerequisite to run the
    negative-path suite CI already validates against.
- **Phase 4** — Migrate wasmos services incrementally (simple →
  standard-component-calls → WASI-heavy → async → cognition →
  continuity → FijiVM → native integrations); remove each service's
  direct wasmtime dependency as it migrates.
  - **Phase 4-unblocker (2026-08-26): `HostCall` + `HostImports`
    + `ExecutionContext::with_host_imports` landed.** This is the
    ADR §9 "import registration mechanism" surface — instead of
    reaching into a wasmtime `Linker`, consumers register one
    `HostCall` per WIT interface, and the adapter iterates the
    guest component's imports on that interface at instantiate
    time to install a `func_new_async` closure for each method.
    Every method dispatch flows through the caller's
    `HostCall::call(method, args)` with `Value`-marshalled
    arguments. `runtime/wasmtime/v48/src/host_imports.rs` is the
    one place `linker.func_new_async` is called in the whole
    adapter. Verified end-to-end: a WAT component imports
    `example:host/echo` (a `bump(v: u32) -> u32` method), the test
    registers a handler, calls `instance.call_export("run", [U32])`,
    the guest dispatches to the host, handler returns
    `Value::U32(arg + 100)`, guest returns that to the caller.
    Zero `use wasmtime` in the test file — the abstraction covers
    the whole loop. Phase 4 migrations are now genuinely
    unblocked: adapter-endive's `wasmos:host/websocket` wiring
    (365-line test file, 76-77 `use wasmtime`) is the natural
    first migration target.
- **Phase 5** — Enforce the dependency + public-API CI gates; drive
  the exception list to zero.
  - **Phase 5a (2026-08-26): dep-graph gate landed** at
    `runtime/dep-check/`. `wasmos-runtime-dep-check` walks the
    resolved `cargo metadata` graph, identifies every workspace crate
    that transitively reaches a wasmtime-family crate (`wasmtime`,
    `wasmtime-wasi`, `wasmtime-wasi-http`), and enforces the policy:
    ADAPTER_ALLOWLIST (1 crate: `wasmos-runtime-wasmtime-v48`) +
    MIGRATION_EXCEPTIONS (14 crates: the pre-migration debt). Two
    directions of drift are surfaced simultaneously — an
    unexpected new consumer AND an obsolete exception (a Phase 4
    win the operator forgot to record) both fail CI. Three test
    files: `enforce.rs` gates the workspace, `api_is_wasmtime_free.rs`
    guards the invariant-holding crates specifically (regression
    here is severe — the api + conformance crates MUST stay
    wasmtime-free forever, they are not migration debt), and
    `violation_shape.rs` unit-tests the drift reporting. The
    `scan` binary emits the operator-facing view of consumers +
    verdict for populating the exceptions list.
  - **Phase 5b (2026-08-26): public-API surface scan landed** in
    `runtime/dep-check/src/api_scan.rs`. syn-based AST walker
    identifies any `pub` item (fn / struct / enum / trait / type /
    const / static / use) whose signature references a wasmtime-family
    crate. Attributes each hit to the enclosing item name +
    file:line. Complements the Phase 5a dep-graph check: dep-graph
    permits the LTS adapter to have a wasmtime dep, but this scan
    enforces the adapter's public API doesn't leak wasmtime types
    (which would inherit the version pin into every downstream
    consumer). Three gate tests:
    `v48_adapter_pub_api_has_zero_wasmtime_types` (the ADR §27
    invariant on the one allowlisted crate),
    `runtime_api_pub_api_has_zero_wasmtime_types` +
    `runtime_conformance_pub_api_has_zero_wasmtime_types` (defence-
    in-depth on the invariant-holding crates). Nine scanner
    self-tests exercise catch/skip behaviour (pub fn return, pub
    struct field, private field skipped, fn body skipped, pub use,
    wasmtime_wasi variant, nested pub module, subdirectory walk,
    `src/tests/` skip). Scanner rejects `wasmtime::*`,
    `wasmtime_wasi::*`, `wasmtime_wasi_http::*` — the three
    wasmtime-family crate roots.
- **Phase 6** — Introduce the edge adapter. This is the architectural
  test — if adding wasmtime 49 changes anything above the adapter,
  the abstraction is incomplete.
  - **Phase 6.5 (2026-08-26): selector/facade crate landed** at
    `runtime/selector/`. `wasmos-runtime-select` feature-gates
    exactly one adapter at build time; consumers program against
    `wasmos-runtime-api` re-exported through the selector, and the
    adapter choice is a `Cargo.toml` feature flag. Today only
    `wasmtime-lts` is implemented; future adapters (WAMR, Endive,
    browser JS, wasmtime edge) each add a feature flag + a `#[cfg]`
    arm that resolves `SelectedRuntime` to the new adapter. The
    conformance suite passes end-to-end through the selector — the
    facade doesn't hide behaviour drift. Ships with
    `docs/design/runtime-abstraction/ADAPTER_GUIDE.md` — the nine-
    step recipe for adding a new adapter, referencing every file in
    `runtime/wasmtime/v48/` as the template. Added to
    `ADAPTER_ALLOWLIST` (permanent architectural infrastructure,
    not migration debt). Public-API scan extended to cover the
    selector too — its `SelectedRuntime` type alias resolves to a
    `wasmos_runtime_api` handle, never leaking wasmtime types.
  - **Phase 6 (2026-08-27): edge adapter + differential harness
    landed.** `wasmos-runtime-wasmtime-edge` at
    `runtime/wasmtime/edge/` — structural copy of the LTS adapter
    at the same wasmtime pin today (48.0.1); bumps first when
    wasmtime 49+ ships. All 17 tests pass (6 compile + 4 instantiate
    + 3 call_export + 2 host_imports + 2 conformance driver), same
    as LTS. `wasmos-runtime-differential` at `runtime/differential/`
    — the ADR §30 differential-testing harness. `run_differential(&lts,
    &edge).await` runs the conformance suite against both adapters
    and diffs check-by-check; failure names the specific check where
    they disagree. The `lts_and_edge_agree_on_every_conformance_check`
    test passes — the two adapters are behaviourally equivalent
    today (as expected — same wasmtime version). When wasmtime 49+
    lands and edge bumps first, this test becomes the load-bearing
    check that the upgrade did not silently change guest-observable
    behaviour. Both new crates added to `ADAPTER_ALLOWLIST` as
    permanent architectural infrastructure (not migration debt).
    The selector's `wasmtime-edge` feature flag now selects the
    edge adapter mutually-exclusively with `wasmtime-lts`. **Two
    adapters shipping in parallel proves the ADR §48 success
    criterion: implementing a second runtime version changed the
    adapter, not the consumers.**
  - **Phase 6.1 (2026-08-27): capability honesty — memory-bytes
    enforcement landed.** Both LTS and edge adapters now actually
    enforce `ExecutionLimits::memory_bytes` and `table_elements` at
    guest-side `memory.grow` / `table.grow` events via a
    `wasmtime::ResourceLimiter` impl on `AdapterHostState`. Runtime-
    level `RuntimeConfig::default_limits` are merged with per-instance
    `ExecutionContext::limits` (per-instance wins per-field). Two
    new conformance checks — `limits.memory_growth_is_bounded_when_capped`
    and `limits.memory_growth_succeeds_when_uncapped` — verify the
    cap is enforced AND that the uncapped path still works
    (guards against the checker false-positiving). Fuel wiring
    landed too (in code, gated on future capability declaration —
    zero-consumers today per Phase 0). Deadline is still a TODO
    tied to a specific driving workload (cognition/girder). Fixes
    the ADR §12 anti-pattern that Phase 2-6 had accreted: the LTS
    adapter had declared `wasmos:resource-limits` in its capability
    set but never consulted `context.limits`. Now the declaration
    matches reality. Both adapters pass 25 conformance checks; the
    differential test still confirms equivalence.
  - **Phase 6.2 (2026-08-27): execution-deadline enforced end-to-end.**
    Both LTS + edge adapters now enforce
    `ExecutionLimits::execution_deadline` — a runaway guest is
    interrupted within the configured wall-clock duration.
    Implementation: `Config::epoch_interruption(true)` at engine
    build; per-instance `Store::set_epoch_deadline` + a spawned
    tokio task that sleeps for the deadline then calls
    `engine.increment_epoch()`; JoinHandle stored on
    `WasmtimeInstance` so a normal-completing instance's `Drop`
    aborts the still-pending timer (no stray increments). Stores
    without a deadline set `set_epoch_deadline(u64::MAX)` so
    another store's timer firing doesn't spuriously trap them.
    New conformance check `limits.execution_deadline_traps_infinite_spin`
    instantiates an inline WAT `(loop $l br $l)` component with a
    250 ms deadline; the check passes when `call_export("spin")`
    returns a Trap/Internal error within 5 s (20× buffer catches
    off-by-far bugs without hanging CI). Both adapters pass 26
    conformance checks; differential equivalence maintained. The
    two most-load-bearing declared capabilities
    (`wasmos:resource-limits`, `wasmos:epoch-interruption`) now
    fully match their implementation reality.
  - **Phase 7 (2026-08-27): capability-honesty cleanup complete.**
    Both LTS + edge adapters dropped four declared-but-unenforced
    capabilities from `default_capabilities()`:
    `wasi:http` (adapter wires only `p2::add_to_linker_async`, not
    `wasmtime_wasi_http`), `wasmos:compile-cache`
    (`CompileOptions::cache_hint` ignored), `wasmos:pooling-allocator`
    (no consumer knob), `wasmos:profiling` (no consumer surface),
    `wasmos:shared-memory` (no api). Each removal carries a TODO
    comment naming what would need to happen for the capability to
    earn its declaration back. Also added a new conformance check
    `capabilities.every_declared_capability_is_known` that
    verifies every declared capability id follows the ADR §12
    namespace-required grammar (must contain `:`). 27 conformance
    checks now pass on both adapters; differential equivalence
    maintained. The full declared capability set is: `wasm:component-model`,
    `wasm:exceptions`, `wasm:reference-types`, `wasm:gc`,
    `wasm:threads`, `wasm:bulk-memory`, `wasi:p2`, `wasi:filesystem`,
    `wasmos:async`, `wasmos:epoch-interruption`, `wasmos:resource-limits`.
    Every declaration in this list is backed by working code.
    Consumer contract from now on: `runtime.capabilities().contains(&X)`
    returns a truthful answer.
  - **Phase 8a (2026-08-27): `wasi:http` re-declared.** Following the
    Phase 7 pattern for earning a capability back: (a) added
    `wasmtime-wasi-http = "48.0.1"` as a direct adapter dep,
    (b) grew `AdapterHostState` with a `http: WasiHttpCtx` field +
    `impl WasiHttpView`, (c) added
    `wasmtime_wasi_http::p2::add_only_http_to_linker_async(&mut linker)`
    call in `Runtime::instantiate` (paired with the existing
    `wasi::p2::add_to_linker_async` — the two together give the full
    wasi p2 + http surface without double-adding), (d) re-declared
    `WASI_HTTP` in `default_capabilities()`, (e) added
    `metadata.reports_wasi_http_capability` conformance check.
    Ducklink is the inventory-motivated consumer (per Phase 0). Both
    LTS + edge adapters land the change in lockstep; differential
    equivalence maintained at 28 checks each. The truthful capability
    set expands from 11 to 12 entries.
  - **Phase 8b (2026-08-27): `wasmos:compile-cache` re-declared.**
    `CompileOptions::cache_hint` is now interpreted as an
    explicit cache-file path (caller-owned key). `Runtime::compile_component`:
    (a) if `cache_hint` set and the file exists, `Component::deserialize`
    the bytes and return the handle (cache hit); (b) if it's set but
    the file doesn't exist, compile normally AND
    `Engine::precompile_component` the source bytes to a `Vec<u8>`
    written at the cache path (cache miss + write); (c) if unset,
    behave as before. Read + write failures surface as
    `RuntimeError::Compilation` rather than silent-fallback, so
    corrupted caches are visible. `try_load_from_cache` and
    `write_to_cache` are the two helper fns; both are internal to
    the adapter. `Precompiled` source variants ignore `cache_hint`
    (they ARE the cache lookup). New conformance check
    `compile_cache.round_trip_via_cache_hint` compiles the `add`
    fixture with a scratch cache path twice, then invokes the
    cache-loaded component to verify the second compile actually
    produced a working handle — 20 KiB scratch file per check
    invocation, cleaned up. Both LTS + edge synced in lockstep;
    differential equivalence maintained at 29 checks each. Truthful
    capability set expands from 12 to 13 entries.
  - **Phase 8c (2026-08-27): `wasmos:profiling` re-declared.** Added
    a portable `ProfilingStrategy` enum to `wasmos_runtime_api::config`
    (variants: `None` (default), `PerfMap`, `JitDump`, `VTune` —
    wasmtime's `Pulley` variant is skipped because it requires an
    extra `profile-pulley` Cargo feature the workspace doesn't
    enable). `RuntimeConfig` grew a `profiling: ProfilingStrategy`
    field. Both wasmtime adapters' `build_engine` translate to
    `wasmtime::ProfilingStrategy` and call `cfg.profiler(...)` —
    one place in each adapter where the wasmtime enum name is
    used, kept internal. Re-declared `WASMOS_PROFILING` in
    `default_capabilities()`. Two new adapter-level tests:
    `accepts_profiling_strategy_none_on_every_platform` (the
    None variant must work everywhere) and
    `accepts_platform_specific_profiling_strategies_or_fails_cleanly`
    (JitDump / PerfMap / VTune either succeed or fail with a clean
    Internal / Compilation error naming the strategy — no panic,
    no silent drop). New conformance check
    `metadata.reports_profiling_capability` — passes on LTS+edge,
    skipped cleanly on runtimes that omit the capability. Truthful
    capability set expands 13 → 14. Both adapters now run 8 e2e
    tests + 17 total (was 17 total: 6 compile + 4 instantiate +
    3 call_export + 2 host_imports + 2 conformance driver; now
    also +2 profiling-strategy tests). Differential equivalence
    maintained at 30 conformance checks.
  - **Phase 8d (2026-08-27): `wasmos:pooling-allocator` re-declared.**
    Added portable `AllocationStrategy` + `PoolingConfig` to
    `wasmos_runtime_api::config`. `AllocationStrategy` is a tagged
    enum (`OnDemand` — default, `Pooling(PoolingConfig)`);
    `PoolingConfig` exposes three `Option<_>` knobs derived from the
    Phase 0 girder inventory (`max_component_instances`,
    `max_memories`, `max_memory_bytes` → wasmtime's
    `total_component_instances`, `total_memories`, `max_memory_size`).
    Additional wasmtime pooling knobs stay behind the ADR §17 native
    escape hatch until a workload asks. `RuntimeConfig` gained an
    `allocation_strategy` field. Both wasmtime adapters wire the
    `pooling-allocator` feature + `cfg.allocation_strategy`.
    Re-declared `WASMOS_POOLING_ALLOCATOR`. Three new adapter-level
    tests: `accepts_ondemand_allocation_strategy`,
    `accepts_pooling_allocation_with_tuning` (all three knobs set),
    `pooling_with_defaults_uses_wasmtime_defaults` (all-None
    Pooling — the "unset = inherit" contract). New conformance
    check `metadata.reports_pooling_allocator_capability`.
    Truthful capability set expands 14 → 15. Adapters now run 22
    tests each (was 19). Differential equivalence maintained at
    31 conformance checks.
  - **Phase 8e (2026-08-27): `wasmos:shared-memory` re-declared.**
    Added portable `SharedMemoryDescriptor { min_pages, max_pages }`
    + `SharedMemory` opaque handle + `SharedMemoryImpl` adapter
    trait in `wasmos_runtime_api::shared_memory`. Runtime trait
    grew `create_shared_memory(descriptor) -> RuntimeResult<SharedMemory>`
    with a default body that returns
    `RuntimeError::CapabilityUnavailable` (so an adapter that
    omits the capability only has to omit implementing the method).
    Both wasmtime adapters enable the `threads` cargo feature +
    `cfg.wasm_threads(true) + cfg.shared_memory(true)` in
    `build_engine`, and translate the portable descriptor to
    `MemoryType::shared(min, max)` + `SharedMemory::new(&engine,
    ty)`. Wraps the wasmtime handle in a `WasmtimeSharedMemory`
    behind the opaque `SharedMemory`. `wasmtime::MemoryType` is
    named only inside `shared_memory.rs` + `create_shared_memory`
    — never crosses the boundary. Re-declared
    `WASMOS_SHARED_MEMORY`. Three new adapter-level tests each on
    v48 + edge: `create_shared_memory_returns_a_handle_with_expected_size`,
    `create_shared_memory_rejects_max_below_min`,
    `shared_memory_handle_can_be_cloned_and_shares_the_backing`.
    New conformance check module `shared_memory` with three
    portable checks
    (`shared_memory.create_and_query_shared_memory`,
    `shared_memory.clone_handle_shares_the_backing`,
    `shared_memory.invalid_descriptor_is_rejected`) + a fourth
    metadata check `metadata.reports_shared_memory_capability`.
    Adapters now run 25 tests each (was 22, +3 shared-memory
    e2e). Differential equivalence maintained at 35 conformance
    checks (was 31, +4 new: 3 shared-memory + 1 metadata).
    Truthful capability set expands 15 → 16 — the girder TVM
    shared-region + wasmos host-invocation Phase 0 consumers now
    have a portable API waiting for them at Phase 4 migration.
    First API surface growth in the shared-memory space.
  - **Phase 9 (2026-08-27): `wasmos-runtime` operator CLI landed
    per §38.** New crate `runtime/cli` publishes a
    `wasmos-runtime-cli` package with a single binary named
    `wasmos-runtime`. Three subcommands:
      - `info` — construct the selected runtime with defaults, dump
        the `RuntimeMetadata` in the §38 format (API version,
        channel, implementation, version, adapter crate name +
        version, sorted capability list). Consumed by
        diagnostics, telemetry, bug-report templates.
      - `run --component <path> [--inherit-stdio] [--allow-network]`
        — read the file, compile through `Runtime::compile_component`,
        assemble a `WasiEnvironment` from the flags
        (`sandboxed`/`inherit_stdio` + optional `with_network`),
        instantiate, invoke `call_wasi_command`. Exits 0 on
        `Ok(Ok(()))`, non-zero on either a runtime error or a
        guest `Err(())` — the two failure modes stay distinguishable
        in stderr.
      - `conform` — run `wasmos_runtime_conformance::run_conformance`
        against the selected adapter, print the report, exit non-zero
        if any check didn't pass.
    Depends only on the abstraction (`wasmos-runtime-select`,
    `wasmos-runtime-api`, `wasmos-runtime-conformance`) plus clap /
    tokio / bytes / anyhow — never names a specific adapter in
    source. Build-time adapter choice via the selector feature.
    Smoke tests at `runtime/cli/tests/cli_smoke.rs` exec the built
    binary via `CARGO_BIN_EXE_wasmos-runtime` and assert each
    subcommand's exit + stdout markers (4 tests, all pass).
    Truthful adapter output verified on both LTS and edge:
    31/31 conformance checks pass under both.
  - **Phase 3b (2026-08-28): positive-path cargo-component
    fixture landed.** Phase 3b was deferred from Phase 3a
    pending cargo-component in toolchain; cargo-component 0.21.1
    now available so the crate landed. New crate at
    `runtime/fixtures/` (`wasmos-runtime-fixture-add`): a
    minimal wasm-guest cdylib with a self-contained WIT
    (`package wasmos:runtime-fixture-add; world adder { export
    add: func(a: s32, b: s32) -> s32; }`) and a wasm-only src
    (gated `#[cfg(target_family = "wasm")]` per the
    `examples/guest-demo` pattern). Excluded from the root
    workspace's native walk (has its own `[workspace]` block +
    listed under root `[workspace].exclude`). Built via `cargo
    component build -p wasmos-runtime-fixture-add --release` →
    `runtime/fixtures/target/wasm32-wasip1/release/
    wasmos_runtime_fixture_add.wasm`. New conformance check
    module `cargo_component_fixture` with one check
    (`cargo_component_fixture.add_component_produced_by_cargo_component_returns_s32_sum`)
    that loads the built wasm via `ComponentSource::Bytes`,
    instantiates it, and calls `add` via `Instance::call_export`
    with two sub-cases: `(5, 7) → 12` (happy) and
    `(i32::MAX, 1) → i32::MIN` (wrap-around, exercising the
    guest's `i32::wrapping_add`). Skips cleanly when the wasm
    isn't on disk — same gating pattern the Phase 4.6-relocated
    sandwich tests use. **Conformance suite: 35 → 36 checks**
    on both LTS and edge; differential equivalence maintained.
    First cargo-component-produced positive-path check —
    complements the handwritten-WAT fixtures in
    `runtime/conformance/src/fixtures.rs` that exercise the
    canonical-ABI happy path but bypass the cargo-component
    bindgen pipeline entirely.

    **Phase 3b follow-up (same day): list<s32> round-trip.** Grew
    the `adder` world with a second export
    `sum-list: func(items: list<s32>) -> s32`; guest impl folds
    via `i32::wrapping_add`. New conformance check
    `cargo_component_fixture.sum_list_round_trips_a_list_of_s32_through_value_marshalling`
    exercises three sub-cases in one instantiation: empty list
    → 0 (identity), `[1..5]` → 15 (happy fold), `[i32::MAX,
    i32::MAX]` → -2 (wrap-around). First positive-path check
    that covers a compound WIT type on the argument side — the
    abstraction's [`Value::List(Vec<Value>)`] marshalling
    round-trip. Conformance suite: 36 → 37 checks on both LTS
    and edge; differential maintained.

    **Phase 3b tooling: `just` recipes for reproducible
    fixture builds + full conformance runs.** Added two
    recipes to the workspace `justfile`:
      - `just build-runtime-fixture` — invokes `cargo
        component build --release --manifest-path
        runtime/fixtures/Cargo.toml` (fixture has its own
        `[workspace]` block so `-p` from the root doesn't
        work; the manifest-path form is the honest
        cargo-component invocation). Produces the wasm the
        conformance checks look up.
      - `just conform-runtime-abstraction` — depends on
        `build-runtime-fixture`; runs the full conformance
        sweep against both LTS + edge adapters, then the
        differential harness. End-state: 43/43 on each
        adapter, differential green. Meant for local
        pre-PR verification + CI integration.
    Both recipes tested; the sequence produces the exact
    43-check pass without any per-developer knowledge of
    the fixture crate's isolated-workspace shape.

    **Phase 3b follow-up (same day): remaining primitive
    integer + f32 widths.** Grew the `adder` world with
    `mix-numeric: func(a: s8, b: s16, c: s64, d: u16, e: u64,
    f: f32) -> tuple<s64, f32>`; guest returns
    `(sum-as-s64, f * 2.0)`. New conformance check
    `cargo_component_fixture.mix_numeric_round_trips_remaining_integer_and_float_widths`
    exercises `Value::{S8, S16, S64, U16, U64, F32}` all in
    one call (each width appears in a distinct argument
    position). Args picked to non-zero non-max values so
    width-truncation bugs would produce wrong sums. f32
    equality asserted via `to_bits()` for exact-bit round-trip.
    Conformance suite: 42 → 43 checks on both LTS and edge;
    differential maintained. **Primitive coverage is now
    complete for every WIT numeric + boolean + char + enum +
    string type.** `Resource<T>` (handle machinery + method
    dispatch + ResourceTable) remains as the last uncovered
    Value variant. Grew the `adder` world with a
    payloadless `enum weekday { mon, tue, wed, thu, fri, sat,
    sun }` and export `describe-day: func(day: weekday) ->
    tuple<u8, char, bool>`; guest returns `(day-number,
    initial-letter, is-weekend)`. New conformance check
    `cargo_component_fixture.describe_day_round_trips_enum_char_u8_and_bool_primitives`
    exercises three sub-cases in one instantiation: `mon` →
    `(1, 'M', false)`, `thu` → `(4, 'T', false)`, `sat` →
    `(6, 'S', true)`. First check to touch `Value::Enum`
    (payloadless WIT variant), `Value::U8`, `Value::Char`, and
    `Value::Bool` — four primitive Value variants in one
    landing. Conformance suite: 41 → 42 checks on both LTS and
    edge; differential maintained. Primitive-container coverage
    is now complete for every commonly-used WIT type; the
    remaining uncovered `Value::{F32, U16, U64, S8, S16, S64}`
    are trivial-to-add variations if a workload asks.
    `Resource<T>` remains as the last uncovered compound type.

    **Phase 3b follow-up (same day): variant + tuple + f64
    round-trip.** Grew the `adder` world with `variant shape {
    circle(f64), square(f64), rectangle(tuple<f64, f64>) }`
    and export `area: func(s: shape) -> f64`; guest matches on
    the case and computes area. New conformance check
    `cargo_component_fixture.area_round_trips_variant_arms_with_scalar_and_tuple_payloads`
    exercises all three variant arms in one instantiation with
    per-case payload types: scalar-f64 (circle, square) and
    tuple-of-f64 (rectangle). First check to touch
    `Value::Variant { discriminant, payload }`, `Value::F64`,
    AND `Value::Tuple` — all three in one landing. Circle uses
    an ε-tolerance (1e-12) for π-based arithmetic; square +
    rectangle assert exact-bit equality. Conformance suite:
    40 → 41 checks on both LTS and edge; differential
    maintained.

    **Phase 3b follow-up (same day): record round-trip both
    directions.** Grew the `adder` world with a fifth export
    `translate: func(p: point, dx: s32, dy: s32) -> point` and
    a `record point { x: s32, y: s32 }` type. First
    user-declared WIT type in the fixture. Guest translates
    with per-axis `wrapping_add`. New conformance check
    `cargo_component_fixture.translate_round_trips_a_two_field_record_both_directions`
    exercises two sub-cases in one instantiation:
    `translate((3, 4), 10, 20) = (13, 24)` (happy) and
    `translate((i32::MAX, i32::MIN), 1, -1) = (i32::MIN,
    i32::MAX)` (wrap-around on both axes). Field-name +
    field-order preservation validated on both arg and return
    sides via a `check_point(fields, x, y)` helper. First check
    to exercise `Value::Record(Vec<(String, Value)>)` in EITHER
    direction, let alone both. Conformance suite: 39 → 40 checks
    on both LTS and edge; differential maintained.

    **Phase 3b follow-up (same day): option<u32> round-trip.**
    Grew the `adder` world with a fourth export
    `find: func(needle: s32, items: list<s32>) -> option<u32>`;
    guest does linear search via `iter().position(…)`. New
    conformance check
    `cargo_component_fixture.find_round_trips_option_some_and_none_arms`
    exercises both arms in one instantiation: `find(30, [10,
    20, 30, 40]) = Value::Option(Some(Value::U32(2)))` and
    `find(99, [1, 2, 3]) = Value::Option(None)`. First check
    to cover `Value::Option` marshalling AND the first to
    touch `Value::U32` (every earlier export used s32).
    Completes the "scalar + list + result + option" quartet of
    the WIT-level primitive containers. Conformance suite:
    38 → 39 checks on both LTS and edge; differential
    maintained.

    **Phase 3b follow-up (same day): result<s32, string>
    round-trip.** Grew the `adder` world with a third export
    `divide: func(a: s32, b: s32) -> result<s32, string>`;
    guest returns `Ok(a.wrapping_div(b))` for `b != 0`, else
    `Err("division by zero")`. New conformance check
    `cargo_component_fixture.divide_round_trips_result_ok_and_err_arms`
    exercises both arms in one instantiation:
    `divide(20, 4) = Value::Result(Ok(Some(Value::S32(5))))`
    and `divide(7, 0) = Value::Result(Err(Some(Value::String(
    "division by zero"))))`. First positive-path check to
    cover a tagged-return type — exercises both `Value::Result`
    arms and `Value::String` payload marshalling in one check.
    Conformance suite: 37 → 38 checks on both LTS and edge;
    differential maintained.

    **Latent Phase 6.2 bug fixed alongside.** The Phase 3b
    check running after other epoch-timer-firing checks
    surfaced an overflow panic at
    `wasmtime::Store::set_epoch_deadline` — the no-deadline
    branch had been passing `u64::MAX` to a wasmtime API that
    treats the argument as a DELTA (internally computed as
    `current_epoch + delta`), so `current + u64::MAX` overflowed
    the moment any earlier timer had incremented the engine
    epoch. Fixed to `u64::MAX / 2` in both v48 + edge adapter
    runtime.rs — still ~2^63 timer fires unreachable in
    practice, and arithmetic-safe. Same site + fix in both
    adapters.
  - **Phase 5.2 (2026-08-29): `Value::Resource` API growth +
    guest-exported resource fixture (executed).** Executes the
    Phase 5.2 design's R2 (id-mediated) plan.

    `runtime/api/src/value.rs` gained `Value::Resource {
    store_id, handle_id }` — Clone-safe (two u64 fields), no
    wasmtime types leak into the API. `Value::kind()` gained the
    `"resource"` arm. Module doc updated to say the variant
    landed.

    Adapter (v48 + edge, kept in sync):
      - `host_state.rs` — `AdapterHostState` gained a
        per-store `store_id` (from a per-adapter atomic
        counter), a `resources: HashMap<u64, ResourceAny>`, and
        `next_handle_id: u64`. Plus `register_resource(ra)` +
        `take_resource(store_id, handle_id)` methods; the
        take is single-consume (removes on read).
      - `value.rs` — `value_to_wasmtime` and `wasmtime_to_value`
        gained a `&mut AdapterHostState` parameter so nested
        `Value::Resource` marshals cleanly. `Val::Resource(ra)`
        → `Value::Resource { store_id, handle_id }` (lift
        registers in the map); `Value::Resource { … }` →
        `Val::Resource(ra)` (lower single-consumes, returning
        `RuntimeError::msg` naming the cross-store or
        double-consume error on failure).
      - `instance.rs` — `Instance::call_export` now supports
        `"iface#method"` syntax alongside `"root_export"`,
        two-step lookup via `get_export_index(store, Some(iface_idx),
        method)`. Needed for the fixture's counters#make-counter
        + counters#sum-counters calls; also matches wit-bindgen's
        naming convention for exports inside interfaces.
      - `host_imports.rs` — HostCall marshalling on the
        registration path uses `store.data_mut()` for the same
        &mut state threading.

    Fixture:
      - `runtime/fixtures/wit/world.wit` gained `export
        counters: interface { resource counter { constructor,
        value, increment }; make-counter; sum-counters; }`. The
        interface wrapping was necessary — a `resource` inside
        a world's top level is IMPORTED (guest calls host);
        putting it inside an exported interface makes it
        exported (host receives handles).
      - `runtime/fixtures/src/lib.rs` — `CounterImpl` with
        `Cell<i32>` interior mutability; impls of both
        `exports::counters::GuestCounter` and
        `exports::counters::Guest for Component`.

    Conformance:
      - New check
        `cargo_component_fixture.counter_resource_round_trips_construct_call_and_consume`
        exercises FOUR sub-cases in one instantiation:
          1. `counters#make-counter(10)` → `Value::Resource {
             store_id, handle_id }` — the lift half.
          2. `counters#make-counter(32)` — second handle,
             same store_id, distinct handle_id.
          3. `counters#sum-counters(a, b)` = `Value::S32(42)` —
             the lower half; both handles single-consumed.
          4. Re-pass the (now-consumed) handles to
             sum-counters again — expect
             `RuntimeError::msg("not registered")`, proving
             the double-consume guard fires cleanly rather
             than trapping via UAF.

    Conformance suite: **43 → 44** on both LTS and edge;
    differential green. **Value-variant coverage is now complete
    for every WIT type modelled today** — the only remaining
    gaps in the Value enum are the deferred preview3 surfaces
    (Map, Future, Stream, ErrorContext, FixedLengthList) that
    both adapters still reject with `unmodelled`.
  - **Phase 6.2.d.1 end-to-end proof (2026-08-29): dlopen guest runs
    through the full abstraction, prints HELLO FROM DLOPEN.** After
    the initial Phase 6.2.d.1 landing built + tested at the API
    surface (skipped when fixtures were absent), this session built
    the `webassembly-component-orchestration` example components
    (`dynlink-dlopen-guest`, `dynlink-echo-provider`), ran the
    integration test end-to-end, and hit a real bug in the Phase
    6.2.b.3 rep-recovery design.

    ## Bug: Phase 6.2.b.3 parallel-map design broken on round-trip

    `host_resource_reps: HashMap<u64, u32>` was keyed by
    `handle_id`, but `register_resource` assigns a FRESH handle_id
    per lift. When the guest returns a handle to the host via a
    method call, its handle_id ≠ the handle_id we emitted. The
    parallel map lookup fails; the host can't recover the rep;
    invoke traps with "no host-supplied rep known".

    ## Fix (wasmos commit 571220d)

    `resource_rep` now recovers the rep from the ResourceAny
    directly via `wasmtime::component::ResourceAny::try_into_resource_dynamic`.
    ResourceAny is `Copy`, so we lift a copy out of `state.resources`,
    convert to `ResourceDynamic`, read `.rep()`. The original
    ResourceAny stays in the map for continued round-tripping.
    Removed the parallel host_resource_reps map + its population.
    Guest-created resources cleanly fail the conversion, returning
    a well-named error.

    ## Round-trip verified end-to-end

    Datalink main bumped datalink-dynlink-wasmos's wasmos rev to
    include the fix (`00fd3e7`); ducklink-host bumped its
    datalink-dynlink-wasmos + wasmos-runtime-api + wasmos-runtime-select
    revs (`d352ce9`); the migrated
    `crates/ducklink-host/tests/compose_dynlink_dlopen.rs`
    integration test now PASSES:

        [test] dlopen migration proof: 2 guest runs, both printed
               via shared provider

    ## Wasmos primitives exercised end-to-end (all landed this
    workstream)

    - `SelectedRuntime::new` + `compile_component` + `instantiate`
    - `Instance::call_wasi_command`
    - `HostImports` + `HostCall` + `HostCallContext`
    - `HostCallContext::new_host_resource` (Phase 6.2.b.2)
    - `HostCallContext::resource_rep` (Phase 6.2.b.3 as fixed)
    - `Value::Resource` (Phase 5.2) + `Value::Bytes` (Phase 6.2.b) + Value::String
    - `WasiEnvironment::with_stdout_capture` (Phase 6.2.b.4)
    - Auto-registered resource types on HostImports interfaces (Phase 6.2.b)
    - `imported_instance_names` (Phase 6.1a)

    **The wasmos abstraction is proven end-to-end against a real
    consumer workload.** The dlopen test-path migration (Phase
    6.2.d.1) is complete and validated. Remaining ducklink work
    (Phase 6.2.d.2 ExtensionStoreState + Phase 6.2.d.3 DotcmdState)
    is production-path refactoring — separate multi-session
    workstreams gated on ducklink's own priorities.
  - **Phase 6.2.d.1 (2026-08-29): ducklink DynState migration
    (executed).** First site-by-site consumer landing under the
    Phase 6.2.c D2 coexistence pattern. Ducklink commits `c804531`
    (branch) + `f45838d7` (merge to main), pushed to origin.
    Migrated ducklink's compose:dynlink dlopen test path from
    datalink-dynlink v0.1.x + DynState + `impl_compose_dynlink_host!`
    macro to datalink-dynlink-wasmos v0.1.x +
    `install_host_imports` + `WasiEnvironment::with_stdout_capture`
    (Phase 6.2.b.4).

    Deleted in ducklink:
      - `ducklink_runtime::compose_dynlink::DynState` struct +
        WasiView impl + macro expansion.
      - `ducklink_host::compose_dynlink_test_support` module.

    Rewrote `crates/ducklink-host/tests/compose_dynlink_dlopen.rs`
    against the wasmos abstraction end-to-end: SelectedRuntime,
    Instance::call_wasi_command, WasiEnvironment stdout capture.
    Same assertion semantics ("HELLO FROM DLOPEN"), same
    shared-copy property.

    ExtensionStoreState + DotcmdState (ducklink's production
    paths) unchanged — continue consuming datalink-dynlink v0.1.x.
    They migrate in Phase 6.2.d.2 + 6.2.d.3.

    Wasmos build unaffected. This confirms D2 coexistence works:
    a consumer can migrate site-by-site without touching other
    sites of the same crate.
  - **Phase 6.2.b.4 (2026-08-29): WasiEnvironment stdout/stderr
    capture (executed).** WasiEnvironment gained
    `capture_stdout: Option<Arc<Mutex<Vec<u8>>>>` and
    `capture_stderr`, plus `with_stdout_capture()` /
    `with_stderr_capture()` builder helpers. Adapter (v48 + edge)
    installs a `SharedBufStdout` type implementing wasmtime-wasi's
    `OutputStream + AsyncWrite + StdoutStream + IsTerminal` that
    pushes guest writes into the shared `Arc<Mutex<Vec<u8>>>`
    directly. Capture takes precedence over inherit_stdout /
    inherit_stderr. Serde-skip on the capture fields (runtime
    state doesn't round-trip through serialization).

    Wasmos commit `cf60e25`. New tests
    `tests/stdout_capture.rs` on both adapters (2 tests each).
    Full suite green (10 test-result-ok lines per adapter);
    differential green.

    Unblocks Phase 6.2.d.1 (ducklink DynState migration test's
    "HELLO FROM DLOPEN" stdout assertion).
  - **Phase 6.2.c coexistence landing (2026-08-29): datalink-
    dynlink-wasmos v0.1.0 shipped on datalink main (D2 disposition).**
    Per the Phase 6.2.d recon
    (`docs/design/runtime-abstraction/phase-6-2-d-ducklink-migration.md`),
    option D2 was picked over D1 (all-or-nothing consumer migration)
    and D3 (defer completely): the datalink-dynlink v0.2.0 rewrite
    from Phase 6.2.c was renamed to `datalink-dynlink-wasmos`
    v0.1.0 and shipped as a NEW sibling crate on datalink main
    (commit `6fbb890`), coexisting with the unchanged
    `datalink-dynlink` v0.1.x.

    ## Coexistence semantics

    Two crates ship side-by-side:
      - `datalink-dynlink` v0.1.x — wasmtime-linker installer,
        consumed by ducklink + sqlink today. Continues indefinitely,
        deprecated for NEW uses but not scheduled for removal.
      - `datalink-dynlink-wasmos` v0.1.x — wasmos-abstraction
        implementation, consumed by new abstraction-aware hosts +
        consumers migrating piecewise.

    ## Why D2 unblocks Phase 6.2.d/e

    Before D2, the v0.2.0 rewrite on branch blocked ducklink migration
    because any consumer that adopted it forced ALL consumer sites
    (DynState + ExtensionStoreState + DotcmdState) to migrate at
    once. Under D2, ducklink can migrate site-by-site: e.g.
    DynState first (its own compose_dynlink test path), then
    ExtensionStoreState (production loader), then DotcmdState (dot-
    command runner) — each landing independently against
    datalink-dynlink-wasmos while the other sites keep consuming
    datalink-dynlink v0.1.x.

    Same shape for sqlink: migrate the async paths incrementally.

    ## Wasmos-side implication

    None immediately. Wasmos's `[patch]` block continues to point at
    the local datalink checkout; since datalink-dynlink is unchanged,
    the wasmos build is unaffected. The new datalink-dynlink-wasmos
    crate has zero wasmos consumers today (no source-code use in
    wasmos workspace).

    Long-term: as consumers migrate to datalink-dynlink-wasmos, the
    old datalink-dynlink crate loses consumers. Once ducklink +
    sqlink are fully migrated, datalink-dynlink can be archived.
  - **Phase 6.2.b.3 (2026-08-29): HostCallContext::resource_rep
    (executed).** Closes the handle-id vs rep mismatch flagged as
    a TODO in the Phase 6.2.c datalink-dynlink rewrite. Value::Resource
    received from the guest carries an adapter-assigned `handle_id`
    (assigned freshly per-lift via `state.register_resource`), NOT
    the wasmtime `rep` the host originally supplied to
    `new_host_resource`. HostCalls that store backend state indexed
    by rep couldn't recover it — placeholder was `handle_id as u32`.

    API growth: new method on `HostCallCtxImpl` (+ passthrough on
    `HostCallContext`):

        fn resource_rep(&mut self, value: &Value) -> RuntimeResult<u32>;

    Returns clean errors for: value not being `Value::Resource`,
    cross-store resource (store_id mismatch), no rep recorded
    (resource wasn't host-created via `new_host_resource` — e.g.
    guest-created).

    Adapter (v48 + edge, kept in sync): `AdapterHostState` gained
    `host_resource_reps: HashMap<u64, u32>` — parallel to
    `resources`, only populated for host-created resources.
    `new_host_resource` inserts `(handle_id, rep)` after registering
    the ResourceAny. `resource_rep` consults the map with the
    store-id guard.

    Datalink-dynlink v0.2.0 consumed the primitive on branch
    (datalink commit 1082f3e): `DynLinkBridge::dispatch_invoke`
    replaced `(handle_id as u32)` placeholder with
    `ctx.resource_rep(&handle_value)?`. Wasmos commit 0eb1ad1.
  - **Phase 6.2.c (2026-08-29): datalink-dynlink v0.2.0 rewrite
    (executed, branch not merged).** External peer-repo landing on
    branch `runtime-abstraction-adr-0029-dynlink-rewrite` in the
    datalink repo (commit `0d0cb41`, pushed to origin, NOT merged
    to datalink main). Rewrites `datalink-dynlink` entirely to
    consume `wasmos-runtime-api` primitives:

    - `wasmos-runtime-api` (only dep; NO wasmos-runtime-select —
      the crate takes `Arc<dyn Runtime>` aliased as `RuntimeArc` so
      it's runtime-agnostic).
    - Consumes Phase 6.1a `imported_instance_names`, Phase 5.2
      `Value::Resource`, Phase 6.2.b `Value::Bytes` + auto-registered
      resource types, Phase 6.2.b.2 `HostCallContext::new_host_resource`.

    Public API shape changed BREAKING:
    - OLD: `impl_datalink_dynlink_host!` macro expansion generating
      wasmtime bindgen Host + HostInstance impls on consumer store
      types.
    - NEW: `install_host_imports(HostImports, Arc<B>)` where B
      implements `ProviderBackend`. One-liner at consumer sites,
      no macro hygiene, no wasmtime types leak into consumer code.

    Deleted: `src/reentrant.rs` (789 lines) + integration test —
    used only by the crate's own tests, no external consumers. Port
    to new API deferred until a workload asks.

    Drain verified:
    `cargo tree -p datalink-dynlink | grep -c wasmtime` returns **0**.
    Datalink-dynlink is now genuinely wasmtime-free at the resolved
    dep level — the first shared-machinery crate in the wasmos
    ecosystem to reach that state.

    **Not merged to datalink main.** Merging would break ducklink's
    local dev builds via wasmos's `[patch]` override (ducklink's
    compose_dynlink module + ExtensionStoreState + DotcmdState all
    use the old `impl_datalink_dynlink_host!` pattern). Merge only
    after Phase 6.2.d (ducklink migration) is coordinated.

    Known TODO — Phase 6.2.b.3 (handle-id vs rep mismatch): the
    DynLinkBridge's `dispatch_invoke` uses `handle_id as u32` as a
    placeholder rep-lookup key. Real rep recovery requires either a
    `HostCallContext::resolve_host_resource(&Value)` helper on the
    api side OR extending `Value::Resource` with an optional `rep`
    field for host-owned handles. Bounded design work; will surface
    once ducklink or sqlink drives an end-to-end guest → host
    invoke call.
  - **Phase 6.2.b.2 (2026-08-29): HostCallContext for fresh-host-
    resource allocation (executed).** Third Phase 6.2.b landing.
    Design at
    `docs/design/runtime-abstraction/phase-6-2-b-2-fresh-host-resource.md`.

    Closes the fresh-host-resource-creation gap in `Value::Resource`
    that blocked Phase 6.2.c. Discovered while writing the
    datalink-dynlink rewrite: `Value::Resource` supports guest-
    created + host-received handles (Phase 5.2's counter fixture)
    but NOT host-created + guest-received. Datalink-dynlink's
    `resolve-by-id` returns a fresh `Resource<Instance>` the host
    mints on the fly — exactly the missing direction.

    Four options evaluated (F1 HostCallContext param, F2
    store_id=0 sentinel, F3 new Value::HostResource variant, F4
    per-interface method-response marshalling hook). F1 selected
    after implementation-sketch investigation revealed F3's marshal-
    plumbing complications outweigh F1's one-consumer trait-sig
    change.

    API growth (`runtime/api/src/host_imports.rs`):

        pub trait HostCallCtxImpl {
            fn new_host_resource(&mut self, interface: &str, resource_name: &str, rep: u32) -> RuntimeResult<Value>;
        }
        pub struct HostCallContext<'a> { inner: &'a mut (dyn HostCallCtxImpl + Send) }

    `HostCall::call` sig gained one arg:
    `ctx: &mut HostCallContext<'_>`. Breaking; migrated one
    consumer (the internal echo test's `BumpHandler`) with a
    one-line addition.

    Adapter (v48 + edge, kept in sync):
      - `host_state.rs` — `AdapterHostState` gained
        `host_resource_types: HashMap<(String, String), u32>`
        populated at wire_host_imports time.
      - `host_imports.rs` — new `HostCallCtxAdapter<'a>` struct
        wrapping `StoreContextMut` + implementing
        `HostCallCtxImpl` over `ResourceDynamic::new_own` +
        `.try_into_resource_any`. Registers the fresh
        `ResourceAny` in `state.resources` so the standard
        Value::Resource marshal handles the return path
        trivially. wire_host_imports gained the map out-param;
        dispatch closure builds HostCallCtxAdapter + wraps in
        HostCallContext per-call.
      - `runtime.rs` — `let mut host_state` (was immutable) so
        wire can populate host_resource_types before Store::new.

    New adapter integration tests
    (`tests/host_resource_creation.rs`, both adapters, 2 tests
    each) exercise ctx.new_host_resource against deep-harness.wasm.

    Conformance suite unchanged (no new fixture-level check —
    end-to-end guest-driven verification comes with Phase 6.2.c
    when datalink-dynlink actually exercises the primitive
    end-to-end). Differential green.

    Phase 6.2.c now unblocked; retry with
    `ctx.new_host_resource(LINKER_INTERFACE, "instance", rep)` in
    the datalink-dynlink resolve fns.
  - **Phase 6.2.b (2026-08-29): Value::Bytes byte-payload variant
    (executed).** First abstraction growth for the Phase 6.2 workstream
    (datalink-dynlink migration to wasmos-runtime-api under the
    wasmos-only interface commitment). Adds a byte-payload
    specialisation of the WIT `list<u8>` shape so hot-path callers
    (compose:dynlink/linker.invoke, future serialised RPC surfaces)
    avoid the per-byte `Value::U8` allocation of the
    `Value::List(Vec<Value>)` route.

        Value::Bytes(bytes::Bytes)

    `Value::kind()` gained the "bytes" arm; workspace `bytes` dep
    gained the `serde` feature. Both adapters (v48 + edge) marshal
    identically: lower → `Val::List(Vec<Val::U8>)`; lift canonicalises
    `Val::List` of all-`Val::U8` to `Value::Bytes`. Round-trip
    caveat documented on the variant: `list<u8>` always canonicalises
    to `Value::Bytes` on lift; consumers match `Value::Bytes` as the
    canonical shape. Unit-test count: 6 → 11 per adapter (five new:
    down-direction, up-direction, non-u8-list-stays-list,
    empty-bytes, round-trip-via-list).

    ## Phase 6.1b follow-up landed alongside (dep-path fix)

    Phase 6.1b's original datalink-contract Cargo.toml used a `path`
    dep to `../../../wasmos/runtime/api` — which resolved in the
    local dev environment but broke external consumers fetching the
    crate by git rev (the path resolves inside the cargo git cache,
    not to a sibling checkout). Fixed in datalink commit 9b48e59
    (branch runtime-abstraction-adr-0029-contract-git-dep, merged
    + pushed): switched to a git dep pinned to wasmos main rev
    2406cc7 (this Phase 6.2.b landing).

    ## Ducklink-side consumer landing (datalink commit 48e5bef)

    Ducklink-runtime bridges its legacy `(&Engine, &Component)`-taking
    contract-guard wrappers to the new
    `(&CompiledComponent, &str)`-taking datalink-contract API via a
    local `CompiledComponentImpl` bridge (see
    ducklink `crates/ducklink-runtime/src/contract_guard_bridge.rs`).
    Public API surface unchanged — 500+ caller sites in ducklink +
    downstream consumers stay on the old sigs. Bridge retires when
    the compile-side of ducklink migrates to
    wasmos-runtime-api::Runtime::compile_component (Phase 6+
    follow-up).

    ## The [patch]-cascade incoherence bug this fixed

    The dep-path issue silently broke wasmos's own build (main branch)
    for anyone with a ducklink checkout: wasmos's `[patch]` block on
    datalink redirected to local, which pulled the migrated
    datalink-contract, which required a wasmos-runtime-api that
    resolved through git-cache-relative paths and failed. Root cause:
    Phase 6.1b landed without a `cargo check --workspace` after
    merging the datalink migration — that check would have caught the
    incoherence. Discipline follow-up: any cross-repo migration that
    touches wasmos's `[patch]` block target MUST end with a
    `cargo check --workspace` on wasmos.
  - **Phase 6.1 (2026-08-29): component-metadata introspection
    surface + design (executed 6.1a).** Opens the consumer-migration
    workstream. Design at
    `docs/design/runtime-abstraction/phase-6-1-component-metadata-introspection.md`;
    motivating consumer is `datalink-contract` (external peer repo,
    83 wasmtime sites, only 2 pub fns leak wasmtime types).

    API growth in `runtime/api/src/component.rs`: one method on
    `CompiledComponentImpl` + passthrough on the opaque
    `CompiledComponent`:

        fn imported_instance_names(&self) -> Vec<String>;

    Returns one string per imported instance in WIT canonical form
    (`<namespace>:<package>/<interface>[@<version>]`). The
    `ComponentItem` type payload is deliberately dropped at the
    adapter boundary — callers that want type detail get a targeted
    method later. Options considered + rejected: iterator return
    (marginal ergonomic delta, lifetime plumbing at adapter
    boundary), targeted `find_imported_package_version` (commits
    api to one WIT identifier grammar), full `ComponentType`
    handle (overreach, no inventory demand).

    Adapter (v48 + edge, kept in sync):
      - `compiled.rs` — `WasmtimeCompiledComponent` gained a
        `engine: wasmtime::Engine` field (Arc-shaped internally, so
        clone is a refcount bump). The `imported_instance_names`
        impl is a one-line body calling
        `.component_type().imports(&engine).map(|(n,_)| n.to_string()).collect()`.
      - `runtime.rs` — both `compile_component` construction sites
        pass `engine: self.engine.clone()` alongside the existing
        fields.

    Conformance suite: one new `component_metadata.*` category
    (new `runtime/conformance/src/checks/component_metadata.rs`)
    with two checks —
    `imported_instance_names_of_a_no_imports_component_is_empty`
    (over the existing `add_component` WAT fixture, which has no
    imports) and
    `imported_instance_names_returns_wit_canonical_names` (over a
    new `imports_example_host_component` WAT fixture that imports
    `example:host/echo`). Suite goes 44 → 46 on both adapters;
    differential green (`lts_and_edge_agree_on_every_conformance_check`).

    Fixture-crate note: the new
    `fixtures::imports_example_host_component` WAT is a lift of
    the inline CALLER_COMPONENT_WAT already used by both adapters'
    `tests/host_imports.rs` (Phase 4-unblocker). Sharing lets the
    two paths agree on the imports-shape source of truth.

    Adapter-level unit-test scope decision: the two conformance
    checks already exercise the adapter surface end-to-end
    per-runtime (they run under both v48 and edge test suites via
    `run_conformance`), so separate unit tests in
    `compiled.rs::tests` would duplicate coverage without new
    signal. The conformance suite IS the adapter's test surface
    for this API — that's the architectural intent.

    Phase 6.1b (`datalink-contract` migration) is deferred as a
    separate landing in the peer repo — swap two fn signatures,
    drop `wasmtime` + `wasmtime-wasi` deps, verify
    `cargo tree | grep -c wasmtime` returns 0. The wasmos-side
    work (this landing) is safe to ship regardless.
  - **Phase 5.3 (2026-08-29): preview3-adjacent Val flavours
    modelled end-to-end (executed).** The last five `unmodelled`
    sites in `runtime/wasmtime/{v48,edge}/src/value.rs` — Map,
    FixedLengthList, ErrorContext, Future, Stream — now marshal
    real values rather than rejecting. Zero `unmodelled` sites
    remain; the whole `wasmtime::component::Val` surface is
    modelled by `wasmos_runtime_api::Value`.

    `runtime/api/src/value.rs` gained five variants:

        Value::Map(Vec<(Value, Value)>)
        Value::FixedLengthList(Vec<Value>)
        Value::ErrorContext { store_id, handle_id }
        Value::Future        { store_id, handle_id }
        Value::Stream        { store_id, handle_id }

    All five are Clone-safe (structural or (u64, u64)), no
    wasmtime types leak. `Value::kind()` gained matching arms.

    Adapter (v48 + edge, kept in sync):
      - `host_state.rs` — three more per-store tables
        `error_contexts` / `futures` / `streams`, each keyed by
        the same monotonic `next_handle_id` as `resources`.
        Storage type is the whole `wasmtime::component::Val`
        rather than the inner `*Any` types — wasmtime keeps
        `ErrorContextAny` / `FutureAny` / `StreamAny` behind a
        `mod values` visibility boundary (the concrete type name
        is unreachable from outside the wasmtime crate), but
        `Val` itself is public and `Clone`, so Val-storage is
        functionally equivalent for the marshal round-trip. Six
        new methods on `AdapterHostState`:
        `register_error_context` / `take_error_context`,
        `register_future` / `take_future`, `register_stream` /
        `take_stream`. Same store-id guard + single-consume
        semantics as `register_resource` / `take_resource`.
      - `value.rs` — `unmodelled` fn deleted; both marshal fns
        gained six new match arms. Map + FixedLengthList are
        structural (elements marshalled recursively). The three
        opaque handles use the same id-mediated indirection as
        `Value::Resource`: lift registers a fresh handle-id and
        emits `Value::ErrorContext { store_id, handle_id }` (or
        Future / Stream); lower single-consumes and returns
        `RuntimeError::msg` on cross-store or double-consume.

    Adapter unit tests (`value::tests` module, both adapters, 6
    tests each):
      - Map round-trip: `Val::Map(vec![(String, U32) × 2])` →
        `Value::Map(...)` → `Val::Map(...)` — structural
        equality on all fields.
      - FixedLengthList round-trip: `Val::FixedLengthList(vec![
        S32 × 3])` → `Value::FixedLengthList(...)` →
        `Val::FixedLengthList(...)`.
      - Three "missing-id" tests, one per opaque handle:
        construct a synthetic `Value::ErrorContext` / `Future` /
        `Stream` carrying the store's real `store_id` but a
        never-registered `handle_id`, marshal it, expect a
        clean `"not registered"` error naming the handle kind.
      - Cross-store rejection: construct
        `Value::ErrorContext { store_id: real + 1, ... }`,
        marshal it, expect a `"cross-store"` error.

    Fixture-level exercise deferred — cargo-component's
    wit-parser doesn't yet accept the preview3 WIT surface
    (`map<K, V>`, `list<T, N>`, `future<T>`, `stream<T>`,
    `error-context`), so a live guest-driven check would need
    pipeline work outside this phase's scope. The unit tests
    exercise the marshal paths directly (Map + FixedLengthList
    fully round-trip; the three opaque handles cover the guard
    branches — construct + take from within the same store
    requires a real guest producing a `Val::ErrorContext` etc.,
    which the current cargo-component fixture pipeline can't
    yet emit).

    Conformance suite: **44 → 44** (no fixture-level check
    added this phase); unit-test count on both v48 + edge:
    **0 → 6** in `value::tests`. Workspace-wide
    `cargo check` clean; differential harness green.
  - **Phase 5.1 (2026-08-29): audit subsystem extracted
    (executed).** Executes the Phase 5.1 design as one landing
    (5.1a + 5.1b together). Two new crates:
    `crates/wasmos-audit-secure-log/` (verbatim move from
    `src/audit_secure_log.rs`; zero `crate::*` imports at the
    source) and `crates/wasmos-audit-boot/` (moved from
    `src/audit_boot.rs` with the public API refactored per the
    design note — the three SystemConfiguration-taking fns
    replaced by primitive-taking `resolve_audit_storage_path(body,
    content_type)`, `resolve_audit_tenant(body, content_type)`,
    `build_audit_wiring_from_parts(tenant, storage_path)`).
    Wasmos-runtime keeps the historical `wasmos_runtime::audit_boot`
    + `wasmos_runtime::audit_secure_log` re-export shims (same
    pattern as `src/sql.rs`, `src/procedures.rs`,
    `src/projections.rs`); the SystemConfiguration-taking
    wrappers stay in the shim as one-line convenience adapters
    over the extracted primitive-taking API — so
    `src/bootstrap/mod.rs`'s two `build_audit_wiring(&cfg)` call
    sites continue to work without touch-up. `wasmos-daemon`
    migrated to depend on the extracted crates directly (both
    src and tests) — the actual point of the extraction. No
    drain effect (wasmos-daemon is already allowlisted per
    Phase 4.5); the wins are compile-time and reuse for future
    embedders (audit-only sinks, out-of-repo runtime
    distributions, CI tools that want SecureLog without booting
    a runtime). Trigger: user asked to execute the deferred
    Phase 5+ items after Phase 4.6.a's mechanical-drain close.
  - **Phase 4.6.a (2026-08-28): `wasmos-girder-continuity`
    reclassified — the ADR-0029 mechanical drain is complete.**
    Follows Phase 4.6's external migration plan, picking the G2
    option (reclassify as a peer-repo runtime distribution
    bridge). Same architectural framing as Phase 4.8's
    reclassification of `wasmos-runtime`: girder-runtime is the
    wasmtime distribution of girder's runtime, and
    `wasmos-girder-continuity` bridges wasmos-runtime to that
    distribution — the bridge is architecturally wasmtime-native
    by design of the girder+wasmos ecosystem boundary.

    Policy docs grew a SEVENTH eligibility bullet — "peer-repo
    runtime distribution bridge" — codifying the pattern for
    future peer-repo bridges. The escape hatch remains available:
    a non-wasmtime girder-runtime (WAMR-girder, browser-girder,
    etc.) triggers either a bridge-crate migration to the peer's
    new distribution or a new sibling bridge — not a refactor of
    the wasmtime-flavor bridge.

    `MIGRATION_EXCEPTIONS`: 1 → **0**. `ADAPTER_ALLOWLIST`: 10 →
    11. Observed wasmtime consumers per the scan: 12 (unchanged
    from reclassification pattern — the crate is still a
    consumer, just now an allowlisted one).

    **ADR-0029 exit criterion realized in full.** The stated
    goal — wasmtime major upgrades change one adapter, not six
    repos — is met, and the `MIGRATION_EXCEPTIONS` drain metric
    is at zero. Every workspace-addressable crate is either
    consuming the abstraction directly (via `wasmos-runtime-select`
    or `wasmos-runtime-api`) or is on the allowlist under one of
    seven documented eligibility categories (adapter,
    architectural infrastructure, native satisfier, runtime host,
    component manager, wasmtime distribution, peer-repo runtime
    distribution bridge). Every remaining Phase 5+ item
    (audit-subsystem extraction, `Value::Resource` growth) is
    documented as design-note-only, execution gated on concrete
    embedder or workload demand.
  - **Phase 5.2 (2026-08-28, design landed): `Value::Resource`
    API growth + resource fixture.** Design note at
    `docs/design/runtime-abstraction/phase-5-2-resource-value-and-fixture.md`.
    Post-Phase-3b, the fixture covers all Value variants EXCEPT
    `Value::Resource` — `runtime/api/src/value.rs` explicitly
    defers it "until a workload asks", and both adapter
    `value.rs` files reject `Val::Resource(_)` with an
    "unmodelled" error. Design note evaluates three paths for
    the growth: R1 `Arc<Mutex<ResourceAny>>` inline in the
    variant (Clone-safe but adds locking overhead + lifetime
    footgun); R2 id-mediated indirection with a
    `Value::Resource { store_id, handle_id }` variant plus a
    per-store `HashMap<u64, ResourceAny>` on the adapter (smallest
    surgery, clean cross-store misuse rejection); R3 bifurcate
    into `OwnedValue` + `Value` (type-system-enforced lifetime,
    but breaks the single call_export surface). Recommended: R2
    with a store-id guard that catches cross-store misuse at
    marshal-back time. Execution deferred until a concrete
    workload trigger (ducklink migration, wasmos-daemon
    workflow, or self-generated conformance-completeness push).
    Full scope estimated at 4-6 hours of adapter work + fixture
    + check — multi-turn. Conformance suite target on execution:
    43 → 44 checks.
  - **Phase 5.1 (2026-08-28, design landed): audit subsystem
    extraction (`wasmos-audit-boot` + `wasmos-audit-secure-log`).**
    Design note at
    `docs/design/runtime-abstraction/phase-5-1-audit-subsystem-extraction.md`.
    First named Phase 5+ QoL follow-up under Phase 4.8's escape
    hatch. Blocker identified: `audit_boot`'s public API takes
    `&SystemConfiguration`, and `SystemConfiguration` is deeply
    wasmtime-coupled (imports `wasmtime::component::{Component,
    Linker, ResourceTable}` + `wasmtime::{Engine, Store}` +
    `wasmtime_wasi::WasiCtx` at its top). Extracting audit_boot
    with current signatures would just move the wasmtime dep to
    the new crate. Design decision: refactor audit_boot's
    public API to take primitives (`body: &[u8]`, `content_type:
    &str`, `storage_path: Option<&str>`, `tenant: &str`) instead
    of `&SystemConfiguration`; retain the
    `SystemConfiguration`-taking wrappers in wasmos-runtime as
    convenience one-liners. Split into Phase 5.1a
    (`wasmos-audit-secure-log`, no coupling refactor needed) +
    Phase 5.1b (`wasmos-audit-boot`, API refactor first).
    Neither drains — wasmos-daemon is already allowlisted per
    Phase 4.5. Both are engineering hygiene (compile-time win +
    reuse for future embedders). Execution deferred until a
    concrete embedder-demand trigger: an audit-only sink, an
    out-of-repo runtime distribution, or a CI tool that wants
    the SecureLog surface without booting wasmos-runtime.
  - **Phase 4.6 (2026-08-28, external migration plan landed):**
    peer-repo migration plan for `wasmos-girder-continuity`.
    Design note at
    `docs/design/runtime-abstraction/phase-4-6-girder-continuity-migration.md`.
    Only remaining `MIGRATION_EXCEPTIONS` entry (external via
    `girder-runtime` peer-repo path dep). Plan lays out three
    girder-side options: G1 girder-runtime adopts
    `wasmos-runtime-api` (portable but large — needs abstraction
    API growth for pooling-allocator/ResourceLimiter/SharedMemory
    coverage girder uses); G2 girder-runtime reclassifies its
    own wasmtime coupling as its wasmtime distribution
    (analogous to Phase 4.8 — wasmos-side adds an "peer-repo
    runtime distribution bridges" eligibility bullet to the
    allowlist); G3 girder-runtime hides wasmtime behind a Cargo
    feature (analogous to wasmos-runtime-provider precedent per
    Phase 0 inventory finding #5). Recommended default: G2 with
    girder team ack. wasmos-side landing after their decision
    is a ~30-line policy commit (G2) or an entry removal after
    scan-verified drain (G1/G3). Either path closes
    `MIGRATION_EXCEPTIONS` at 0. No wasmos-side blocking
    pressure — dep-check keeps passing through the current
    allowlist union until the girder-side decision lands.
  - **Phase 4.8 (2026-08-28): `wasmos-runtime` (root) reclassified
    — the wasmtime distribution.** After a design co-visit
    (docs/design/runtime-abstraction/phase-4-8-wasmos-runtime-root.md
    scoping written into the ADR summary here; see also the
    Phase 0 inventory at
    docs/design/runtime-abstraction/inventory-wasmos.md) the
    root crate moves from `MIGRATION_EXCEPTIONS` to
    `ADAPTER_ALLOWLIST` as *the wasmtime distribution of the
    wasmos runtime*. Same reclassification shape as Phase 4.1
    (native satisfiers), Phase 4.5 (daemon), Phase 4.7.b
    (component manager), and Phase 9-followup (CLI).

    The choice: `wasmos-runtime` today is a 22k-line composed
    system where the wasmtime coupling is distributed across
    ~30 modules, 456 direct `wasmtime::` uses, 5 `pub mod`
    bindgen! blocks in `lib.rs`, and a `bootstrap::init` that
    spins up a `wasmtime::Engine`. The `host_wasmtime_*` +
    `wasip2_host` + `conversions.rs` subsystems are wasmtime-
    native by design (they implement the `host:wasmtime/*` WIT
    interfaces that let guests drive wasmtime from inside a
    component); `internal::HostState` + `add_to_linker` are the
    wasmtime-linker composition layer; `bootstrap::init` is
    what wasmos-daemon calls to start the runtime. A `wasmos-
    runtime` that doesn't spin up wasmtime is an empty box —
    that would be a *framework*, not a distribution.

    ADR-0029's stated exit criterion is that wasmtime major
    upgrades change one adapter, not six repos — met by the
    `wasmos-runtime-api` + `-select` + adapter + conformance
    stack that has been in place since Phase 6. That criterion
    doesn't require `wasmos-runtime` itself to become portable;
    it requires the abstraction to be *available* for
    consumers who need it. Reclassifying `wasmos-runtime` as
    the wasmtime distribution is architecturally honest with
    the design that's actually shipped. A future
    `wasmos-runtime-wamr` / `-browser` / other-non-wasmtime
    distribution would be a peer crate composed from the
    abstraction primitives, not a refactor of this one.

    Policy docs grew a SIXTH eligibility bullet — "the
    wasmtime distribution of the wasmos runtime" — naming
    the design commitment and the escape hatch: individual
    subsystem extractions (e.g. `wasmos-audit-boot` for
    embedders who want the audit subsystem without booting the
    full runtime, per Phase 4.2's inventory finding for
    wasmos-daemon) land as ADR-0029 Phase 5+ quality-of-life
    follow-ups gated on concrete embedder demand — same
    trigger discipline as ADR-0022 §Option B and Phase 4.7.b.

    `MIGRATION_EXCEPTIONS`: 2 → 1. `ADAPTER_ALLOWLIST`: 9 →
    10. Observed wasmtime consumers per the scan: 11
    (unchanged from the reclassify — the crate is still a
    consumer, just now an allowlisted one). Only remaining
    `MIGRATION_EXCEPTIONS` entry: `wasmos-girder-continuity`
    (external via girder-runtime peer repo, not addressable
    from this workspace — Phase 4.6 waits on the girder team's
    own runtime-abstraction adoption).

    **Workspace-addressable ADR-0029 mechanical drain is
    now complete.** Every crate whose migration status was
    addressable inside this workspace has been either drained
    (7 crates) or reclassified (7 crates). What remains
    (`wasmos-girder-continuity`) is external work. The
    abstraction (`wasmos-runtime-api` + `-select` + 2
    adapters + 43-check conformance + differential harness +
    dev-dep-aware CI enforcement + operator CLI + Phase 3b
    positive-path fixtures) is in place and honored by every
    workspace crate that isn't intrinsically wasmtime-native
    by design.
  - **Phase 4.7.b (2026-08-28): `wasmos-component-manager`
    reclassified.** After a design co-visit with ADR-0022
    §Decision, the crate moves from `MIGRATION_EXCEPTIONS` to
    `ADAPTER_ALLOWLIST` as a wasmtime-native component manager.
    The choice: ADR-0022 §Decision Option C committed to a
    `LinkerBuilder<S>` trait shape that pins `ComponentManager<S>`
    to whatever store-data type an embedder picks precisely
    because wasmtime's own `Linker<T>`+`Store<T>` share `T` at
    instantiate. Rewriting to the abstraction's `Arc<dyn
    HostCall>` model would lose the cross-interface shared-state
    coherence the ADR-0022 chose; adding a parallel wiring
    surface would double the CM's public API. ADR-0022's own
    §Open questions "Option B remains on the table" note frames
    a follow-up as gated on measured pain, not hypothesized. No
    concrete non-wasmtime CM consumer exists today, so the
    reclassification is architecturally honest: the CM is
    wasmtime-native by design, same shape as the ADAPTER_ALLOWLIST's
    other four eligibility categories (adapter / architectural
    infrastructure / native satisfier / runtime host).

    Policy docs grew a fifth eligibility bullet — "component
    manager built on the wasmtime `Linker<T>`/`Store<T>` model"
    — naming the ADR-0022 §Decision commitment and the
    escape-hatch trigger (a real embedder — WAMR, browser,
    out-of-repo — that wants a component manager against
    `wasmos-runtime-api`). Absent that trigger, the crate stays
    on the allowlist; if the trigger fires, Phase 4.7.c would
    execute either the rewrite or the additive-trait migration
    laid out in the Phase 4.7 design note.

    `MIGRATION_EXCEPTIONS`: 3 → 2. `ADAPTER_ALLOWLIST`: 8 → 9.
    Observed wasmtime consumers per the scan: 10 → 9 (the
    crate itself + no transitive drainers; it had no transitive
    consumers). Only remaining `MIGRATION_EXCEPTIONS` entries:
    `wasmos-runtime` (the root) and `wasmos-girder-continuity`
    (external via girder-runtime peer repo). Every remaining
    entry is either the abstraction's actual migration target
    or is architecturally external to this workspace.
  - **Phase 4.7.a (2026-08-28): tractable subset — test dev-dep
    hygiene.** Execution-time discovery: the Phase 4.7 design's
    Axis 1 provider/loader migration is **materially entangled
    with Axis 2** — `instantiate_component(engine: &Engine,
    compiled: &Component, builder: &dyn LinkerBuilder<S>)`
    can't swap Engine for `SelectedRuntime` because
    `LinkerBuilder::add_to_linker` needs a
    `wasmtime::component::Linker<S>` to write into, which needs
    a `wasmtime::Engine` to construct. So the entangled surfaces
    (provider.rs Engine field, loader.rs public
    `instantiate_component`, registry.rs Component/Store fields)
    wait on Axis 2 to decide the fate of `LinkerBuilder<S>`.
    Design note updated with an "Execution-time discovery"
    preamble that revises Phase 4.7 phasing: 4.7.a = test
    dev-dep hygiene only (this landing), 4.7.b = joint
    Axis 1 + Axis 2 execution.
    What actually landed: `crates/wasmos-component-manager`'s
    `[dev-dependencies]` swapped `wasmos-runtime = { path = "../.." }`
    for `wasmos-sql = { workspace = true }`; two integration
    tests' imports migrated from `wasmos_runtime::sql::*` +
    `wasmos_runtime::projections::Value` to `wasmos_sql::*` +
    `wasmos_sql_types::Value`. Same pattern as Phase 4.4's
    cap-authority migration. One stale test assertion also
    fixed: `call_start_returns_workflow_id_column` was parsing
    the returned workflow_id as a bare UUID, but the crate's
    own `procedures/start.rs::workflow_id_result` grew a
    `"cm:"` prefix since the test was last built (same
    dev-only-test-suite-drift class as the two Phase 4.4
    fixes). 114 CM tests pass. Does NOT drain
    `wasmos-component-manager` from
    `MIGRATION_EXCEPTIONS` — its own production wasmtime dep
    for the ADR-0022 `LinkerBuilder<S>` public trait keeps it
    on the list until Phase 4.7.b lands.
  - **Phase 4.7 (2026-08-28, design landed; execution as Phase
    4.7.a / 4.7.b): `wasmos-component-manager` migration
    design.** Docs-only landing at
    `docs/design/runtime-abstraction/phase-4-7-component-manager-migration.md`.
    Same shape as the Phase 4.3 design → 4.3.a execution split:
    a substantial refactor is scoped up-front before code moves.
    Key findings: (1) the 54 wasmtime references split cleanly
    across two axes — Axis 1 = internal storage + engine
    lifecycle (registry, provider, loader internals, procedures,
    tests; ~45 refs), Axis 2 = the public `LinkerBuilder<S>`
    trait's `&mut Linker<S>` signature (loader.rs public API;
    ~9 refs). (2) Axis 1 maps 1:1 to the existing abstraction:
    `wasmtime::Engine` → `SelectedRuntime`,
    `wasmtime::component::Component` →
    `wasmos_runtime_api::CompiledComponent`, `Store` +
    `Linker::instantiate` → `Runtime::instantiate`,
    `wasmtime::component::Val` → `wasmos_runtime_api::Value`
    (Phase 4-preflight). Zero API growth needed. (3) Axis 2 is
    genuinely different — the abstraction's per-WIT-interface
    `HostImports::register(Arc<dyn HostCall>)` doesn't have the
    same shape as `add_to_linker(&mut Linker<S>)`, and migrating
    downstream `LinkerBuilder<S>` impls is an API-breaking
    coordinated cross-repo move. Design decision: **execute
    Axis 1 as Phase 4.7.a, defer Axis 2 to Phase 4.7.b** —
    where Axis 2 has three unranked options (rewrite the trait
    against `HostImports`; add a portable trait additively;
    reclassify the crate to `ADAPTER_ALLOWLIST` as a
    wasmtime-native component manager). ADR-0022 §Decision needs
    a co-visit before choosing. Neither Phase 4.7.a nor Axis 2's
    "additive"/"rewrite" alone drains
    `wasmos-component-manager` from `MIGRATION_EXCEPTIONS`; the
    "reclassify" arm would (3 → 2). Test-dev-dep hygiene
    sub-step (swap `wasmos-runtime` → `wasmos-sql` for the two
    SqlService-flavoured integration tests, same shape as
    Phase 4.4) folds into 4.7.a.
  - **Phase 4.6 (2026-08-28): `adapter-{endive,js,wamr}` sandwich
    tests relocated.** Each `adapter-*` crate carried a
    `[dev-dependencies]` entry on `wasmtime` + `wasmos-runtime` +
    `tokio` + `tokio-tungstenite` + `futures-util` purely to drive
    a single websocket sandwich test at
    `crates/adapter-{name}/tests/websocket_sandwich_{name}.rs`.
    All three tests were relocated into `wasmos-runtime`'s own
    `tests/` tree as `adapter_{name}_websocket_sandwich.rs` (same
    disposition pattern as Phase 4.4's `network_connect_grant.rs`
    move), and the five dev-deps were dropped from each adapter
    Cargo.toml — the adapter crates now ship purely as wasm-guest
    cdylibs with zero native-side test coupling. Path lookups
    inside each test were simplified (`CARGO_MANIFEST_DIR` is now
    the workspace root, so the two upward `.pop()` calls that
    walked out of `crates/adapter-{name}/` were removed).
    `adapter-wamr/tests/host_wamr_call_throughs.rs` stays in place
    — it only walks the built wasm's imports statically, no
    wasmtime or wasmos-runtime coupling. `MIGRATION_EXCEPTIONS`:
    6 → 3. All three tests compile + pass in their new home;
    workspace check clean.
  - **Phase 4.5 (2026-08-28): `wasmos-daemon` reclassified.**
    Same shape as Phase 4.1's native-satisfier reclassification
    and the Phase 9 CLI allowlist entry: the daemon is a
    *runtime host*. Its `main.rs` boots wasmos-runtime via
    `wasmos_runtime::bootstrap::init` and exposes an
    HTTP-over-Unix-socket procedure surface for operator
    commands. It can't migrate off wasmos-runtime without
    ceasing to be a wasmos-runtime daemon; consumers who want a
    different runtime build one against the abstraction (Phase
    4-unblocker), not by refactoring the daemon. Investigation
    ruled out audit-subsystem extraction as the drain lever
    because `bootstrap::init`, `System`, and `SystemState` are
    the daemon's real coupling — extracting audit_boot alone
    would only decouple the daemon's audit path, not drop its
    wasmos-runtime dep. Instead moved to `ADAPTER_ALLOWLIST`
    with a fourth eligibility bullet added to the policy
    module-header docs: "runtime host" now stands alongside
    runtime adapter / architectural infrastructure / native
    wasmtime satisfier. `MIGRATION_EXCEPTIONS`: 7 → 6. Only
    remaining transitive: `wasmos-girder-continuity` (external
    via girder-runtime, Phase 4.6). Observed wasmtime consumers
    per the scan: 14 (unchanged — the crate is still a
    consumer, just now an allowlisted one). Every direct
    consumer left on the list is a genuine per-crate migration
    target: `adapter-{endive,js,wamr}`, `wasmos-component-manager`,
    and `wasmos-runtime` (the root).
  - **Phase 4.4 (2026-08-28): `wasmos-capability-authority`
    drained.** Three integration tests dealt with:
      - `tests/capability_authority_projections.rs`,
        `tests/capability_authority_sql.rs` — imports migrated
        from `wasmos_runtime::sql::*` +
        `wasmos_runtime::projections::Value` to `wasmos_sql::*`
        + `wasmos_sql_types::Value` (same pattern as Phase 4.3.a's
        scheduler + chronos-e2e migrations).
      - `tests/network_connect_grant.rs` — **relocated** from
        `crates/wasmos-capability-authority/tests/` into
        `wasmos-runtime`'s own `tests/` tree. The test uses
        `wasmos_runtime::internal::HostState`,
        `wasmos_runtime::host_invocation::InvocationScope`, and
        `wasmos_runtime::host_network::*` — all wasmos-runtime
        internals with no portable equivalent today (rewriting
        it against `HostImports::register` + a portable
        `HostCall` for `wasmos:host/network` was ruled a bigger
        surgery than the disposition justified; Phase 4.2's
        design note anticipated both options and this landing
        picks the smaller). Zero import changes on the move —
        external integration tests already use `wasmos_runtime::`
        paths.
    `wasmos-capability-authority`'s `[dev-dependencies]` swaps
    `wasmos-runtime = { path = "../.." }` for
    `wasmos-sql = { workspace = true }`. `MIGRATION_EXCEPTIONS`:
    8 → 7. Observed wasmtime consumers per the scan: 15 → 14.
    Remaining transitive consumers: `wasmos-daemon`
    (production coupling to audit_boot + audit_secure_log +
    bootstrap::init — Phase 4.5) and `wasmos-girder-continuity`
    (external via girder-runtime — Phase 4.6).
  - **Phase 4.3.a (2026-08-28): `SqlService` extraction executed.**
    New crate `crates/wasmos-sql/` with 8 source files (~2200
    lines) moved verbatim from `src/sql/`: lib.rs (module wiring +
    the `SqlExtensionLifecycle` trait), service.rs (SqlService),
    parser.rs, duckdb_adapter.rs, sqlite_adapter.rs, helpers.rs,
    shape.rs, types.rs, tests.rs. Zero wasmtime dep — the crate
    pulls `wasmos-sql-types`, `wasmos-capability-authority`,
    `wasmos-audit`, `sqlite-component-core`, `duckdb`, `regex`,
    `log` (all non-wasmtime). Design predecessor: the same-day
    Phase 4.3 design note.

    Trait bridge landed as planned. `SqlService.extensions:
    Vec<Arc<ExtensionInstance>>` became
    `Vec<Arc<dyn SqlExtensionLifecycle>>`; `register_extension` and
    `with_extensions[_and_audit]` take `Arc<dyn ...>`.
    `impl wasmos_sql::SqlExtensionLifecycle for ExtensionInstance`
    landed in `src/sql_extensions/instance.rs` (all three methods
    delegate to the concrete inherent impls that already had the
    matching signature — zero body-of-work beyond the impl header).
    One production caller `src/bootstrap/mod.rs:1525` wraps the
    `Vec<ExtensionInstance>` in `Arc::new(_) as Arc<dyn _>` before
    calling the new signature — a 3-line change.

    Backward-compat: `wasmos-runtime`'s `src/sql.rs` is a re-export
    shim over `wasmos_sql::*` (same shape as the existing
    `src/procedures.rs` and `src/projections.rs` shims over
    `wasmos-sql-types`). Every existing
    `wasmos_runtime::sql::SqlService` import in the workspace keeps
    compiling untouched.

    Consumer migrations landed alongside:
      - `crates/wasmos-chronos-e2e/Cargo.toml`: dev-dep
        `wasmos-runtime = { path = "../.." }` → `wasmos-sql =
        { workspace = true }`. Test imports change:
        `use wasmos_runtime::sql::SqlService` → `use wasmos_sql::SqlService`.
      - `crates/wasmos-scheduler/Cargo.toml`: same dev-dep swap.
        Test imports change: `use wasmos_runtime::sql::SqlService`
        → `use wasmos_sql::SqlService`;
        `wasmos_runtime::projections::Value` →
        `wasmos_sql_types::Value` (Value lives at the sql-types
        crate root, not under `projections::`).
      - Neither consumer's production Cargo.toml changed; both
        wasmos-runtime deps were `[dev-dependencies]` only.

    `MIGRATION_EXCEPTIONS` (in
    `runtime/dep-check/src/policy.rs`) dropped four entries in
    this commit's cascade — the two directly migrated consumers
    plus two transitive tails uncovered by a companion scan fix:
      - `wasmos-chronos-e2e` — direct migration.
      - `wasmos-scheduler` — direct migration.
      - `wasmos-chronos` — cascade drain (see BFS fix below).
      - `wasmos-scheduler-compat` — cascade drain (same).

    Companion fix to `runtime/dep-check/src/lib.rs`:
    dep-boundary BFS is now dev-dep-aware. Pre-fix, every hop of
    the BFS used `Node.dependencies` (all-in-one, dev-deps
    included), which meant a consumer whose ONLY reach to
    wasmtime went through a dev-dep of a *transitively-reached*
    package was flagged as a wasmtime consumer even though
    `cargo build -p <that consumer>` never built wasmtime. Now
    the BFS uses `Node.deps` + `dep_kinds`, with a two-map split:
    the first hop out of the starting workspace member uses
    all-including-dev edges (`cargo test -p <member>` really
    does build that member's own dev-deps), every subsequent hop
    uses production-only edges. This matches build-time reality:
    `wasmos-chronos` had a production dep on
    `wasmos-capability-authority` whose ONLY wasmtime path was
    `-> [dev-dep] wasmos-runtime -> wasmtime` — the previous
    scan chased through that dev-dep, the new scan doesn't.
    `wasmos-scheduler-compat` drained for the same reason.
    Count: 12 → 8. All 22 dep-check tests still pass.
  - **Phase 4.3 (2026-08-27, design landed; execution as Phase
    4.3.a): `SqlService` extraction design.** Full design note at
    `docs/design/runtime-abstraction/phase-4-3-sql-service-extraction.md`.
    Two key findings: (1) `projections` + `procedures` are ALREADY
    extracted to `wasmos-sql-types` (the wasmos-runtime `projections.rs`
    + `procedures.rs` files are re-export shims added by earlier
    slice work); (2) the true blocker is `SqlService.extensions:
    Vec<Arc<ExtensionInstance>>` — `ExtensionInstance` holds
    `Mutex<wasmtime::Store<SqlHostServices>>` and `SqlHostServices`
    impls `ducklink_runtime::extension::ExtensionServices`, both
    real wasmtime consumers. **Decision:** trait-inject
    `ExtensionInstance` behind a new `SqlExtensionLifecycle` trait
    in the extracted `wasmos-sql` crate; concrete
    `ExtensionInstance` stays in `wasmos-runtime` alongside its
    wasmtime + ducklink deps and gets a
    `impl SqlExtensionLifecycle for ExtensionInstance` block.
    SqlService's `Vec<Arc<ExtensionInstance>>` becomes
    `Vec<Arc<dyn SqlExtensionLifecycle>>` — every existing
    `register_extension(concrete)` call site continues to work via
    the `Arc<T>: Arc<dyn Trait>` coercion. Scope for 4.3.a:
    ~2200 lines moved (7 files in `src/sql/`); no wasmtime
    references leave `wasmos-runtime`. Drain effect: 2 exceptions
    (`wasmos-chronos-e2e`, `wasmos-scheduler`) removed
    immediately; `wasmos-capability-authority` waits on Phase
    4.4 (`network_connect_grant.rs` disposition).
  - **Phase 4.2 (2026-08-27): transitive-consumer coupling
    inventory.** Companion audit to Phase 0 focused on the 7
    transitive consumers on `MIGRATION_EXCEPTIONS`. Per-consumer
    coupling shape recorded at
    `docs/design/runtime-abstraction/inventory-phase-4-transitive-consumers.md`.
    Key finding: **`wasmos_runtime::sql::SqlService` dominates** —
    3 of 7 transitive consumers pull `wasmos-runtime` only for
    SqlService (and its accompanying `projections::Value`). Only
    one consumer (`wasmos-daemon`) has a production `[dependencies]`
    entry on `wasmos-runtime`; five are dev-dep-only test fixtures,
    two are cascade tails. Report ranks extraction levers by drain
    impact: SqlService extraction → 2 immediate drains;
    SqlService + resolving `network_connect_grant.rs` → 5 drains
    (capability-authority + its 2 transitive tails); +audit-boot
    extraction → 6; +girder-runtime peer-repo migration → 7/7.
    Recommended Phase 4 execution order: 4.3 `wasmos-sql`
    extraction (biggest single lever, ~3000 lines) → 4.4
    network-connect test disposition → 4.5 audit-subsystem
    extraction → 4.6 girder-runtime migration. Zero code changes
    in this phase — the plan Phase 4.3+ executes.
  - **Phase 4.1 (2026-08-27): native-satisfier reclassification.**
    Two crates that had been listed as Phase 4 migration debt in
    `runtime/dep-check/src/policy.rs::MIGRATION_EXCEPTIONS` were
    reclassified as `ADAPTER_ALLOWLIST` entries under an expanded
    ADR §17 native-escape-hatch reading:
      - `wasmos-artifact-service-host` — native wasmtime satisfier
        for `host:artifact-service@0.2.0` (ADR-0028). Uses
        `wasmtime::component::bindgen!` to generate host trait
        impls that register on a `wasmtime::component::Linker<T>`
        at install time. Migrating it off wasmtime would mean
        ceasing to satisfy the WIT interface through wasmtime's
        host-trait machinery.
      - `host-wamr` — same shape for `host:wamr/runtime@0.1.0`.
    A consumer wanting the same host interface *through* the
    abstraction registers it via `HostImports` + `HostCall`
    (Phase 4-unblocker); both paths coexist. The
    ADAPTER_ALLOWLIST module docs grew a third bullet
    ("native wasmtime satisfier") to codify the pattern so
    future WIT-bindgen-based host satisfiers land there directly
    rather than getting flagged as migration debt. This makes
    `MIGRATION_EXCEPTIONS` accurately trend to zero — a native
    satisfier that can never migrate would otherwise stall the
    drain metric forever. `MIGRATION_EXCEPTIONS` count: 14 → 12.
    ADAPTER_ALLOWLIST count: 5 → 7. dep-check test still passes
    22/22. First move of Phase 4.
- **Phase 7** — Differential testing across LTS + edge.

## Consequences

**Positive:**

- Wasmtime major upgrades change one adapter, not six repos.
- LTS + edge channels shipping in parallel let production stay
  conservative while development validates the next major.
- Application manifests declare `wasmos-runtime-api: >=1` +
  capabilities, never `wasmtime = "..."`.
- Security patches on the underlying wasmtime version ship without
  requiring rebuilds above the adapter.
- Cache invalidation follows the runtime; application artefacts do
  not need rebuild on wasmtime patch bumps.
- Future runtime implementations (WAMR, browser, native-JS) become
  additional adapters rather than parallel forks of the ecosystem.

**Negative / costs:**

- Non-trivial one-time cost: seven implementation phases across the
  wasmos + peer-repo ecosystem.
- Every wasmtime feature wasmos wants to expose must be modelled
  through the runtime API — the API surface must grow deliberately.
- CI enforcement adds two new gates that will initially block a lot
  of pre-existing code (Phase 5 explicitly plans a temporary
  exception list).
- Two adapters double the maintenance cost inside the runtime layer;
  scoped by keeping consumers uniform above it.

**Accepted trade-offs:**

- The runtime API is deliberately smaller than wasmtime's — some
  wasmtime capabilities will not be surfaced. Consumers needing them
  either request an API extension or drop to
  `wasmos-runtime-wasmtime-native` explicitly, accepting the coupling.
- Standard distributions ship one runtime, not both — differential
  testing is a CI concern, not a runtime-selection concern for
  end users.

## Success criterion

The design is validated not by wasmtime 48 working (that's just
Phase 2) but by what happens on the *next* wasmtime major release:

```text
wasmtime 49 ships
        |
        v
wasmos-runtime-wasmtime-edge adapter breaks
        |
        v
adapter is updated; conformance passes
        |
        v
wasmos-runtime-wasmtime-v49 promoted to edge; LTS unchanged
        |
        v
zero source changes in wasmos-runtime, cognition, continuity,
FijiVM, girder, bonfire, CEE, VTK, tooling
```

If a subsequent major upgrade instead requires source changes above
the adapter, the abstraction is leaking and Phase 5 enforcement was
premature.

## Open questions

- **Async story timing.** WASI Preview 3 is still evolving; the async
  execution surface (section 18) may need a second revision once P3
  stabilises. The v48 adapter should not build in P3 assumptions
  until the edge adapter has real experience.
- **Native escape hatch scope.** How large `wasmos-runtime-wasmtime-native`
  is allowed to grow needs a separate governance decision — too small
  forces consumers to fight the API, too large defeats the isolation
  purpose.
- **Cache format stability across adapter versions.** Whether the
  runtime-private cache directory layout is a stable ABI across
  wasmos releases or an implementation detail that each release may
  reshape needs a call once the first real cache is implemented.
