# Phase 6.11 recon — WAMR adapter

**Status:** recon complete on wasmos side 2026-08-30. Both
wasmos-side follow-ups the recon flagged (the "sync adapter
behind async trait" section in `ADAPTER_GUIDE.md`, and the
generalisation of the pub-API scanner in `runtime/dep-check/`)
have LANDED — a WAMR MVP requires zero further wasmos-side
changes. **Sessions 1 + 2 + 3 + 4 + 5 of the MVP execution
have LANDED** as the `runtime/wamr/` crate + differential
extension (2026-08-30):
* Session 1 — skeleton (`WamrRuntime` + `CapabilityUnavailable`
  from every gated method); see "Session 1: skeleton crate —
  LANDED" below.
* Session 2 — real wamrx wiring behind the `wamr-sdk` feature
  flag for `compile_module` + `instantiate_module` +
  `call_function` end-to-end; see "Session 2: real wamrx
  wiring — LANDED" below.
* Session 3 — `CoreImports` wiring via `wamrx::Linker::
  define_func` + wasmparser signature discovery +
  `Handle::block_on` async-to-sync bridge; see "Session 3:
  `CoreImports` binding — LANDED" below.
* Session 4 — `create_shared_memory` + `SharedMemory::read`
  / `write` via a bootstrap-module pattern + wamrx's safe
  `Instance::get_memory` API. NO unsafe, NO wamrx-sys FFI
  dep — the recon's Session-4 blocker analysis was wrong,
  which execution surfaced. See "Session 4: shared memory
  — LANDED" below.
* Session 5 — differential-testing extended with
  `DiffMode::IntersectionOnly` + `tests/v48_vs_wamr.rs`
  cross-runtime integration test; surfaced + fixed 5 real
  conformance-suite and adapter bugs (universality
  assumptions that failed for a partial-capability
  adapter; missing CM gates on component-compiling checks;
  a WAMR error-taxonomy mismatch). See "Session 5:
  differential extended for cross-runtime — LANDED" below.

Execution surfaced four real corrections to the recon
(documented in the section for each session): the SDK
crate name (Session 2), the Gap 2 `!Send` threading
assumption (Session 2), WAMR's load-time (not instantiate-
time) import resolution (Session 3), and the Session-4
"blocked on wamrx API surface" analysis itself (wamrx
does expose the read/write half via `Instance::get_memory`;
the recon missed it). Session 5 additionally surfaced
five conformance-suite + adapter bugs the wasmtime-only
inventory had missed. Session 4 also introduced a
finer-grained capability split (`WASMOS_SHARED_MEMORY`
vs new `WASMOS_SHARED_MEMORY_IMPORTS`) so the two
guest-import-of-shared-memory conformance checks skip
cleanly on WAMR.

**Session 6 (polish) CLOSED 2026-09-26** — no core-wamr-side
work items surfaced. The MVP arc's differential parity holds
(20 compared, 35 inapplicable-to-one-side, 0 disagreements
across 55 total conformance checks). Consumer smokes attempted
via wamr-cm (`runtime/wamr-cm/`) surfaced adapter-side gaps in
wamr-cm's compose layer (type-only interface imports,
WASI-less-ness) — filed against the wamr-cm code, not core
wamr. Plus `WASMOS_WAMR_HEAP_SIZE` env-var was added to
`wasm-cm/hosts/wamr-cm` so consumers who don't use WAMR's
built-in malloc can eliminate the "+1 memory page during
instantiate" observation documented in friction-ledger entry #6.
Core wamr adapter has no outstanding polish items.

Related:
- `ADR-0029-runtime-abstraction-wasmtime-versioning.md` §7.1 —
  the design principle: "the abstraction serves non-wasmtime
  runtimes"
- `ADAPTER_GUIDE.md` — the recipe for implementing a new
  adapter
- `state-of-the-abstraction.md` — current wasmos surface
- `phase-6-2-d-2-recon.md` — precedent for a per-source recon
- `phase-6-8-wasm-cm-recon.md` — precedent for provider-taxonomy
  disposition

## Why now

Four peer-repo recons have landed with clean "wasmos surface
satisfies the migration" conclusions. All four came from
consumers that either already used wasmtime OR had a
wasmtime-shaped abstraction of their own. A cross-runtime
adapter (WAMR) is what actually EXERCISES the runtime-
independence claim in ADR-0029 §7.1.

The recon exists to identify what wasmos-side changes a WAMR
adapter would need, before someone commits to weeks of impl
work only to discover blockers late.

