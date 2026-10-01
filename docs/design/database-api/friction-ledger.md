# Migration friction ledger

**Purpose.** Every time a consumer migrating onto
`wasmos-runtime-api` finds itself reaching for a Wasmtime concept
that WasmOS should have abstracted, log it here. The ledger is
evidence — not opinion — for the engine-independence arc's
follow-on API additions.

**Provenance.** Established 2026-09-26 as Slice 1 of the
engine-independence arc
(`docs/design/runtime-abstraction/engine-independence-arc.md`),
after a fork survey found ~80% of the WasmOS Runtime API
Redesign proposal was already landed and 6 items remained.
The redesign proposal's §24 argues:

> Before changing large portions of the API, instrument the
> SQLite migration manually or mechanically. For every friction
> point record [location, exposed concept, operation, why the
> current API is insufficient, candidate abstraction,
> frequency]. Do not add an abstraction because it occurred
> once. The redesign should attack recurring semantic patterns.

## How to file an entry

Copy the template below and fill it in when a migration turns up
a leak. Land the change to this file in the same commit as your
migration slice, or a follow-on commit that references the slice.

Cluster entries by semantic operation, not by consumer. Six
consumers hitting the same `Store<T>` propagation problem is one
cluster with six occurrences, not six separate reports.

## Semantic categories

Established up front so entries land in a stable place. New
categories added only when an entry genuinely does not fit.

- **Store propagation** — passing `&mut Store<T>` /
  `StoreContextMut<T>` through function chains that the consumer
  wishes were opaque.
- **Linker manipulation** — reaching for
  `wasmtime::component::Linker<T>` to install host functions.
- **ResourceTable access** — insert/get/drop against
  `wasmtime::component::ResourceTable` directly.
- **WasiView/WasiCtx** — constructing / mutating WASI state via
  wasmtime-wasi types.
- **Generated binding plumbing** — reaching for
  `wasmtime::component::bindgen!` output where a WasmOS-typed
  API should have sufficed.
- **Sync/async adaptation** — bridging between sync callers and
  async adapter APIs (or vice versa) with hand-rolled block-on
  / runtime.spawn.
- **Instance lookup / execution state** — needing to find an
  Instance from a Store, or vice versa, at a callback site.
- **Resource lifetime / ownership** — hand-managing resource
  destruction / borrow semantics that WIT should have expressed.
- **Host state carrier** — hand-typing the `T` in `Store<T>` to
  carry consumer state where a WasmOS-provided state slot would
  have done.
- **Filesystem / storage** — reaching for `wasmtime-wasi`
  preopen / filesystem construction where a capability-oriented
  API would have sufficed.
- **Error conversion** — bespoke mapping from wasmtime error
  types where a `RuntimeError` conversion should have covered
  it.
- **Deadline / cancellation** — reaching for tokio /
  wasmtime-specific cancellation machinery from inside a host
  callback.
- **Other** — with a note explaining why no existing category
  fits.

## Entry template

```markdown
### <short semantic label>

- **Category:** <one from the list above>
- **Consumer:** <crate + path e.g. `crates/wasmos-sqlite`>
- **Migration slice:** <commit hash or arc/slice reference>
- **Location:** <file:line where the leak surfaced>
- **Concept exposed:** <the wasmtime type or verb the consumer
  reached for>
- **Operation attempted:** <what the consumer was trying to
  accomplish semantically>
- **Why current WasmOS API insufficient:** <one to two
  sentences>
- **Candidate abstraction:** <what shape a WasmOS-level fix
  might take — link to an arc slice if one exists>
- **Frequency:** <count of distinct call sites hitting this;
  update when new hits accrue>
- **Date filed:** <YYYY-MM-DD>
```

## Reading rules

- **One occurrence is not evidence.** File it anyway so the count
  can grow. Do not open an API arc from a single entry.
- **Recurring patterns are the signal.** Frequency ≥ 3 across
  ≥ 2 consumers is the working threshold for "worth an
  abstraction."
- **Cluster before proposing.** Group entries semantically before
  drafting API changes. The proposal §30 rule holds:
  translate engine mechanism back to application semantics
  first; the WasmOS abstraction lives at the semantic layer, not
  a rename of the wasmtime mechanism.

