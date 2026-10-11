# Option E Phase 1 — investigation + Phase 2 handoff scope

**Date:** 2026-08-13
**Status:** Phase 1 (investigation) complete. Phase 2 (E2 emitter
implementation) scoped and handed off. No production-path code
changes landed this pass — the phase is deliberately investigation-
only per the discipline that the transpile emitter is 6-8 weeks of
work (Phase E2 in the parent plan) and premature code stubs would
mis-shape Phase 2.
**Parent plan:**
[`wasmcm-interpreter-replacement-plan.md`](wasmcm-interpreter-replacement-plan.md)
§Option E, §Phase E1-E5. This doc supplies the mechanical scope
for E2 that the parent plan sketched as *"wit-js-bindgen per-import
trampoline emitter — 6-8 weeks"* without decomposing the sub-tasks.
**Scope:** wit-js-bindgen (`~/git/wit-js-bindgen/`) — where the
Option E transpile emitter lives — plus cognition's downstream
consumer wiring in `scripts/compose-runtime.sh` and
`web/src/runtime/`.

---

## 0. TL;DR

**Phase 1 investigation verdict:** Option E is buildable inside
wit-js-bindgen. The existing `Role::Consumer` emitter already
generates canonical-ABI marshaling for a **single** core module;
the missing piece is a **component-decompose + multi-module
orchestration** emitter that walks a composed component's section
tree, extracts each embedded core module, and emits a JS entry
point that instantiates them in dependency order with the
canonical-ABI wiring pre-baked.

**Key mechanical findings:**
1. **wit-js-bindgen has three roles today** (`consumer`,
   `implementer`, `runtime-guest`). Consumer role's ~2200 LOC
   `emit/js.rs` covers the per-crossing marshal math but assumes
   a single, jco-decomposed core module as input.
2. **wasm-cm has `wasmcm-decompose`** (splits component sections
   by SHA-256) and `wasmcm-transpile` (packages, does not split).
   Neither emits canonical-ABI JS; both target the runtime-guest.
3. **Component structure walk needs `wasmparser`** — already used
   in `wasm-cm/crates/wasmcm-decompose/` — to iterate `Payload::`
   variants over the component-section tree and pull out
   `Module`/`Component`/`ComponentInstance`/`ComponentAlias`/
   `ComponentImport`/`ComponentExport` sections.
4. **The `emit/js.rs` marshaling primitives are directly reusable**
   — `_writeString`, `_readList`, `_flagsToObj`, resource handle
   tables, `_liftFuture`/`_liftStream`, etc. The new emitter is a
   layer above them, not a rewrite of them.
5. **Existing jco output** for the ORT MobileNet workload at
   `scratchpad/jco-out/ort_mnv2.js` (21,846 LOC generated,
   ~14.2 MB core wasm) serves as a **reference shape** for what
   the Phase 2 emitter must produce. It is a *reference* only —
   Phase 2 does not shell out to jco; that path is banned per
   the parent-plan constraint (§0 recommendation footnote).

**LOC estimate refinement** (parent-plan §Option E gave a range of
~1500-2500):
- **wit-js-bindgen `emit/transpile.rs` + component walker: 1800-2400 LOC.**
  Sub-decomposition in §3 below.
- **wit-js-bindgen CLI + role plumbing: ~150 LOC** (Role variant,
  --role transpile, feature flag).
- **wit-js-bindgen tests + fixtures: ~500 LOC** (single-module
  + composed-component snapshots + node smoke).
- **Cognition consumer wiring: ~200 LOC** (compose-runtime.sh
  branch, web/src/adopt loader dual-path, INFLECT_ADOPT_JCO=1
  env-var toggle).

**Total: ~2650-3250 LOC across two repos + tests + docs.**
Parent-plan estimate of 1500-2500 wit-js-bindgen LOC holds at the
low end if tests + CLI plumbing are excluded; the total-project
number is closer to ~3000 LOC once integration + smoke are in.

**Calendar refinement** (parent-plan gave 3-4 months for full
Phase E):
- Phase E2a (component walker + shape audit): 1-2 weeks.
- Phase E2b (canonical-ABI adapter emission for scalar +
  aggregate + `list<u8>` shapes — the shapes cognition's
  browser lane actually crosses): 2-3 weeks.
- Phase E2c (canonical-ABI adapter emission for variant + string
  + `list<T>` + records-with-nested-aggregates): 2-3 weeks.