## About WAMR

**WAMR** (WebAssembly Micro Runtime) is the Bytecode Alliance's
lightweight embedded Wasm runtime. Positioning:

- C library (LGPL v2 for the runtime + Apache 2 for SDKs)
- Two execution modes: interpreter + AOT (pre-compiled to
  native)
- **Core-Wasm only** — no native Component Model support
- **Sync-only** — no async execution model
- Supports partial wasip1 (wasip2 is early WIP)
- Rust SDK at `wamr-rust-sdk` — thinner than wasmtime's
  (no dynamic Val marshalling, no bindgen)

The natural WAMR use case is embedded / resource-constrained
environments (IoT, containers with tight memory budgets)
where wasmtime's per-guest overhead is too much.

## Three fundamental gaps between WAMR and wasmos-runtime-api

Not "the abstraction is broken" gaps — expected divergences
between two runtimes with different design centres. Each is a
design question the adapter has to answer.

### Gap 1: Component Model

Wasmos-runtime-api is Component-Model-first:

- `Runtime::compile_component` returns `CompiledComponent`
- `Runtime::instantiate` takes a component + returns an
  `Instance` bound to the CM linker
- `Value` enum has 26 variants covering the full canonical ABI
  (variants, records, resources, lists, streams…)
- `HostImports::register` targets a WIT interface name

WAMR does not support the Component Model natively. Two paths:

**A. WAMR-core-only adapter.** The `wasmos-runtime-wamr` crate
implements only the CORE-Wasm surface — `compile_module` /
`instantiate_module` (Phase 6.5) + `CoreValue` + `CoreImports`.
Component-model methods (`compile_component`, `instantiate`,
`Value`, `HostImports`) return
`RuntimeError::CapabilityUnavailable`, cleanly indicating the
adapter doesn't support the CM capability.

This is the ADR §13 "capability negotiation" contract's
intended flow: consumers who care about CM guard on
`runtime.metadata().capabilities().contains(&WASM_COMPONENT_MODEL)`
+ fail fast when a runtime that doesn't provide it is chosen.

**B. Layered CM on top of WAMR.** Wrap WAMR's core-Wasm surface
with a Component-Model interpreter (the same way wasm-cm's
`wasmcm-runtime` implements the CM on top of the trait
`HostEngine`). Wasmos-runtime-api's `Runtime::instantiate`
becomes "instantiate this component through the layered
interpreter, which under the hood makes many WAMR core-Wasm
calls."

**Recommendation: A (core-only).** Rationale:
- Layering CM on WAMR is a project measured in months, not
  weeks. It's what `wasmcm-portable` already does; wasmos
  shouldn't re-invent it.
- The capability negotiation contract exists precisely for this
  situation — a partial-capability adapter is a first-class
  citizen.
- Girder-shape consumers (Phase 6.5.x — core-Wasm + shared
  memory + host-fn imports) can use a WAMR adapter directly.
  Component-model consumers can't.

### Gap 2: Async

Wasmos-runtime-api is async-first:

- Every `Runtime` trait method returns a future
- `HostCall::call` is `async`
- `CoreImportFn::call` is `async`

WAMR is synchronous. Its Rust SDK doesn't have async variants;
there's no async guest suspension model.

**Adapter shape**: wrap sync WAMR calls in
`tokio::task::spawn_blocking` at the async trait boundary.
Consumers see the async trait; the adapter parks a blocking
call on a threadpool worker. No wasmos-side change.

Downsides:
- Every guest invocation involves a thread hop (spawn_blocking
  overhead ~few microseconds).
- Host imports running inside a WAMR guest can't easily be
  async themselves — they'd need to `Handle::block_on` back into
  the tokio runtime, which risks deadlock if the runtime is
  single-threaded.

For wasmos: **document the "async trait, sync adapter" pattern
in ADAPTER_GUIDE.md** so future non-async runtimes (WAMR,
browser JS) have a stable recipe. Not a wasmos-code change;
just a doc.

### Gap 3: Value taxonomy

Wasmos `Value` has 26 variants (Phase 5.3 preview3-adjacent
flavours: Map, Future, Stream, ErrorContext + all the
component-model shapes). WAMR's core-Wasm `wasm_val` covers
only I32/I64/F32/F64 + one ref-type; the extended CM types
have no wire path.

Under path A (core-only WAMR), only `CoreValue` (4 variants:
I32/I64/F32/F64) matters. `Value` is inaccessible from a WAMR
guest because there's no CM binding path. No adapter-side
value-marshalling for Value is needed.