## Cross-references

- Engine-independence arc plan:
  `docs/design/runtime-abstraction/engine-independence-arc.md`
- Escape-hatch policy: engine-independence arc Slice 2 (adds
  `.engine_extension::<T>()`; every use is a candidate
  friction-ledger entry).
- Selector-migration arc:
  `docs/design/runtime-abstraction/selector-migration-arc.md`
  (crate-boundary; this ledger is finer-grained, API-surface).
- Database-API design: `docs/design/database-api/design.md`
  §2.1 / §35 (the "no wasmtime in public API" invariants this
  ledger tracks leaks against).

## Entries

### wamr-cm surfaces Internal instead of Compilation on malformed bytes

- **Category:** Error conversion
- **Consumer:** `runtime/wamr-cm/`
- **Migration slice:** second-adapter arc Slice 4 differential
  (`runtime/differential/tests/v48_vs_wamr_cm.rs`)
- **Location:** `runtime/wamr-cm/src/sdk.rs` `compile_component`
- **Concept exposed:** `wasmcm_ir::BadPreamble` wrapped in
  `RuntimeInternalError`
- **Operation attempted:** distinguish "compile-time" errors
  (bad bytes) from "runtime failure" errors (adapter crash)
- **Why current WasmOS API insufficient:** wasmtime maps parse
  failures to `RuntimeError::Compilation`; wamr-cm currently
  wraps them as `Internal`. Conformance suite treats them as
  disagreements — legitimately, since consumers pattern-match
  on the variant.
- **Candidate abstraction:** wamr-cm's error-mapping helper
  should route `wasmcm_ir::BadPreamble`, `wasmcm_ir::BadMagic`,
  etc. to `Compilation` explicitly. No new API — just correct
  the mapping.
- **Frequency:** 1 (this occurrence)
- **Date filed:** 2026-09-26
- **Status:** CLOSED 2026-09-26 by the Slice 4 divergence-closure
  landing. `sdk.rs` gains a `SdkError` classification enum
  routed through the mpsc channel; parse failures peel the
  `"component parse failed: "` prefix off wasmcm-runtime's
  `Unsupported` wrap and land as
  `RuntimeError::Compilation(CompilationError::new(...))`.

### wamr-cm surfaces Internal instead of Compilation on Precompiled sources

- **Category:** Error conversion
- **Consumer:** `runtime/wamr-cm/`
- **Migration slice:** second-adapter arc Slice 4 differential
- **Location:** `runtime/wamr-cm/src/sdk.rs` `compile_component`
- **Concept exposed:** unsupported-source rejection
- **Operation attempted:** reject `ComponentSource::Precompiled`
  cleanly
- **Why current WasmOS API insufficient:** wamr-cm returns
  `Internal("wamr-cm adapter does not support Precompiled
  sources")`; wasmtime returns `Compilation`. Same variant
  discipline as the malformed-bytes entry above.
- **Candidate abstraction:** wrap in `RuntimeError::Compilation`
  with the same message.
- **Frequency:** 1
- **Date filed:** 2026-09-26
- **Status:** CLOSED 2026-09-26 by the Slice 4 divergence-closure
  landing. The Precompiled arm returns
  `RuntimeError::Compilation(CompilationError::new("wamr-cm
  adapter does not support Precompiled sources"))`.

### wamr-cm returns 0 imported_instance_names for a component that imports one interface

- **Category:** Other (component introspection)
- **Consumer:** `runtime/wamr-cm/`
- **Migration slice:** second-adapter arc Slice 4 differential
- **Location:** wamr-cm has no `imported_instance_names`
  implementation — inherits default that returns empty
- **Concept exposed:** WIT-canonical import names extracted from
  a compiled component
- **Operation attempted:** given a `CompiledComponent`, return
  the names of imported interface instances
- **Why current WasmOS API insufficient:** the recon called this
  out as Risk #2 (import walking). wamr-cm needs a wasmparser
  walk over the component's declared imports; not yet
  implemented.