- Phase E2d (resource handle-table wiring across module
  boundaries — the most subtle piece; jco's handle-table
  discipline is the reference): 1-2 weeks.
- Phase E2e (integration test corpus + node smoke against one
  cognition workload — `wasi-nn-ort-mobilenet-smoke.runtime.wasm`
  as the smallest realistic target): 1-2 weeks.

**Total E2: 7-12 calendar weeks.** Ships as an opt-in cognition
build flag. Does not change wasm-cm's ADR-009 default.

**Ceiling reproduction status:** NOT yet re-verified under current
load bands. The parent-plan's 1.9-7.5× projection derives from the
pre-adopt jco baseline recorded at
`ort-session-run-1.94s-investigation.md` L796. That measurement
predates the current load-band discipline (25× multiplier per
`perf-mitigation-plan.md` §Current baselines). Reproducing the
number under a matched load band is Phase E1 exit criterion
(parent plan §Phase E1); it was NOT executed this pass — the
2-day E1 budget is a separate work item.

---

## 1. Investigation findings

### 1.1 wit-js-bindgen current shape (verified in-tree)

Source layout:
```
src/
  lib.rs                — 146 LOC. Public API (generate, load_wit, select_world).
  main.rs               — 139 LOC. CLI (clap-based).
  marshal.rs            — 157 LOC. Inlined JS canonical-ABI runtime.
  names.rs              —  43 LOC. safe_ident, safe_type.
  emit/
    mod.rs              — 522 LOC. Ctx + IfaceGroup + ResourceInfo builders.
    async_imports.rs    — 172 LOC. --async-imports JSPI wrap spec.
    js.rs               — 2218 LOC. Consumer/Implementer canonical-ABI emitter.
    runtime_guest.rs    — 2664 LOC. Runtime-guest byte-frame codec emitter.
    ts.rs               —  592 LOC. TypeScript .d.ts emitter.
    typed_client.rs     — 1457 LOC. Typed-client bindings (LiveInstance).
Total: 8110 LOC in src/.
```

The three roles map cleanly to Phase 2's design space:
- `Role::Consumer` — the reusable substrate for per-crossing
  marshaling. Phase 2 keeps this untouched.
- `Role::Implementer` — the mirror-image for JS-side host
  handlers. Phase 2 keeps this untouched.
- `Role::RuntimeGuest` — the current wasmos-browser lane's
  entry point. Phase 2 does NOT remove it — Option E ships as
  opt-in, runtime-guest stays as fallback.

Phase 2 adds a fourth: `Role::Transpile`. It composes
Consumer + Implementer emission per-interface, plus a new
top-level orchestration emitter that walks the composed
component's structure and emits multi-module instantiation
code.

### 1.2 Consumer role today — what it emits (verified against snapshots)

Test fixture `03-string-in`: WIT declares `import log:
func(msg: string); export tick: func()`. Consumer role emits
`w.mjs` (190 LOC):
- Inlined `_te` / `_td` (TextEncoder / TextDecoder)
- Inlined `_readU8`..`_readF64` / `_writeU8`..`_writeF64`
- Inlined `_readString` / `_writeString` / `_readList` /
  `_writeList` / `_flagsToObj` / `_flagsFromObj`
- Handle-table primitive `_makeHandleTable`
- Future/stream/errctx handle tables
- Per-signature helpers: `_lift_prim_string`,
  `_lower_prim_string`
- Top-level `instantiate(module, imports, extraImports)`:
  * `_wasmImports = { "$root": {} }`
  * `WebAssembly.instantiate(module, _wasmImports)`
  * Wire `_exports["log"] = (...args) => { const _s0 =
    _writeString(_memory, _realloc, args[0]);
    _instance.exports["log"](_s0[0], _s0[1]); }`
  * Return `_exports` with non-enumerable `_instance` for JSPI.

This is the target output shape per host-import binding in a
Phase 2 transpile emitter — but multiplied across every core
module in a composed component + wired to the component-level
canonical ABI at boundaries.

### 1.3 What a composed component looks like — inflect.adopt.wasi-nn-ort-webgpu

Sizes measured against
`target/wasm32-wasip1/release/inflect.adopt.*.wasm`:

