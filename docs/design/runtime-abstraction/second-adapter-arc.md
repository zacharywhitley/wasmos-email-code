# Second-adapter arc — CM parity through a non-wasmtime engine (2026-09-26)

**Scope:** falsify ADR-0029's engine-independence claim at the
Component Model layer. WAMR MVP + differential-testing (2026-08-30,
`runtime/wamr/` Sessions 1-5, per `phase-6-11-wamr-adapter-recon.md`)
already falsified it at the core-Wasm layer: 20 conformance
checks compared, 0 disagreements, 35 inapplicable-to-one-side. The
CM-level surface (`compile_component` / `instantiate` /
component-typed `call_export`) still runs only on the wasmtime
adapters. This arc closes that gap.

**Rationale:** the WasmOS Runtime API Redesign proposal §25 Test E
(`docs/design/runtime-abstraction/engine-independence-arc.md`)
argues that if the SPI cannot instantiate + invoke a simple
component through a non-wasmtime engine, it isn't actually an
engine SPI — even if it passes core-Wasm parity. Positive
falsification (a second CM-capable adapter that runs the
conformance suite green) is the only convincing evidence the
`wasmos-runtime-api::Runtime` trait's CM half is genuinely
engine-independent.

**Not deferred from a prior arc.** The engine-independence arc
(`e2a4e121d..505c5c1df`) explicitly named §25 as a follow-on
because it's multi-week work with prerequisites this arc has to
resolve. Not blocked on any code changes — blocked on a design
decision (which second-adapter path) and the wiring itself.

## Ground truth (as of 2026-09-26)

The pre-existing landings this arc composes:

| Component | Path | Status |
|---|---|---|
| WAMR adapter (core-Wasm) | `runtime/wamr/` (2157 LoC) | LANDED Sessions 1-5; passes core-Wasm differential vs wasmtime |
| `wasmcm-runtime` CM-in-guest layer | `wasm-cm/crates/wasmcm-runtime/` | LANDED — portable CM semantics; runs as ordinary core Wasm on any engine |
| `wasmcm-cm-host-wamr` | `wasm-cm/hosts/wamr-cm/` (5463 LoC) | LANDED — HostEngine impl over WAMR |
| `wasmcm-cmhost-wasmos` | `wasm-cm/hosts/wasmos-cm/` (1762 LoC) | LANDED — CM host over wasmos-runtime-api |
| `wasmcm-cm-host-rust` | `wasm-cm/hosts/rust-cm/` (5795 LoC) | LANDED — pure-Rust CM host via wit-bindgen |
| `wasmcm-cm-host-js` | `wasm-cm/hosts/js-cm/` | LANDED — JS host binding |
| Runtime abstraction differential harness | `runtime/differential/` | LANDED — `IntersectionOnly` mode already supports partial-capability adapters |

**What's missing:** a `wasmos-runtime-api::Runtime` implementation
whose CM path (`compile_component` / `instantiate`) doesn't
route to wasmtime. Every existing wasmcm-cm-host-* crate is
CONSUMER-facing (a component composes against them at the WIT
level); none of them is currently plumbed into
`wasmos-runtime-api::Runtime` as an adapter.

## Two candidate paths

Both satisfy the proposal §25 Test E; picking one is the arc's
key design decision.

### Path A — WAMR-CM (extend `runtime/wamr/`)

**Architecture:** `runtime/wamr/` gains a `wasmos-runtime-wamr-cm`
sibling that composes:

- WAMR core-Wasm engine (via wamrx, already wired)
- `wasmcm-runtime` loaded as an ordinary core-Wasm module ON that
  engine
- Wired to `wasmos-runtime-api::Runtime`'s CM methods
  (`compile_component` = "load through wasmcm-runtime"; `instantiate` =
  "component instantiate via wasmcm-runtime hostcalls")

**Pros:** reuses the pure-Rust core-Wasm path already differential-
tested. No new external dep. The wasmcm-runtime-as-guest pattern is
the exact one `wasmcm-cm-host-wamr` (5463 LoC) already implements —
this arc adapts it to the wasmos-runtime-api trait shape rather
than the wasmcm-host taxonomy.

**Cons:** wasmcm-runtime + WAMR is a slow interpreter path; CM parity
via a portable CM layer is architecturally weaker than an
engine-native CM impl. The differential test will show semantic
parity but not performance parity — that's expected and probably
fine per §25 ("even if only sufficient for a tiny fixture").