Under path B (layered CM), the layered interpreter handles
Value marshalling; the WAMR adapter itself only sees
CoreValue.

Either way: **no wasmos-side Value-taxonomy changes.**

## Wasmos-side changes the adapter would need

Answered per gap above. Summary:

- **No trait-shape changes.** The `Runtime` / `Instance` /
  `HostImports` / `CoreImports` traits already support
  partial-capability adapters via the capability-negotiation
  contract.
- **No new primitive.** Path A's core-only WAMR uses only
  Phase 6.5.x + Phase 8e primitives, all landed.
- **One doc addition — LANDED post-recon**: `ADAPTER_GUIDE.md`
  gained a "Pattern: sync adapter behind async trait" section
  (spawn_blocking boilerplate + host-import-reentrancy
  deadlock warning) + a "Pattern: partial-capability
  adapters" section covering the CM-less-adapter shape.
- **One optional dep-check exception — LANDED 2026-08-30.**
  Currently the workspace `no wasmtime type in a pub API` scan
  (Phase 5b) targets the LTS + edge adapters + differential.
  A WAMR adapter needs a parallel "no WAMR type in a pub API"
  scan. `runtime/dep-check/src/api_scan.rs` now exposes
  `scan_pub_leaks(crate_src, &[forbidden_prefixes])`; the
  pre-existing `scan_pub_wasmtime_types` delegates to it with
  the wasmtime prefix list. A WAMR adapter registers a
  parallel scan by passing `&["wamr_rust_sdk"]` (or whatever
  crate names its own dep). 3 new self-tests + 1 doctest
  cover the generalisation; the 6 existing pub-API scan tests
  still pass unchanged.

## Scoped MVP (~4-6 sessions)

An MVP `wasmos-runtime-wamr` adapter under path A (core-only):

**Session 1: skeleton crate — LANDED 2026-08-30.** Realised as
`runtime/wamr/` (chosen over `runtime/wasmtime/wamr/` because
the WAMR adapter is architecturally peer to wasmtime, not a
wasmtime variant) with:
- `Cargo.toml` — deliberately does NOT depend on
  `wamr-rust-sdk` (Session 2 introduces it once real WAMR
  calls exist to wrap). Keeps the workspace building cleanly
  on any workstation.
- `src/lib.rs` — `WamrRuntime` struct + skeleton
  `impl Runtime for WamrRuntime` where every capability-gated
  method returns `RuntimeError::CapabilityUnavailable` naming
  the specific well-known capability that would need to light
  up. `compile_component` / `instantiate` cite
  `WASM_COMPONENT_MODEL`; `compile_module` /
  `instantiate_module` cite `wasm:core-wasm`;
  `create_shared_memory` cites `WASMOS_SHARED_MEMORY`.
- `RuntimeMetadata::capabilities` = only `WASMOS_ASYNC`.
  Every other capability is deliberately absent for Session 1
  — Sessions 2/3/4 declare `wasm:core-wasm` /
  `WASMOS_SHARED_MEMORY` as they light up.
- 5 unit tests locking down identity + capability set +
  every error path.
- Plus 2 new tests in `runtime/dep-check/tests/
  no_wasmtime_in_pub_api.rs`: `no wasmtime types in pub API`
  (vacuously clean today, tightens as the crate grows) +
  `no wamr_rust_sdk types in pub API` — the first live use
  of the parametric `scan_pub_leaks` from the recon's
  dep-check follow-up.

**Session 2: real wamrx wiring — LANDED 2026-08-30.**
Behind an off-by-default `wamr-sdk` cargo feature (default
build stays Session-1 identical): `compile_module` +
`instantiate_module` + `ModuleInstanceImpl::call_function`
routed through a dedicated OS worker thread that owns the
`wamrx::Engine` + all derived Modules + Instances. Guest
`add(2,3) → 5` runs end-to-end via inline WAT + real WAMR
interpreter; missing-export path validated.

**Recon correction 1 — SDK crate name.** The recon named the
WAMR Rust crate as `wamr-rust-sdk` (a Bytecode Alliance
GitHub repo, not published to crates.io). The published,
crates.io-resolvable crate is `wamrx` (safe wasmi-labs
bindings) + its `wamrx-sys` FFI companion. Session 2 uses
`wamrx = "0.3"` — same architectural fit as wasmtime crates
(workspace-consumable + version-pinnable + no
git-submodule dance).