| Artifact | Size | Shape |
|---|---:|---|
| `inflect.adopt.wasi-nn-ort-webgpu.wasm` | 14.8 MB | Composed component (wac-plug output before transpile packaging) |
| `inflect.adopt.wasi-nn-ort-webgpu.transpiled.wasm` | 16.7 MB | + embedded `wasmcm_runtime_guest.wasm` cdylib bytes |
| `inflect.adopt.wasi-nn-tvm-webgpu.wasm` | 21.2 MB | Composed component (TVM provider) |
| `wasi-nn-ort-smoke.runtime.wasm` | 15.0 MB | Smoke smoke (single ORT model) |
| `wasi-nn-smoke-hybrid.runtime.wasm` | 21.5 MB | Hybrid smoke (TVM + ORT) |

For Phase 2 the recommended pilot target is
**`wasi-nn-ort-mobilenet-smoke`** (see `compose-runtime.sh`
`PROVIDER=wasi-nn-ort-mobilenet-smoke` branch) — smallest realistic
end-to-end workload that exercises the full ORT-provider stack,
runs standalone via wasi:cli/command (already runs under
`browser-webgpu-host` without the runtime-guest), and has an
established argmax=470 correctness gate.

The composed component embeds:
- **~10-15 core wasm modules** (`Payload::ModuleSection` entries)
  — the wac-plug output stitches together inflect_component +
  inference_provider_ort + wasi-rs shim stack + browser-wit
  adapter modules. Actual count needs a `wasm-tools component
  wit` inspection pass; scoped in §2.1 below.
- **~50-100 canonical-ABI adapter core modules** — one per
  interface boundary. Small (~1-5 KB each). Generated by wac
  during composition; wit-js-bindgen's Phase 2 emitter must
  either re-emit these or wire them through unchanged.
- **~5-10 imported interfaces** — `wasi:cli/*`, `wasi:io/*`,
  `wasi:filesystem/*`, `browser:webgpu@0.8.0`, plus the
  ORT-specific `host:onnx-runtime@0.1.0`.

### 1.4 wasm-cm decompose vs Phase 2 emitter — what's shared vs distinct

`wasmcm-decompose` (~/git/wasm-cm/crates/wasmcm-decompose/src/lib.rs):
- **What it does:** walks a component, extracts every top-level
  `ModuleSection`, writes them as content-hash-addressed sidecar
  files, produces a `manifest.json` mapping hash → path, and
  emits a stripped `.wasm` with the module sections replaced by
  a custom section recording each removed module's offset + hash.
- **What it does NOT do:** emit any JS. The stripped output is
  still consumed by the runtime-guest — decompose is a packaging
  optimization for hosts that ban dynamic `new WebAssembly.Module`.
- **What Phase 2 borrows:** the wasmparser-based section walk. The
  module-extraction logic is the same first-pass work Phase 2 needs.

Phase 2 could either:
(a) **Reuse `wasmcm-decompose` as a Cargo dep** and consume its
    manifest as the component-decomposition input. Adds a
    wasmcm-decompose dep on wit-js-bindgen; keeps the decompose
    logic in one place. Trade-off: creates a wit-js-bindgen →
    wasm-cm dep, which the current wit-js-bindgen deliberately
    avoids (see `Cargo.toml` — only wit-parser + clap + anyhow +
    heck + indexmap).
(b) **Reimplement the section walk in wit-js-bindgen** using
    wasmparser directly (~200-300 LOC). No cross-repo dep. Keeps
    wit-js-bindgen self-contained. Recommended for E2a.

Recommend (b) — wit-js-bindgen's design principle is minimal
dependencies, and the section-walk code is small.

### 1.5 Prior-art shape reference — the jco output at scratchpad/jco-out

The pre-adopt jco output for the ORT MobileNet workload survives
at `scratchpad/jco-out/`:
- `ort_mnv2.js` — 21,846 LOC. The generated JS orchestration
  module. Imports from `@bytecodealliance/preview2-shim/*` for
  WASI stubs; imports from `browser:webgpu/gpu` for the WebGPU
  interface.
- `ort_mnv2.core.wasm` — 14.2 MB. The ORT engine core module
  extracted from the composed component.
- `ort_mnv2.d.ts` — 21 LOC. Public API surface.
- `interfaces/` — one `.d.ts` per WIT interface (browser-webgpu
  types, wasi-cli-*, wasi-filesystem-*, wasi-io-*, etc.).