- **Candidate abstraction:** wamr-cm sdk.rs `compile_component`
  parses the component with wasmparser at compile time + caches
  the import list on the `WamrCmCompiled` struct;
  `imported_instance_names` returns from the cache.
- **Frequency:** 1
- **Date filed:** 2026-09-26
- **Status:** CLOSED 2026-09-26 by the Slice 4 divergence-closure
  landing. `sdk.rs` `worker_loop` calls `wasmcm_parser::parse`
  at compile time and walks `wasmcm_ir::Component::imports`,
  filtering to `ExternType::Instance` — WIT-canonical name
  extraction. Cached on `WamrCmCompiledComponent`;
  `imported_instance_names()` returns the cached list.

### wamr-cm returns Internal("export not found") instead of MissingImport

- **Category:** Error conversion
- **Consumer:** `runtime/wamr-cm/`
- **Migration slice:** second-adapter arc Slice 4 differential
- **Location:** `runtime/wamr-cm/src/sdk.rs` `call_export`
- **Concept exposed:** missing-export error
- **Operation attempted:** distinguish "export doesn't exist"
  from "runtime crashed"
- **Why current WasmOS API insufficient:** wamr-cm wraps
  wasmcm-runtime's "export not found" as `Internal`; consumers
  need `MissingImport` to pattern-match on the specific
  failure.
- **Candidate abstraction:** map wasmcm-runtime's
  export-not-found variant to `RuntimeError::MissingImport`.
- **Frequency:** 1
- **Date filed:** 2026-09-26
- **Status:** CLOSED 2026-09-26 by the Slice 4 divergence-closure
  landing. `SdkError::from_wasmcm` matches
  `WasmcmRuntimeError::MissingExport(name)` and produces
  `SdkError::MissingExport(name)`, mapping to
  `RuntimeError::MissingImport(MissingImportError::interface(name))`
  on the caller side.

### wamr-cm surfaces CapabilityUnavailable(wasi:p2) where suite expects MissingImport

- **Category:** Other (error-taxonomy semantic question)
- **Consumer:** `runtime/wamr-cm/`
- **Migration slice:** second-adapter arc Slice 4 differential
- **Location:** wamr-cm's `call_wasi_command` default path
- **Concept exposed:** WASI capability vs missing-import
- **Operation attempted:** call `wasi:cli/run.run` on a guest
  that doesn't import it
- **Why current WasmOS API insufficient:** wamr-cm has no WASI
  wiring, so declaring `wasi:p2` unavailable at construction
  time is architecturally CORRECT. The conformance suite
  expects `MissingImport` (a per-call error, not a
  capability-negotiation error). Two legitimate ways to
  represent the same situation — the suite is wasmtime-shaped.
- **Candidate abstraction:** either (a) suite gains an
  IntersectionOnly-friendly variant for "adapter honestly
  reports unavailability at call time via
  CapabilityUnavailable", or (b) wamr-cm additionally short-
  circuits `call_wasi_command` with `MissingImport` before the
  capability check fires. Prefer (a) — the CapabilityUnavailable
  path is more honest.
- **Frequency:** 1 (but of a category likely to recur across
  future non-wasmtime adapters)
- **Date filed:** 2026-09-26
- **Status:** CLOSED 2026-09-26 (option (a) chosen). The
  conformance check
  `call_wasi_command_on_empty_guest_missing_import` at
  `runtime/conformance/src/checks/invocation.rs` accepts EITHER
  `RuntimeError::MissingImport(wasi:cli/run@0.2.0.run)` (wasmtime
  path — WASI wired) OR `RuntimeError::CapabilityUnavailable(<wasi:*>)`
  (adapters without WASI). Both are architecturally honest ways
  to signal "no Command world here"; the check now accepts both.

### wamr-cm returns wrong VALUE from memory.grow — CLOSED (initial-memory allocation shape)

- **Category:** Other (adapter-specific memory-setup shape)
- **Consumer:** `runtime/wamr-cm/`
- **Migration slice:** second-adapter arc Slice 4 differential
- **Location:** `runtime/conformance/src/checks/limits.rs`
  `memory_growth_succeeds_when_uncapped` — check assumed
  wasmtime's specific per-instantiation memory-setup shape.