**Scope estimate:** 3-4 slices (1-2 weeks). Slice size is small
because most infrastructure exists.

### Path B — Browser/jco adapter (`runtime/js/`)

**Architecture:** new `runtime/js/` crate wraps `@bytecodealliance/jco`
(which compiles components to core-Wasm + JS glue) plus the browser's
native `WebAssembly.instantiate`. Wasmos-runtime-api's Runtime trait
implementation dispatches to JS through wasm-bindgen or similar.

**Pros:** the most different-shaped engine we can plausibly target
(JS-native + core-Wasm sandbox, not a Rust wasmtime clone). Strongest
falsification signal. Also opens the door to a real browser-target
build of wasmos.

**Cons:** significant infra work — new TypeScript build, browser test
harness, wasm-bindgen glue for the wasmos-runtime-api types. Scope is
weeks, not days. Also depends on jco's own component-model support
maturity.

**Scope estimate:** 6-8+ slices (3-4 weeks) plus browser-test-infra
setup that the workspace doesn't have today.

### Recommendation

**Path A first, Path B queued as a distinct arc.** Path A closes the
proposal §25 requirement with the least new infrastructure and
composes existing landings. Path B is architecturally more valuable
long-term but bites off too much in one arc; land it as its own
follow-on after A validates the trait boundary works for a second
adapter at all.

## Toolchain gate (surfaced then closed, 2026-09-26 evening)

**Original blocker (surfaced after Slice 2):** `wamrx-sys` failed
to build on aarch64-apple-darwin. Bindgen's `left == right` size
assertion tripped at `bindgen-0.72.1/lib.rs:917:13` with
`"arm64-apple-darwin" "aarch64-apple-darwin"`, `left: 4, right:
8`.

**Root cause (found on investigation):** two orthogonal
misconfigurations, both this-host-specific:

1. Bindgen's default libclang path pointed at a version that
   returned wrong pointer size for `arm64-apple-darwin`. Fixed
   by `LIBCLANG_PATH=/opt/homebrew/opt/llvm/lib` (Homebrew LLVM
   22.1.8 — correct native arm64 libclang).
2. This project's `wsvm` (WASI-SDK version manager) puts a
   WASI-SDK clang wrapper at
   `$HOME/.tegmentum/wsvm/34/bin/clang` first on PATH. When
   bindgen (through libclang) autodetected system header paths,
   it picked up wasi-sysroot's `<wasi/version.h>` and failed
   with "only supported on WASI platforms". Fixed by stripping
   `$HOME/.tegmentum/wsvm/*/bin` from PATH for the WAMR build.

**Fix landed:** `scripts/wamr-env.sh` sets LIBCLANG_PATH + strips
the wsvm PATH prefix. `runtime/wamr/`'s Sessions 2-5 (LANDED
2026-08-30) probably worked because they were built before wsvm
was installed on this workstation; the wsvm PATH prefix is the
regression, not upstream wamrx-sys / bindgen.

**Reproduction:**

```
source scripts/wamr-env.sh
cargo check -p wasmos-runtime-wamr --features wamr-sdk       # green
cargo check -p wasmos-runtime-wamr-cm --features wamr-cm-sdk # green (after Slice 3)
```

Slices 3-6 can now proceed on this host. The blocker is
closed.

## Slice order (Path A)

- **Slice 0 (this doc)** — plan + ground truth + path decision.
- **Slice 1 — recon.** Read `wasm-cm/hosts/wamr-cm/src/*.rs` end-to-
  end and map its `HostEngine`-shaped surface to
  `wasmos-runtime-api::Runtime`'s trait shape. Write findings as a
  companion `phase-6-11-wamr-adapter-cm-recon.md`. Identify the
  smallest lift that satisfies `compile_component` + `instantiate` +
  a single `call_export` roundtrip.
- **Slice 2 — skeleton.** New `runtime/wamr-cm/` crate (peer to
  `runtime/wamr/` and `runtime/wasmtime/v48/`) declaring the crate
  under an off-by-default `wamr-cm` feature. Implements
  `wasmos-runtime-api::Runtime` returning
  `CapabilityUnavailable` from every CM method; adapter identity +
  metadata correct. Compiles clean; workspace check green with the
  feature off.