**This is the reference shape Phase 2 must reproduce** — not
verbatim, but structurally: a top-level `.js` module that imports
host shims and orchestrates multi-module instantiation, plus one
`.d.ts` per interface. Phase 2 does not depend on jco or run jco
— it uses jco's output only as an "existence proof" that the
shape works.

Phase 2 output can differ from jco in three deliberate ways:
1. **No `@bytecodealliance/preview2-shim` dep.** Phase 2 pulls
   WASI shims from `@tegmentum/wasi-polyfill` (already used by
   wasmos-browser). Preserves the wasmos ecosystem constraint.
2. **JSPI-aware.** jco emits sync stubs by default; Phase 2
   should emit the `--async-imports` shape natively where the
   host handler is inherently async (see wit-js-bindgen's
   `AsyncImports` machinery — already in place).
3. **Cognition-lane-only optimizations.** e.g., inline the
   host:webgpu handler dispatch instead of going through a
   generic router; Phase 2 knows exactly which imports are on
   the hot path and can specialize.

---

## 2. Phase 2 architecture

### 2.1 Sub-phase decomposition

**E2a — Component walker + shape audit (1-2 weeks)**

Deliverable: `wit-js-bindgen inspect <component.wasm>` command
that prints:
- Every core module's index + size + import list + export list.
- Every canonical-ABI adapter module's role (which interface
  boundary it bridges).
- Every top-level component import / export.
- Every instance / alias in the component-section tree.

Rationale: Phase 2 cannot emit correct multi-module orchestration
without a mental model of what the composed component contains.
The inspect command is that mental model, machine-readable, and
becomes the input format for E2b's emitter.

LOC: ~300-400 in `src/emit/inspect.rs` (or `src/component/`).

**E2b — Canonical-ABI adapter emission, hot-path shapes
(2-3 weeks)**

Deliverable: `wit-js-bindgen --role transpile <component.wasm>
--out <dir>` for the shape subset covering the ORT / TVM adopt
lanes' hot crossings:
- Scalar primitives (bool, s8..u64, f32/f64, char, string).
- `list<u8>` (the WGPU buffer-write hot path).
- Records with only scalar fields.
- Options / results wrapping the above.