**Recon correction 2 — Gap 2 (`!Send` types).** The recon
proposed wrapping sync WAMR calls in
`tokio::task::spawn_blocking` at the async trait boundary.
Execution surfaced that `wamrx::Engine` / `Module` /
`Instance` are all `!Send` and `!Sync` — WAMR is
single-threaded per runtime, and wamrx enforces it
structurally via `Rc<...>`. `spawn_blocking` needs a `Send`
closure so that recipe won't compile. The corrected
architecture: each `WamrRuntime` spawns a dedicated OS
worker thread that owns every wamrx handle; async trait
methods route through a `std::sync::mpsc` command channel
and receive responses via `tokio::sync::oneshot`. Same net
effect as `spawn_blocking` (one thread hop per call) but
honours wamrx's threading contract. See
`runtime/wamr/src/sdk.rs` for the ~350 line implementation.

**Session 2 test coverage:**
* 5 skeleton tests (SDK-off; identity + capability set + all
  four `CapabilityUnavailable` paths).
* 3 SDK-on tests: `sdk_capability_set_declares_core_wasm`,
  `sdk_add_module_end_to_end` (compile → instantiate →
  call), `sdk_missing_export_reports_wamr_flavour_error`
  (error path).
* dep-check parametric scan renamed to reflect the actual
  crate: `wamr_adapter_pub_api_has_zero_wamr_sdk_types`
  now checks `["wamrx", "wamrx_sys", "wamr_rust_sdk"]`.

**Session 3: `CoreImports` binding — LANDED 2026-08-30.**
Wire the Phase 6.5.a core-import primitive into wamrx's
`Linker::define_func`. Two design choices execution had
to make:

* **Signature discovery.** `wamrx::Linker::define_func`
  requires a `FuncType` per import, but wasmos's
  `CoreImportFn` registrations don't carry signatures.
  Session 3 uses `wasmparser` (already a workspace dep via
  wasmtime) to walk the module's imports+types sections and
  match each caller-registered `(module, name)` against the
  declared type. Unmatched registrations are silently
  unused (matches wasmtime-adapter + `HostImports`
  semantics).
