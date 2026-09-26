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

## Toolchain gate (surfaced 2026-09-26 evening after Slice 2)

`wamrx-sys` (WAMR's Rust C-bindings) currently fails to build
on aarch64-apple-darwin — bindgen's `left == right` size
assertion trips at `bindgen-0.72.1/lib.rs:917:13` for a
platform-integer-size mismatch (`"arm64-apple-darwin"
"aarch64-apple-darwin"` mismatch: `left: 4, right: 8`). The
existing `runtime/wamr/` adapter's Sessions 2-5 (LANDED
2026-08-30) hit no such issue at their landing time — either
wamrx-sys or its bindgen dep has since regressed on Apple
Silicon.

**Consequence for this arc.** Slices 3-6 all require actually
running through `WamrPortableRuntime` + wamrx (per the recon's
architecture); none of that path is compile-verifiable on the
2026-09-26 arm64-apple-darwin dev host. Landing untested wiring
would defeat the falsification purpose of the arc (§25 Test E
is "positive falsification via a second working adapter", not
"code that would work if it compiled").

**Resolution paths, ranked:**

1. Wait for wamrx-sys upstream to fix aarch64-apple-darwin
   bindgen. Reopen this arc on a session where
   `cargo check -p wasmos-runtime-wamr --features wamr-sdk`
   succeeds.
2. Pick a session on x86_64-linux (where wamrx-sys builds per
   `runtime/wamr/` Sessions 2-5 evidence) and land Slices 3-6
   there.
3. Switch Path B (browser/jco) — different toolchain, no wamrx
   dep — but that's a larger change per the plan-doc's cost
   analysis; only if wamrx-sys stays broken indefinitely.

**Slices 3-6 do NOT land under this arc until Path A can
runtime-verify at least Slice 3 (first roundtrip).** Marking
them BLOCKED-BY-TOOLCHAIN rather than untested-code-landed.
Slice 2 (skeleton) stands as legitimate progress independent of
the toolchain gate: the crate compiles cleanly with the default
(feature-off) build, and its trait shape + capability
declarations satisfy the ADAPTER_GUIDE contract.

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
- **HostImports plumbing.** The `HostImports` composite installs
  wasmtime-shaped closures on wasmtime; on WAMR-CM it needs to
  route through wasmcm-runtime's hostcall mechanism. This is
  probably the largest slice-3 risk item.
- **Async model.** WAMR is a sync engine. `Runtime` trait is
  async; the WAMR core adapter (Session 2) resolved this with
  `Handle::block_on`. Same shape probably works for CM but needs
  verification when wasmcm-runtime host-call dispatch enters
  the picture.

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