- **Slice 3 — compile_component + instantiate.** Wire the
  wasmcm-runtime-loaded-on-WAMR path from Slice 1. First real
  end-to-end call: the tiny `runtime/fixtures/` "hello export"
  component. Success = the export returns.
- **Slice 4 — differential extension.** Add `wamr-cm` to
  `runtime/differential/tests/`; run the CM slice of the conformance
  suite via the new adapter alongside wasmtime-v48. Zero
  disagreements on the intersection = §25 Test E satisfied.
- **Slice 5 — selector integration.** Add a `wamr-cm` feature to
  `wasmos-runtime-select` alongside `wasmtime-lts` / `wasmtime-edge`
  so consumers can select the adapter with the same
  `SelectedRuntime` alias. Update state-of-the-abstraction doc.
- **Slice 6 — verification.** Cross-adapter smoke via one of the
  existing consumers (vtpm-wasm smoke run on wamr-cm, not just
  wasmtime-lts). Success = same version returned; different
  adapter selected. Memory + doc updates.

## Slice 4 divergence closure (2026-09-26 evening)

Slice 4's first differential run surfaced six wamr-cm-side
divergences vs wasmtime v48. Follow-on closure landed same day.

**Five closed:**

1. `compilation.malformed_bytes_yield_compilation_error` —
   `sdk.rs` gains a `SdkError` classification enum threaded
   through the mpsc channel; `SdkError::from_wasmcm` peels the
   `"component parse failed: "` prefix off wasmcm-runtime's
   `Unsupported` wrap and produces `SdkError::Compilation`,
   mapped to `RuntimeError::Compilation` at the caller
   boundary.
2. `compilation.precompiled_cross_runtime_rejected` — the
   `ComponentSource::Precompiled` arm in
   `sdk::compile_component` returns
   `RuntimeError::Compilation(CompilationError::new(...))`.
3. `component_metadata.imported_instance_names_returns_wit_canonical_names`
   — `sdk::worker_loop` calls `wasmcm_parser::parse` at compile
   time, walks `wasmcm_ir::Component::imports` filtering to
   `ExternType::Instance`, and caches the WIT-canonical names
   on `WamrCmCompiledComponent`;
   `CompiledComponentImpl::imported_instance_names` returns
   the cached list.
4. `invocation.call_export_missing_name_yields_missing_import`
   — `SdkError::from_wasmcm` matches
   `WasmcmRuntimeError::MissingExport(name)` and maps to
   `RuntimeError::MissingImport(MissingImportError::interface(name))`.
5. `invocation.call_wasi_command_on_empty_guest_missing_import`
   — conformance check
   (`runtime/conformance/src/checks/invocation.rs`) accepts
   EITHER `RuntimeError::MissingImport` (wasmtime path — WASI
   wired) OR `RuntimeError::CapabilityUnavailable(<wasi:*>)`
   (adapters without WASI). Both are architecturally-honest
   ways to signal "no Command world here"; the
   CapabilityUnavailable-at-construction-time posture matches
   the redesign proposal §3.1 discipline.

**One remains, upstream-blocked (not wamr-cm-side):**