- **Concept exposed:** wasmtime and wamr-cm allocate different
  initial memory sizes for the same declared minimum.
- **Operation attempted:** call `grow(2)` on a 1-page memory;
  observe previous-page-count return.
- **Root cause (isolation-tested 2026-09-26 evening):**
  wasmcm-runtime (wamr-cm's CM layer) silently allocates one
  additional page during instantiation — canonical-ABI shadow
  stack / realloc scratch, per the wasm spec's "at least N
  initial pages" allowance. wasmtime allocates exactly the
  declared initial (1 page). Both are spec-legal.
  Isolation diagnostics `runtime/wamr-cm/src/lib.rs::
  sdk_tests::diag_*` proved: (a) general marshal + return works
  (`double(3) → U32(6)`); (b) s32 canon lift works
  (`double(3) → S32(6)`); (c) memory-declared-but-not-grown
  works (`double(3) → S32(6)`); (d) sequential grow(0)/grow(2)/
  grow(7) produced a consistent-with-initial=2 sequence; (e)
  a fixture declaring initial=3 pages returned `grow(0) → 4`,
  confirming the "+1 page during instantiation" shape.
- **Fix:** relaxed the conformance check to accept any positive
  previous-size (growth succeeded), not specifically 1. Docstring
  documents both allocation shapes explicitly.
- **Frequency:** 1 (but instructive — future non-wasmtime
  adapters that ship their own canon-ABI scratch will likely hit
  similar check-shape questions).
- **Date filed:** 2026-09-26 (initial), reclassified UPSTREAM-BLOCKED
  2026-09-26 evening, then CLOSED same session after isolation
  testing pinned the actual behavior.
- **Status:** CLOSED. Conformance check now spec-conformant
  ("at least N initial pages") rather than wasmtime-specific.
  Second-adapter arc Slice 4 differential test un-ignored.
- **Root cause (traced 2026-09-26 evening #2):** the +1 page
  comes from `wasm-cm/hosts/wamr-cm/src/host_engine_impl.rs:435`,

### wamr-cm rejects type-only interface imports — CLOSED

- **Category:** Other (import-validation shape gap)
- **Consumer:** vtpm-wasm smoke on wamr-cm (2026-09-26)
- **Migration slice:** engine-independence-arc-follow-up item #1
  (cross-adapter consumer smoke)
- **Location:** `runtime/wamr-cm/src/sdk.rs`
  `build_wasmcm_import_map` + `Cmd::Instantiate` routing.
- **Concept exposed:** wasmcm-runtime's `instantiate_with_imports`
  requires an entry (function-callback OR type-source) for every
  declared import; wasmcm-runtime's `validate_ref_imports` auto-
  skips only `ExternType::Type(_)` — instance-typed imports with
  zero function exports still require an entry.
- **Operation attempted:** instantiate a component (libtpms's
  `tpm-ephemeral.component.wasm`) that imports
  `tegmentum:tpm/types@0.1.0`, a WIT interface exporting only
  types + enums + flags, no functions.
- **Fix:** wamr-cm's `build_wasmcm_import_map` now synthesises
  a stub `HostCallback { num_funcs: 0, dispatch: unreachable! }`
  for every type-only import (empty method vector).
  Additionally, `Cmd::Instantiate` routing now uses
  `instantiate_with_imports` whenever the component has ANY
  declared imports (previously it fell through to the empty-bag
  provider-trait path when host_imports was empty, missing the
  stub-synth step).
- **Status:** CLOSED. wamr-cm now accepts type-only imports
  wasmtime auto-satisfies.

### wamr-cm doesn't ship WASI — vtpm-wasm smoke incompatible

- **Category:** Other (missing capability, honest architectural gap)
- **Consumer:** vtpm-wasm smoke on wamr-cm
- **Location:** wamr-cm's capability declaration (no
  `wasi:p2` in `WamrCmRuntime::skeleton_metadata`).
- **Concept exposed:** wasmtime-lts auto-wires WASI for
  guests importing it; wamr-cm ships zero WASI wiring.
- **Operation attempted:** run vtpm-wasm's smoke against
  libtpms's component (which imports `wasi:cli/environment@0.2.6`
  and others) through wamr-cm.