* **Async-to-sync bridge.** Each import trampoline runs
  synchronously on the WAMR worker thread; `CoreImportFn::
  call` is async. Trampolines capture a
  `tokio::runtime::Handle` (via `Handle::try_current()` at
  instantiate_module time — errored back to the caller if
  they aren't on a tokio runtime) and drive the handler
  via `handle.block_on(fut)`. Multi-threaded runtime is
  required — on a current-thread runtime this deadlocks
  (the ADAPTER_GUIDE warning is now live on this adapter).

**Recon correction 3 — Load-time import resolution.**
Execution surfaced that WAMR resolves imports at
`Module::new` time, not at `Linker::instantiate` time
(unlike wasmtime). The wamrx docs are explicit about this
("Imports are resolved at module load time, not at
instantiation. Therefore every host function must be
defined via `Linker::define_func` before the `Module` that
imports it is created with `Module::new`"). Session 3's
`instantiate_with_imports` walks the imports section from
the raw bytes, registers all host functions on the
Linker, THEN calls `Module::new`, THEN
`linker.instantiate(module)`. Order matters here in a way
wasmtime-shaped intuition doesn't warn against.

**Session 3 test coverage adds:**
* `sdk_host_import_dispatched` — inline WAT module imports
  `env::add_one`; adapter dispatches guest calls through
  the trampoline to a Rust `AddOne` handler; validates
  `square_plus_one(7) = 50` end-to-end via the real WAMR
  interpreter + real async dispatch through
  `Handle::block_on`.
* `sdk_unmatched_import_registration_silently_ignored` —
  registration for a `(module, name)` the module doesn't
  declare is skipped (silent-unused semantics).

**Session 4: shared memory — LANDED 2026-08-30.** The
previous Session-4 write-up called this blocked on wamrx
API surface. **Session 4 execution surfaced a recon
mistake** — wamrx (as of 0.3) exposes what's needed for
the read/write half via `Instance::get_memory(name)`
returning a safe `wamrx::Memory<'_>` with `data()` /
`data_mut()` slice accessors. The recon read of wamrx's
public surface missed this. So Session 4 needed zero
unsafe code + zero FFI + no wamrx-sys dep at all.

The allocate half — wasmos's
`Runtime::create_shared_memory(descriptor)` — is bridged
via a bootstrap-module pattern: the worker builds a tiny
WAT module at each `create_shared_memory` call:

    (module (memory (export "mem") <min> <max> shared))

and compiles + instantiates it via `wamrx`. WAMR
allocates the shared memory as part of its normal
instantiate path (this is the only workable pattern
given WAMR's guest-declares-then-host-inspects
semantics). The worker keeps the container instance alive
in a per-runtime map; on the wasmos side the returned
`SharedMemory` handle carries the container id + a
`WorkerHandle` for read/write routing and sends
`DropSharedMemory` on its own Drop. Reads/writes hop the
worker via `std::sync::mpsc::sync_channel(0)` because
`SharedMemoryImpl::read` / `write` are sync-trait methods
(no await point).

**Session-4 test coverage adds:**
* `sdk_shared_memory_round_trip` — allocate a 1..2-page
  shared memory, verify size, write 8 bytes, read back,
  bounds-check a past-end read.
* `sdk_shared_memory_clone_handles_share_backing` —
  `clone_handle` shares the container instance so writes
  through one handle are visible through the other.

**Capability split — recon correction 4.** Landing
Session 4 surfaced that `WASMOS_SHARED_MEMORY` was
conflating two capabilities: (a) allocate + host-side
read/write, and (b) wire a host-allocated shared memory
into a guest as an imported memory at instantiate time.
Wasmtime supports both via `Linker::define(...
ExternType::SharedMemory)`; WAMR supports only (a) —
WAMR's C API has no `register_memory` counterpart to
`wasm_runtime_register_natives_raw`. New well-known
capability `WASMOS_SHARED_MEMORY_IMPORTS` covers (b);
wasmtime adapters (LTS + edge) declare both; WAMR
declares only `WASMOS_SHARED_MEMORY`. The two
conformance checks that pass a host-allocated memory as a
guest import (`shared_memory_import_backs_module_memory`,
`girder_shape_composite_end_to_end`) gate on
`WASMOS_SHARED_MEMORY_IMPORTS` instead of the coarser
`WASMOS_SHARED_MEMORY`.

The result: cross-runtime differential now compares 20
checks (up from 15 in Session 5's initial pass) — every
check both adapters can honestly run agrees. Zero
disagreements.

**Session 5: differential extended for cross-runtime —
LANDED 2026-08-30.** `wasmos-runtime-differential` now
carries a `DiffMode::IntersectionOnly` mode (in addition to
the pre-existing `DiffMode::Strict`) that treats a
`Skipped` outcome on either adapter as agreement-by-
inapplicability rather than as a disagreement. Appropriate
when comparing adapters with deliberately different
capability sets (wasmtime vs WAMR) — a check the WAMR
adapter skips because it doesn't advertise a capability is
NOT a divergence. A new `tests/v48_vs_wamr.rs` integration
test (gated behind a new `wamr` cargo feature on the
differential crate) exercises this: wasmtime v48 + WAMR
agree on every check they BOTH ran. 55 total checks; 15
compared; 40 inapplicable-to-one-side (excluded); zero
disagreements.

Landing Session 5 surfaced **five real conformance-suite +
adapter bugs** the differential harness caught (each
appeared as a wasmtime-Passed vs WAMR-Failed disagreement
when the harness was first run):

* Two `metadata.*` checks (`reports_component_model_capability`,
  `reports_wasi_p2_capability`) were `Failed` on absent
  capability with a "universal per Phase 0 inventory"
  message. That assumption is wrong per ADR-0029 §7.1 +
  §13 — partial-capability adapters legitimately omit
  these. Both checks now `Skipped` cleanly (matching the
  sibling `reports_shared_memory_capability` /
  `reports_wasi_http_capability` pattern already established
  for optional capabilities).
* Two `component_metadata.*` checks compiled a component
  without gating on `WASM_COMPONENT_MODEL`, so on a
  CM-less adapter they surfaced the `CapabilityUnavailable`
  as `Failed`. Both now gate + `Skipped` cleanly.
* Three `compilation.*` checks + all 10 `cargo_component_
  fixture.*` checks had the same pattern (compile a
  component, no CM gate). Fixed with per-check
  `CapabilityUnavailable → Skipped` arms + a top-level
  gate in `cargo_component_fixture.rs`'s `run()` that
  short-circuits with per-check `Skipped` when CM is
  unavailable.
* One adapter bug: the WAMR adapter's `map_wamrx_err`
  mapped `wamrx::Error::FuncNotFound` to
  `RuntimeError::Internal`; the invocation conformance
  check + wasmos taxonomy expect `RuntimeError::MissingImport`.
  Fixed in `runtime/wamr/src/sdk.rs` — `FuncNotFound(name)`
  now maps to `MissingImport(MissingImportError::interface
  (name))`.

The Phase 6.11 differential thus doubled as
Phase-3-conformance-suite hardening — every
adapter-independence bug the wasmtime-only inventory
missed was surfaced by comparing against a genuinely
different runtime.

**Session 6: polish — CLOSED 2026-09-26.** Documentation +
capability-annotation completeness sweeps for the WAMR
adapter. Closed after this session's consumer-swap smoke
(vtpm-wasm on wamr-cm) surfaced gaps ONLY in the wamr-cm
compose layer (type-only interface import handling in
`runtime/wamr-cm/src/sdk.rs`, WASI-less-ness of the
wamr-cm stack) — not in the core WAMR adapter itself. The
one adjacent core-wamr-adapter change made this session
was `WASMOS_WAMR_HEAP_SIZE` env-var support in
`wasm-cm/hosts/wamr-cm/src/host_engine_impl.rs` to let
consumers zero out the WAMR-embedded-malloc heap (which
otherwise causes a +1 page allocation during instantiate
per friction-ledger entry #6). Core-wamr adapter has
no remaining polish items.

Total: 4-6 focused sessions for a core-Wasm-only MVP.

Explicitly out of scope for MVP:
- Component Model support (path B — months, deferred until a
  workload asks)
- WASI (WAMR's wasip1 support is workable but partial; wire
  when a consumer asks)
- Fuel + epoch interruption (WAMR's own timeout mechanism is
  different from wasmtime's epoch; would need custom design)
- Precompiled AOT artefact caching (WAMR's `.aot` artefact
  format is distinct from wasmtime's `.cwasm`)

## Skeleton crate — LANDED 2026-08-30

Recon originally deferred the stub `runtime/wamr/` crate to
Session 1 execution to avoid CI-break risk from a
`wamr-rust-sdk` resolution that might fail on some
workstations. Session 1 landed the skeleton by inverting
that risk trade-off — the crate ships with **no external
runtime dep at all**. Every capability-gated method returns
`RuntimeError::CapabilityUnavailable`; there is no WAMR
code path to fail. The workspace builds cleanly on any
workstation regardless of whether WAMR is installed.

Session 2 introduces the `wamr-rust-sdk` dep once real WAMR
calls exist to wrap. That's the point where the operator's
WAMR install path first matters.

## Cross-runtime validation the WAMR adapter buys us

Even a core-only WAMR MVP is a genuinely useful "the abstraction
is runtime-independent" signal:

- **Prove the ExportHandle primitive doesn't leak wasmtime
  assumptions.** ExportHandle (post-6.7.e landing) is
  adapter-opaque; a WAMR adapter would confirm its shape
  works against a different function-handle model.
- **Prove core-imports vtable dispatch works without wasmtime
  monomorphisation.** The Phase 6.9 tvm-wasm recon flagged
  the vtable concern; a WAMR adapter answers "does anyone
  else's runtime give us monomorphisation for free?" (Spoiler:
  no; WAMR does the same trait-object dance for host imports.)
- **Prove SharedMemory's opaque handle survives cross-runtime
  translation.** WAMR's shared-memory model differs from
  wasmtime's; if `SharedMemoryDescriptor` translates cleanly,
  the abstraction is confirmed portable.
- **Prove the conformance suite is what we say it is** — an
  executable specification, not a wasmtime-shaped test.

## Decision

No adapter code lands in this recon — that's a Session 1+
deliverable. This recon is enough to unblock an execution
session by naming:
- The 3 fundamental gaps
- The core-only MVP scope
- The 4-6 session estimate
- The "no wasmos-side change needed" conclusion

## Sequencing recommendation

Whoever picks up the workstream:

1. **Read this recon + `ADAPTER_GUIDE.md`.**
2. **Sessions 1-4** as scoped above. Land core-Wasm + host
   imports + shared memory sequentially. Each session
   green-lights the next by passing conformance checks.
3. **Sessions 5-6** on differential + polish. WAMR ships as a
   real alternative adapter alongside v48 + edge.
4. **Follow-up: extend `dep-check` to accept an
   adapter-registration list.** LANDED 2026-08-30 (see the
   "One optional dep-check exception" bullet above); the
   WAMR adapter just needs to add a test asserting its own
   pub API contains no `wamr_rust_sdk` types.

Beyond the MVP, layered-CM on WAMR is the natural next
workstream if a consumer wants CM support against WAMR. That's
weeks-to-months; unrelated to the MVP.