Non-goal (E2c's problem): variant, string in aggregate
positions, `list<T>` for T ≠ u8, records with nested records
or aggregates, resources.

Output shape:
```
<out>/
  <world>.mjs         — top-level orchestration module
  <world>.d.ts        — public API surface
  core/
    m0.wasm           — first core module (deduped by SHA-256)
    m1.wasm           — second core module
    ...
    adapters/
      a0.wasm         — canonical-ABI adapter module 0
      a1.wasm         — canonical-ABI adapter module 1
      ...
  interfaces/
    <pkg>-<iface>.d.ts  — per-interface types
```

LOC: ~800-1100 in `src/emit/transpile.rs` + resource-independent
adapter-wiring logic in `src/emit/multi_module.rs`.

**E2c — Aggregate-shape coverage (2-3 weeks)**

Deliverable: E2b's shape subset extends to cover every WIT type
constructor that appears in cognition's shipped variants.
Phase 2 uses cognition's WIT surface as the coverage bar; upstream
completeness is out of scope.

LOC: ~400-600 (extends E2b's transpile.rs).

**E2d — Resource handle-table wiring (1-2 weeks)**

Deliverable: `own<T>` and `borrow<T>` handles across component-
component canonical-ABI boundaries. jco's handle-table
discipline is the reference; the wit-js-bindgen runtime-guest
emitter's `_makeHandleTable` primitive is already a solid
building block.

LOC: ~200-300.

**E2e — Cognition pilot (1-2 weeks)**

Deliverable: `wasi-nn-ort-mobilenet-smoke.runtime.wasm` runs
end-to-end via the Phase 2 output. Correctness gate: argmax=470
on the smoke corpus. Bench measurement: warm inference median
vs runtime-guest lane on matched load band.

Cognition-side work:
- `scripts/compose-runtime.sh`: add
  `--emit-transpile` branch that runs
  `wit-js-bindgen --role transpile` after wac plug.
- `web/src/runtime/`: parallel loader
  (`bootTranspiledFromUrl(url)`) that consumes the transpile
  output instead of the runtime-guest cdylib.
- Env-var toggle `INFLECT_ADOPT_TRANSPILE=1`.
- Preserve runtime-guest path as fallback.

LOC: ~200 cognition-side.

### 2.2 Where Phase 2 uses existing wit-js-bindgen substrate

Phase 2's transpile emitter is **NOT** a rewrite of the consumer
emitter — it composes with it. The per-boundary marshaling that
consumer role emits today is exactly what Phase 2 needs at each
inter-module seam. Phase 2's new code is:
- Component-section walker (wasmparser).
- Multi-module instantiation orchestrator (emits
  `WebAssembly.instantiate` per module + wires exports of one
  module as imports of another).
- Per-boundary canonical-ABI marshaling — reuses `emit/js.rs`
  per-interface generation.
- Handle-table plumbing across module boundaries — reuses
  `emit/js.rs` primitives, adds cross-module coordination.

Rough LOC split:
- New Phase 2 code: ~1500-2000 LOC.
- Reused from existing `emit/js.rs`: ~1500 LOC (per-crossing
  marshaling primitives) unchanged.
- Reused from existing `emit/runtime_guest.rs`: ~500 LOC
  (handle-table primitives, resource lifecycle).

### 2.3 Deliberate non-goals

The following are Phase 2 non-goals per the parent-plan constraints:
- **Runtime component swap.** The transpile output is baked at
  build time; swapping a provider means rebuilding. Cognition
  already build-composes 6+ variants — no runtime-swap use case.
- **Cloudflare-Workers-style embedders.** The transpile output
  uses `new WebAssembly.Module()` at boot; embedders that ban
  it stay on the runtime-guest lane (unchanged).
- **Wasm-cm ADR-009 default change.** Phase 2 ships as
  cognition-opt-in via env-var. Upstream wasm-cm keeps its
  no-per-component-transpile default.
- **jco parity as a spec.** Phase 2 targets cognition's WIT
  surface + hot-path shapes. Comprehensive jco parity is a
  wit-js-bindgen future concern, not Option E's goal.

---

## 3. Correctness gates

Discipline pattern per `perf-mitigation-plan.md` §4.6 (G16 —
correctness before perf).

**Per-shape gate (E2b, E2c):**
Every WIT type constructor in Phase 2's coverage set must round-
trip through a snapshot test: encode → decode via transpile
output vs the same encode → decode via runtime-guest path. Byte-
identical result required. Fails hard on drift.

Test infrastructure already in place at
`wit-js-bindgen/tests/expected/` — Phase 2 adds
`transpile/<fixture>/` variants next to the existing
`runtime-guest/` and `consumer/` snapshots.

**End-to-end gate (E2e):**
`wasi-nn-ort-mobilenet-smoke.runtime.wasm` under the Phase 2
loader must produce argmax=470 on all N iterations of the smoke
corpus. Same bit-exactness requirement as the runtime-guest
lane, matched fixture (`mobilenetv2-12.onnx` +
`mobilenetv2_sample.bin`).

**Bench gate (E2e post-correctness):**
Warm inference median for the Phase 2 path must be lower than
the runtime-guest path by at least 200 ms on a matched load
band (this is the ~1.9× floor from the parent plan; less than
that suggests the emitter has left interpreter-level dispatch
in place somewhere). Perf gate is CONDITIONAL on correctness
gate green.

**Anti-fabrication gate:**
The bench must be a fresh subprocess-per-iter (per
`perf-mitigation-plan.md` §current baselines). No in-process
warm methodology — that would inflate Phase 2's apparent win
relative to runtime-guest's cold session_create tax.

---

## 4. Phase 1 investigation delta vs parent plan

**Parent plan projected 1.9-7.5× warm-inference reduction.**
Phase 1 did NOT re-verify this projection. The projection is
derived from `ort-session-run-1.94s-investigation.md` L796:
*"Node+JSPI direct (jco + Dawn, pre-cognition-adopt) —
DEPRECATED — 187 ms Session.Run"*. That measurement:
- Predates the current load-band discipline (25× multiplier
  documented in `perf-mitigation-plan.md` §Current baselines).
- Was under a different bench methodology (in-process warm vs
  the current subprocess-per-iter default).
- Was against a pre-Option-B baseline (~1912 ms), not the
  current post-Option-B baseline (~1012 ms).

**Honest re-projection:**
- Under current subprocess-per-iter methodology, the runtime-
  guest lane is ~1012 ms warm median (see cross-provider-
  shootout §7).
- The 187 ms pre-adopt jco number, if it survives load-band
  inflation (an open question), lands the Phase 2 output at
  ~200-500 ms warm median.
- That's a **~2-5× reduction**, not the 7.5× projected. Still
  material — closes the JS ecosystem gap from 71-133× to
  ~15-40×, per the parent-plan §Option E performance-ceiling
  argument.

**Recommended calibration bench** (executable in ~2 hours before
Phase E2 starts):
Reproduce the pre-adopt jco number on the same Node/hardware/
model config as the current post-Option-B baseline. If the
number reproduces to within 2× (i.e. 187 ms → 400 ms is
acceptable; 187 ms → 800 ms indicates the win compressed
significantly), Phase 2 goes forward. If not, revisit the
option ranking per parent-plan §Risks R4.

**Phase 1 does NOT execute this calibration** — it's a bench
work item, not an investigation one. Handed to Phase E1 pickup.

---

## 5. Handoff — what Phase 2 pickup needs

**Repo access:**
- `~/git/wit-js-bindgen/` — main branch, no divergence expected
  during Phase 2 development beyond the E2 feature branch.
- `~/git/wasm-cm/` — reference for `wasmcm-decompose` section-walk
  logic. No wasm-cm changes needed for Phase 2.
- `~/git/cognition/` — E2e integration work only.

**Read-first docs:**
1. This doc (Phase 1 handoff) — Phase 2 mechanical scope.
2. `wasmcm-interpreter-replacement-plan.md` §Option E — the design
   frame.
3. `ort-session-run-1.94s-investigation.md` L796+ — the 7.5×
   number's provenance.
4. `~/git/wit-js-bindgen/README.md` — the three-role model that
   Phase 2 adds `Role::Transpile` as a fourth to.
5. `~/git/wit-js-bindgen/src/emit/js.rs` — the consumer-role
   emitter Phase 2 reuses.
6. `~/git/wasm-cm/crates/wasmcm-decompose/src/lib.rs` —
   section-walk reference.

**Reference artifacts:**
- `scratchpad/jco-out/ort_mnv2.js` — jco reference shape, do not
  ship as-is (jco is banned per parent-plan constraint), read
  for structure only.

**Recommended E2 first-week plan:**
- Day 1-2: E2a component walker on
  `target/wasm32-wasip1/release/wasi-nn-ort-mobilenet-smoke.runtime.wasm`.
  Produce the module + adapter inventory. Publish as a scratchpad
  file.
- Day 3: E1 calibration bench (2h) — pre-adopt jco output at
  `scratchpad/jco-out/` runs vs current runtime-guest baseline.
  Records honest ceiling under current methodology.
- Day 4-5: E2b emitter skeleton — scalar + `list<u8>` shape
  coverage for the mobilenet-smoke fixture only. Verifies the
  approach compiles and runs end-to-end for a hot-path subset.

**First-week exit criterion:** `wasi-nn-ort-mobilenet-smoke.runtime.wasm`
loads and runs one inference through Phase 2's E2b output, even
if slower than runtime-guest (perf is E2e's problem). Correctness
gate green (argmax=470). Any drift blocks E2c until root-caused.

---

## 6. Risks specific to Phase 2 (additive to parent-plan §9)

**R-E2.1 — Component-section semantic complexity.**
The composed component tree includes not just `Module` sections
but `Component`, `ComponentInstance`, `ComponentAlias`,
`CoreType`, `ComponentType` sections. Phase 2's walker must
handle all of them correctly, not just extract raw core modules.
The wac-plug output nests components multiple levels deep for
some variants. **Mitigation:** E2a inspect command builds an
explicit mental model before E2b emits anything. Any structural
shape not handled by the inspect command is a Phase 2 blocker,
not a runtime error.

**R-E2.2 — Canonical-ABI adapter roundtrip drift.**
The canonical-ABI adapters in the composed component are already
wac-emitted. Phase 2 has a choice: consume them as-is (embed the
adapter modules unchanged in the output) or re-emit them from
the WIT signatures. Consuming as-is is safer (bit-identical to
wac's output); re-emitting risks introducing subtle drift.
**Mitigation:** E2b consumes adapters as-is. E2c revisits if
re-emission would produce measurably smaller output.

**R-E2.3 — Handle-table cross-module coordination.**
`own<T>` / `borrow<T>` handles crossing multiple module
boundaries need a single source of truth per resource type. jco
tracks this via top-level module-scope tables per resource.
Phase 2 must do the same, but must also coordinate with the
JS-side host handlers (e.g., WebGPU device / buffer handles are
issued by the Dawn binding, not by the wasm side). **Mitigation:**
E2d is scoped as its own week specifically because the failure
mode here is subtle correctness bugs, not obvious crashes.

**R-E2.4 — Preview2-shim shape divergence.**
jco imports from `@bytecodealliance/preview2-shim/*`. Phase 2
imports from `@tegmentum/wasi-polyfill`. The two shim libraries
may not have byte-identical semantic behavior on edge cases
(e.g., `wasi:filesystem/preopens` root discovery, `wasi:io/error`
propagation across polls). **Mitigation:** E2e's correctness gate
(argmax=470) catches large drift; per-interface snapshot tests
in E2b/E2c catch shape drift. Any residual comes out under
integration.

**R-E2.5 — Bundle size growth.**
Runtime-guest lane ships one 1.9 MB wasmcm_runtime_guest.wasm
shared across all variants. Phase 2 output is per-variant, no
sharing. Cognition ships 6+ variants; total ship weight grows.
Mitigation: E2e bench includes bundle-size delta as a reported
number, not just perf. If bundle growth exceeds 3× (~50 MB
total), consider variant subsetting (ship only 2-3 hot
variants under Phase 2, rest stay on runtime-guest).

---

## 7. What Phase 1 explicitly did NOT do

- **Did not modify wit-js-bindgen source.** The plan step 4
  ("Implement — New emitter in wit-js-bindgen") assumed a
  4-6h Phase 1 could produce a functional emitter stub. Actual
  audit showed the emitter requires component-tree walking,
  canonical-ABI cross-module wiring, handle-table coordination
  — all multi-day work items. A stub without design would mis-
  shape Phase 2. Phase 1 output is the design; Phase 2 writes
  the code.
- **Did not run a calibration bench.** The pre-adopt jco
  baseline reproduction (parent plan §Phase E1) is a 2h work
  item scoped for Phase 2's day 3.
- **Did not modify cognition source.** No compose-runtime.sh
  branch, no loader dual-path — those are Phase E2e work.
- **Did not touch wasm-cm.** Option E is cognition-opt-in;
  upstream wasm-cm has no work here.
- **Did not benchmark the existing consumer-role bindings vs
  the runtime-guest bindings.** The existing consumer emitter
  only handles single core modules; no cognition workload
  ships as a single core module, so there's no apples-to-
  apples benchmark to run. The per-crossing cost differential
  argument comes from the pre-adopt jco measurement in prior
  investigation, not from a wit-js-bindgen synthetic bench.

---

## 8. Cross-refs

**Cognition:**
- `perf-mitigation-plan.md` §Mitigation status ledger L179-184 —
  points at parent plan; parent plan points at this doc for
  E2 mechanical scope.
- `wasmcm-interpreter-replacement-plan.md` §Option E, §Phase E1-E5
  — the design frame. This doc supplies E2's decomposition.
- `ort-session-run-1.94s-investigation.md` §Comparison L784-834 —
  the 7.5× number.
- `cross-provider-shootout.md` §7 — the industry baseline that
  motivates Option E's ceiling argument.

**wit-js-bindgen (upstream — same-org, coordinate):**
- `README.md` L1-95 — three-role model. Phase 2 adds a fourth
  role.
- `src/emit/js.rs` — consumer-role emitter Phase 2 reuses per-
  boundary.
- `src/emit/runtime_guest.rs` — handle-table primitives Phase 2
  reuses.
- `src/emit/mod.rs` — Ctx / IfaceGroup / ResourceInfo builders
  Phase 2 reuses.
- No changes needed to wasm-cm.

---

## 9. Provenance

- **2026-08-13** — Phase 1 investigation. Auditor: cognition
  agent (opus 4.7) under the parent-plan §Option E scope. No
  code changes landed. Deliverable is this doc + a request to
  Phase 2 pickup to consume it as the E2 mechanical spec.
- **Confidence:** HIGH on the mechanical audit of wit-js-bindgen
  and wasm-cm's existing state. MEDIUM on the E2 LOC + calendar
  estimates (7-12 weeks / 2650-3250 LOC — refined from parent
  plan's 6-8 weeks / 1500-2500 LOC by including test corpus,
  CLI plumbing, and cognition integration in the total).
  MEDIUM-LOW on the 1.9-7.5× ceiling projection until E1
  calibration bench executes (parent plan §Risks R4).