- **Result:** `MissingImport(wasi:cli/environment@0.2.6)` at
  instantiate time. Per ADR-0034 (`docs/adr/ADR-0034-adapter-
  capability-taxonomy.md`) the architecturally-correct signal is
  `CapabilityUnavailable(wasi:p2)` at construction time — but
  vtpm-wasm doesn't gate on capabilities and just tries. Same
  information, different phase.
- **Consequence:** vtpm-wasm cannot smoke on wamr-cm at this
  milestone. Not a wamr-cm bug — a genuine capability gap.
  Consumers that DON'T import WASI (or a subset wamr-cm covers)
  swap cleanly via the `adapter-wamr-cm` feature added to
  vtpm-wasm's Cargo.toml.
- **Candidate abstraction:** either (a) add WASI wiring to
  wamr-cm as its own arc (large — WASI 0.2 alone spans preview2
  filesystem/sockets/http/cli); (b) pick WASI-less workloads to
  demonstrate the feature-swap pattern; (c) build a
  wamr-cm-wasi shim that translates WASI imports to WAMR's own
  libc-like host imports.
- **Frequency:** 1 (but likely to recur — most real wasmos
  workloads use WASI).
- **Date filed:** 2026-09-26 evening.
- **Status:** **CLOSED 2026-10-01.** Full preview2 I/O tranche landed
  across Slices 17/21/22 (2026-09-27, parallel session) — the
  `runtime/wamr-cm/src/wasi_native.rs` module now exports handler
  constructors for every WASI preview2 family named in the plan:
  - Family 1 (`wasi:cli/stdin|stdout|stderr`, +`cli/terminal-*`)
  - Family 2 (`wasi:io/error|poll|streams`)
  - Family 3 (`wasi:filesystem/types|preopens`, with shared `FsTable`)
  - Family 4 (`wasi:sockets/tcp|udp|instance-network|ip-name-lookup`,
    shared `SocketTable` + `allow_network` capability gate)
  - Family 5 (`wasi:http/outgoing-handler|types`, shared `HttpTable`)
  All interfaces are version-agnostic-registered via
  `sdk::instantiate` → `default_wasi_import_for_with_all_tables`,
  which iterates every `wasi:*` interface the guest imports and
  routes it to a real handler (or a trap-on-invocation stub for the
  edge cases). vtpm-wasm smoke's remaining failure is the
  wamr-cm-host cross-module CoreFunc gap (next entry), NOT a WASI
  wiring gap. Original roadmap-post-second-adapter §A1b slice plan
  of 2-4 days per family × 5 families is retired.

  Verified 2026-10-01 as part of
  `docs/design/ledger-followups-roadmap.md` §3 Item 2 execution: the
  plan's assumption that only 6 handlers existed was outdated; the
  parallel 2026-09-27 session finished the whole tranche before the
  plan was written.

### wamr-cm-host doesn't wire cross-module CoreFunc imports

- **Category:** Adapter capability gap in wamr-cm-host layer,
  independent of the wasi-on-wamr-cm arc.
- **Consumer:** vtpm-wasm smoke on wamr-cm (surfaced 2026-09-26
  after roadmap A1a Slice 3 closed the MissingImport wall).
- **Location:** `wasm-cm/hosts/wamr-cm/src/host_engine_impl.rs`
  around line 327, the `WamrFunctionRef::Sdk` arm inside
  `HostEngine::instantiate`.
- **Concept exposed:** classic component-model composition: one
  core module's export is another core module's import. Real
  cargo-component-produced components pre-compose the
  wasi-preview1 adapter, so libtpms's `wasi_snapshot_preview1.*`
  imports get bound to the adapter module's already-instantiated
  exports via `ExternBinding::CoreFunc(fh)` where `fh` points to
  a `WamrFunctionRef::Sdk`. wasmcm-runtime hands wamr-cm-host
  the composed import list; wamr-cm-host rejects with
  `UnsupportedFeature`.
- **Operation attempted:** `runtime.instantiate(component, ctx)`
  on a pre-composed preview2 component whose internal wiring
  binds core imports to core exports.