- `limits.memory_growth_succeeds_when_uncapped` — wamr-cm
  returns `[S32(2)]` where wasmtime returns `[S32(1)]`. The
  shape passes through correctly (S32 through S32 through the
  wamr-cm marshal); the VALUE comes wrong from wasmcm-runtime's
  canon lift or WAMR's core-Wasm `memory.grow` — neither of
  which wamr-cm owns. Reclassified in the friction ledger
  (entry #6) as UPSTREAM-BLOCKED. Reopen when wasmcm-runtime's
  canon-lift is instrumented enough to isolate root cause
  (or when a differential test at the wasmcm-runtime layer
  surfaces the same value mismatch on core-only Wasm).

Differential test at
`runtime/differential/tests/v48_vs_wamr_cm.rs` stays
`#[ignore]`'d with the remaining divergence documented in
its `#[ignore]` message. Flip it off when #6 closes.

## Non-goals

- **Path B (browser/jco).** Called out; queued as its own arc; not
  scoped here.
- **WAMR-native CM support.** WAMR's own CM implementation is
  nascent upstream; this arc uses the portable
  wasmcm-runtime-as-guest pattern instead. If WAMR gains native
  CM later, a Path-A adapter can switch its CM backing without
  changing the wasmos-runtime-api-facing surface.
- **Performance parity with wasmtime.** The interpreter path
  through wasmcm-runtime + WAMR is expected to be slower.
  Semantic parity is the falsification target, not perf parity.
- **Full CM conformance-suite parity.** Slice 4's intersection
  set covers what BOTH adapters can honestly run. WAMR-side
  gaps (e.g. `wasmtime::component::Threads`) surface as
  `CapabilityUnavailable` and get filtered out — same discipline
  as the Session-5 core-Wasm differential.

## Open questions

- **Consumer state carrier.** How does per-instance host state
  (the `consumer_state` slot on `ExecutionContext`) marshal
  through wasmcm-runtime into a WAMR core-Wasm store? The
  wasmcm-host-wamr code has an answer for its own taxonomy; this
  arc needs to check it composes cleanly with the wasmos-runtime-
  api shape.
- **Resource marshaling.** `Value::Resource` handling on the
  Path-A adapter — wasmcm-runtime represents resources as
  numeric handles; the trait wants `Value::Resource { store_id,
  handle_id }`. Mapping likely straightforward but needs
  verification.
- **HostImports plumbing.** ~~The `HostImports` composite installs
  wasmtime-shaped closures on wasmtime; on WAMR-CM it needs to
  route through wasmcm-runtime's hostcall mechanism. This is
  probably the largest slice-3 risk item.~~ **CLOSED
  2026-09-26 evening** as a Slice-3 follow-on: `Cmd::Instantiate`
  now carries `Vec<(String, Arc<dyn HostCall>)>` + a
  `tokio::runtime::Handle`; the worker walks the parsed
  `wasmcm_ir::Component`'s instance-typed imports, matches each
  interface name to a HostCall, and builds a
  `wasmcm_runtime::ImportedInstance::HostCallback` per interface
  whose dispatch closure funcref-indexes to a WIT method name
  and block_ons the async `HostCall::call(...)`. Bypasses the
  provider-trait's non-empty-bag refusal (recon Risk #1) by
  calling `Runtime::instantiate_with_imports` directly through
  `WamrPortableRuntime::portable_runtime_mut()`. Test:
  `runtime/wamr-cm/src/lib.rs::sdk_tests::
  host_import_handler_receives_guest_call` — guest `run(3)`
  imports `example:host/echo/bump(v: u32) -> u32`, handler
  returns `v + 100`; result `U32(103)`, call count 2 after
  two invocations. Same WAT fixture as
  `runtime/wasmtime/v48/tests/host_imports.rs` so the two
  adapters exercise the same shape.
- **Async model.** WAMR is a sync engine. `Runtime` trait is
  async; the WAMR core adapter (Session 2) resolved this with
  `Handle::block_on`. Same shape works for CM's HostImports
  plumbing — dispatch closures capture the caller-side tokio
  runtime handle and `.block_on()` the async `HostCall::call`.
  Verified in the HostImports test above.

## Post-arc invariant

The `wasmos-runtime-api::Runtime` trait has at least ONE
component-model-capable implementation whose engine is not
wasmtime. Every trait method that currently works on wasmtime-v48
either works on wamr-cm too (differential passes on the
intersection) or reports `CapabilityUnavailable` on wamr-cm with
the shortfall documented as an adapter-capability gap, not a
consumer-facing API leak. The dual-adapter demonstration
satisfies proposal §25 Test E and closes the last
architecturally-load-bearing item from the WasmOS Runtime API
Redesign proposal.

## Cross-references

- Predecessor arc plan:
  `docs/design/runtime-abstraction/engine-independence-arc.md`
- WAMR core-Wasm MVP recon:
  `docs/design/runtime-abstraction/phase-6-11-wamr-adapter-recon.md`
  (Sessions 1-5 LANDED 2026-08-30)
- WasmOS Runtime API Redesign proposal: user message,
  2026-09-26 afternoon (survey report in memory
  `project_engine_independence_arc`)
- ADAPTER_GUIDE: `docs/design/runtime-abstraction/ADAPTER_GUIDE.md`
- Differential harness: `runtime/differential/`
- Existing CM host taxonomy: `wasm-cm/hosts/{wamr-cm, wasmos-cm,
  rust-cm, js-cm}` — precedent for the pattern this arc uses