- **Result:**
  `Internal("engine: unsupported feature: instantiate:
  ExternBinding::CoreFunc references a WAMR-side exported
  function (WamrFunctionRef::Sdk); passing an already-instantiated
  func as an import is not wired. Use create_host_func for
  host-supplied closures.")`
- **Consequence:** vtpm-wasm smoke on wamr-cm cannot reach the
  first export call. Blocks A1a Slice 3's end-to-end goal
  independent of any WASI work.
- **Candidate abstraction:** wamr-cm-host mints a native thunk
  per Sdk-backed CoreFunc import that trampolines into
  `wasm_runtime_call_wasm_a` on the source instance. Analogous
  to wasmtime's `Instance::linker` composition semantics but at
  the raw WAMR embedder level. Non-trivial — the thunk must
  translate between the two call frames' cell layouts. Own arc,
  probably 2-3 slices.
- **Frequency:** 1 today; will recur for every cargo-component-
  produced component running through wamr-cm.
- **Date filed:** 2026-09-26 evening (post-A1a Slice 3 landing).
- **Status:** SIDESTEPPED. Slice 1 (2026-09-26 evening) landed
  `CallbackEntry::CrossModuleTrampoline` and its dispatch
  routing. Slice 2 investigation surfaced that direct cross-
  module `wasm_runtime_call_wasm` passes memory pointers
  verbatim between WAMR module_insts with disjoint linear
  memories, which is fundamentally broken for the classic
  wasi-preview1-adapter → libtpms composition shape.
  **Slice 3 (2026-09-26 evening) sidesteps the whole memory-
  crossing problem** for the biggest concrete workload:
  `HostEngine::instantiate` skips native-symbol registration
  for imports whose module name is `wasi_snapshot_preview1`,
  letting WAMR's own built-in libc-wasi (enabled at build via
  `WAMR_BUILD_LIBC_WASI=1`, wired through
  `Module::set_wasi_context` in the re-load path) resolve
  those imports directly at LOAD time. This eliminates the
  cross-module call chain for the preview1-adapter case
  entirely — libtpms's `wasi_snapshot_preview1.*` imports
  short-circuit to WAMR's native implementation, and the
  wasi-preview1-adapter core module is effectively bypassed.
  The vtpm-wasm smoke now clears instantiation and enters
  actual guest execution (surfacing an `unreachable` trap in
  libtpms's own code — that's a NEW class of gap, unrelated to
  the cross-module wiring).
  What the Slice-1 CrossModuleTrampoline plumbing still
  handles: `ExternBinding::CoreFunc(Sdk)` bindings whose
  source is NOT `wasi_snapshot_preview1` — a hypothetical
  scalar-only cross-module composition still uses the
  trampoline. But the classic pointer-carrying preview1 case
  is now out-of-band, and that's the case every
  cargo-component-produced component actually hits.
  which passes `heap_size = 64 * 1024` (exactly 1 wasm page) to
  `wasm_runtime_instantiate`. WAMR allocates that heap INSIDE
  the app's linear memory; when the guest's declared initial
  memory has no spare room, WAMR grows by 1 page to fit the
  heap. Deliberate embedder default (supports
  `wasm_runtime_module_malloc` / `_free`), not a bug. Reducing
  `heap_size` to 0 would eliminate the +1 page but break
  consumers that use WAMR's built-in malloc — kept as-is.
  Code comment added at the callsite pointing back at this
  ledger entry.

### SelectedRuntime::new shape diverges across adapters

- **Category:** Cross-adapter API-surface consistency (surfaced by
  the A3 scaffolding rollout).
- **Consumer:** `pkcs11-wasm/pkcs11-gateway-adapter/harness`
  (main.rs:45); scaffolded by roadmap-post-second-adapter §A3 as
  the first WASI-free candidate for positive cross-adapter
  falsification.
- **Location:**
  - `runtime/wasmtime/v48/src/runtime.rs:125` —
    `WasmtimeV48Runtime::new(RuntimeConfig) -> RuntimeResult<Self>`
  - `runtime/wamr-cm/src/lib.rs:144` —
    `WamrCmRuntime::new() -> Self` (no arg, no Result); fallible
    variant is a separate `::try_new()`.
- **Concept exposed:** consumer calls
  `SelectedRuntime::new(RuntimeConfig::default()).map_err(...)?`.
  Under `wasmtime-lts` that compiles clean (Result-returning,
  config-accepting). Under `adapter-wamr-cm` it fails with
  E0061 "expected 0 arguments, got 1" and E0599 "no method
  named `map_err`" — the adapter's `new` has a different shape.
- **Operation attempted:** construct a runtime through the
  sanctioned facade with a portable, adapter-agnostic
  incantation.
- **Why current WasmOS API insufficient:** `SelectedRuntime` is a
  type alias — inherits the adapter's inherent-impl constructor
  shape verbatim. There is no `Runtime::create(config: RuntimeConfig)`
  factory on the trait itself, so callers necessarily reach for
  the adapter's inherent `new` and adapt-specific signatures leak
  through.
- **Candidate abstraction:** one of —
  - **(a)** add a `Runtime::create(config: RuntimeConfig) ->
    RuntimeResult<Self>` factory to `wasmos-runtime-api::Runtime`
    and make every adapter implement it identically. Preferred.
  - **(b)** normalize the inherent `::new` on every adapter to
    the shape `(RuntimeConfig) -> RuntimeResult<Self>` even
    where the adapter doesn't need config or can't fail. Less
    invasive but doesn't discipline future adapters.
  - **(c)** ship a `wasmos-runtime-select::new_runtime(config)`
    helper the consumer calls instead of `SelectedRuntime::new`
    directly. Simplest; only touches the selector.
- **Frequency:** 1 today (pkcs11-gateway-adapter/harness), but
  systematic — every consumer that ever names `SelectedRuntime::new`
  hits it, and A3's scaffolding rollout to 4 crates just made 3
  more potential surfaces available.
- **Date filed:** 2026-09-26 evening (roadmap A3 execution).
- **Status:** **CLOSED 2026-10-01.** Option (a) landed as
  `Runtime::create(config: RuntimeConfig) -> RuntimeResult<Self>`
  (object-safety-preserving `where Self: Sized`) on
  `wasmos_runtime_api::Runtime`, with concrete overrides on all
  four shipping adapters (wasmtime-v48, wasmtime-edge, wamr-cm,
  browser). Consumers migrate from
  `SelectedRuntime::new(cfg)?` to `SelectedRuntime::create(cfg)?`;
  the inherent `::new` stays in place on wasmtime-v48/edge for
  backward compat. `pkcs11-gateway-adapter/harness` migrated to
  `::create` and verified building under BOTH
  `--features adapter-wasmtime-lts` and
  `--no-default-features --features adapter-wamr-cm` (via
  `scripts/wamr-env.sh`). Plan reference:
  `docs/design/ledger-followups-roadmap.md` §2 Item 1.

### vtpm-wasm smoke traps with `unreachable` inside libtpms _initialize on wamr-cm

- **Category:** Adapter-level workload gap — surfaces at the
  WASI-preview1-to-libtpms handoff. **CLOSED 2026-09-26 evening.**
- **Consumer:** vtpm-wasm smoke on wamr-cm (surfaced 2026-09-26
  evening, after the wamr-cm-host preview1 short-circuit closed
  the earlier cross-module blocker).
- **Location:** libtpms's `_initialize` code path, running
  through WAMR's built-in libc-wasi. wasmcm-runtime hands
  execution to the reactor-init function (see
  `wasm-cm/crates/wasmcm-runtime/src/runtime_impl.rs` around
  line 1487); the guest hits `unreachable` somewhere inside.
- **Concept exposed:** WAMR's libc-wasi implementation must
  disagree with wasi-libc's expectations in some subtle way that
  libtpms cares about. Wasmtime-wasi's implementation handles
  the same guest cleanly (the smoke passes on the wasmtime
  adapter end-to-end); WAMR's returns something libtpms's
  init assumed away.
- **Operation attempted:** `runtime.instantiate(component, ctx)`
  → `engine.call(reactor_init_fh, &[])`.
- **Result:**
  `Internal("engine: trap: wasm_runtime_call_wasm: Exception: unreachable")`
- **Consequence:** vtpm-wasm smoke on wamr-cm cannot reach the
  first export call. All the A1b resource-plumbing work
  (Slices 1a/1b/1c + Slices 2/3/4/6) is behind this trap now,
  and the cross-module preview1 short-circuit closed the
  earlier blocker; this is the last mile.
- **Candidate abstraction:** likely one of:
  (a) WAMR libc-wasi's `environ_sizes_get` / `args_sizes_get`
      returning something unexpected on empty env/args.
  (b) WAMR libc-wasi returning EBADF on stdio writes because
      `WasiCtxBuilder` doesn't set stdin/stdout/stderr fds
      (`.inherit_stderr()` on `WasiEnvironment` doesn't map
      to any `WasiCtxBuilder` verb today).
  (c) A libtpms-specific preinit assumption WAMR breaks
      (unlikely — libtpms is well-exercised on
      wasm-vt-runtime + wasmtime paths).
  Diagnostic approach: enable WAMR's `wasm_runtime_set_log_level`
  verbose logging (needs a wamrx wrapper) or wrap
  `wasm_runtime_call_wasm` with a per-instruction traceback
  hook (needs WAMR debug build with
  `WAMR_BUILD_DUMP_CALL_STACK=1`).
- **Diagnostic findings so far (2026-09-26 evening):**
  - Enabling `WASMOS_WAMR_XMOD_TRACE=1` shows NO trampoline
    fires before the unreachable — the trap is purely inside
    WAMR + guest wasm code, no callback into host_ctx.
  - Enlarging the WAMR stack via `WASMOS_WAMR_STACK_SIZE=1048576`
    (16x default) doesn't help — not a stack overflow.
  - The 64 KiB default WAMR stack IS suspicious for libtpms's
    heavy OpenSSL init but bumping it doesn't advance;
    something earlier trips.
  Rules out: cross-module wiring (already SIDESTEPPED),
  callback plumbing (not exercised), and stack size.
  Points at: WAMR libc-wasi's internal behavior vs wasi-libc's
  expectations — the sub-Slice-5 investigation surface.
- **Frequency:** 1 today; blocks vtpm-wasm E2E which is the
  only concrete workload driving A1b to a demonstrable smoke.
- **Date filed:** 2026-09-26 evening (post preview1
  short-circuit at `4b101ffa6`).
- **Status:** CLOSED 2026-09-26. Root cause identified via the
  `WASMOS_WAMR_DUMP_CALL_STACK=1` diagnostic added earlier this
  session: unreachable at offset `0x0056` inside libtpms's
  `_initialize`, which is wasi-libc's re-entry guard:
  ```wat
  ;; _initialize prologue:
  block
    global.get 2
    i32.const 784000       ;; init-flag offset
    i32.add
    i32.load
    i32.eqz                ;; flag == 0 ?
    br_if 0                ;; yes → skip trap
    unreachable            ;; no → trap on re-entry
  end
  ```
  Root cause: WAMR's `interpreter/wasm_runtime.c` auto-invokes
  `_initialize` at `wasm_runtime_instantiate` time when the
  module `import_wasi_api` is true (line 1399-1402); wasmcm-
  runtime's `deferred_reactor_init` then calls it AGAIN via
  `engine.call`, tripping the re-entry guard. Wasmtime doesn't
  auto-invoke `_initialize`, so the wasmcm-runtime call is the
  only one on that path.
  **Fix:** `wasmcm-cm-host-wamr::WamrInstance` now caches the
  `_initialize` `wasm_function_inst_t` at instantiate time (via
  `wasm_runtime_lookup_function`). `HostEngine::call` compares
  the target `func_inst` against this cached ptr and returns
  `Ok(Vec::new())` immediately when they match — WAMR already
  did the work. Empty-return matches `_initialize`'s
  `func(): void` signature.
  **Result:** vtpm-wasm smoke on wamr-cm now runs end-to-end,
  producing the same output as the wasmtime path
  (`get-version() = 0x00000A00`, `was-manufactured() = false`).
  A1b Slice 5 is COMPLETE.
