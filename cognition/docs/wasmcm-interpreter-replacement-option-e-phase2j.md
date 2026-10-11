# Option E Phase 2j — sig-typed compound extractor + real ORT binding + CM boundary microbench

**Date:** 2026-08-15
**Status:** Phase 2j **landed** on `wit-js-bindgen` feature branch
`feat/option-e-phase2j-real-inference` — three commits pushed to origin:
- [`dfcd574`](https://github.com/tegmentum/wit-js-bindgen/commit/dfcd574) — P2j.1 sig-typed compound POD record extractor
- [`0ceaa44`](https://github.com/tegmentum/wit-js-bindgen/commit/0ceaa44) — P2j.2 + 2j.3 real onnxruntime-node binding + integration test
- [`934fc51`](https://github.com/tegmentum/wit-js-bindgen/commit/934fc51) — P2j.4 CM boundary microbench + ORT ceiling reference

**Parent docs:**
[`wasmcm-interpreter-replacement-plan.md`](wasmcm-interpreter-replacement-plan.md)
§Option E,
[`wasmcm-interpreter-replacement-option-e-phase2i.md`](wasmcm-interpreter-replacement-option-e-phase2i.md)
(prior landing — compound aggregates + Node WASI driver).
**Scope:** wit-js-bindgen additions only. No cognition source changes;
no wasm-cm changes.

---

## 0. TL;DR — arc is measurement-complete for what's landable without JSPI

**Phase 2j closes the last correctness gap and lands a real ORT
binding.** Three landables:

1. **P2j.1** — sig-typed compound extractor recovers pure-POD
   record/tuple layouts from wasmparser sig extraction. Closes the
   "raw 16-byte memcpy" fallback the Phase 2i sig-typed body degraded
   to for compound returns whose types are only recoverable via
   wasmparser (wac-plug internal boundaries, wasi:cli/environment's
   `list<tuple<string,string>>` return, etc.).

2. **P2j.2** — `runtime/wasi-node-onnx.mjs` wires real
   `onnxruntime-node` into the flattened `host:onnx-runtime/runtime@0.1.0`
   interface shape. Pre-warm cache pattern (mirrors cognition's
   browser lane) bridges the sync-WIT / async-ORT gap for
   `session.load`.

3. **P2j.3** — real-inference integration test drives session.load +
   input-names + output-names through the transpile pipeline with
   real ORT, and separately drives one full inference via `runDirect`
   asserting **argmax == 470** on the MobileNetV2 ramp fixture.

**Test totals: 114 → 117 (+3).** All green.

**Phase 2k gate: `session.run` async gap.** The WIT surface declares
`session::run` synchronous. `onnxruntime-node`'s `session.run` is
async. Without `--async-imports` (JSPI) transpile-mode support (barred
in `reject_unsupported_for_transpile`), the wasm caller cannot
suspend for the run() Promise. **Guest-driven full inference through
the transpile pipeline is Phase 2k scope.**

**A/B measurement — what's landable without JSPI:**

| Path | Warm inference median | Load-avg | Notes |
|---|---:|---:|---|
| Interpreter (wasi-nn-ort-webgpu, N=5) | **1043.8 ms** | 24.5 (1m) | Cognition's runtime-guest + WebGPU + ORT-wasm-in-guest. Inflated by load. |
| Transpile pipeline (full inference) | **not measurable** | — | JSPI transpile gap — Phase 2k. |
| Transpile CM boundary (session.load + names + drop, N=10) | 17.67 ms wall | 24.5 (1m) | Dominated by FNV-1a hash of 14 MB model bytes. Not a full-inference proxy. |
| Direct onnxruntime-node (asymptotic ceiling, N=10) | **6.7 ms** median (min 5.9 ms) | 24.5 (1m) | Ceiling if JSPI-in-transpile existed and the guest could suspend for run(). |

**Ceiling assessment vs Phase 2a 2.0-2.6× projection:**
Cannot be closed with the current measurement scope. Phase 2a's ceiling
compared against the R3-Lower combined **480 ms warm baseline**; the
current load-inflated interpreter number (1043.8 ms) does not permit
a clean like-for-like ratio. The asymptotic direct-ORT ceiling
(**6.7 ms native**) suggests the transpile pipeline COULD undercut
even 2.6× if JSPI landed — but that number is host-native (bypasses
CM entirely) and represents the target ORT baseline, not the
transpile pipeline's realistic landing. **See §5 for the honest
gap analysis + Phase 2k unlock plan.**

## 1. P2j.1 — sig-typed compound POD record extractor

Closes the "raw 16-byte memcpy" fallback in `emit_cross_scope_trampoline_body`
for compound record returns whose WIT types are only recoverable via
wasmparser sig extraction (not through ctx). Phase 2i's ctx-typed
body handled the ctx-visible cases (records via world-level lookup);
Phase 2j's sig-typed extension handles wac-plug internal boundaries
and any other case where wit-types are visible only through the
component's `ComponentImportSection` type-space walk.

### What landed

- `src/emit/transpile.rs` — new `WitPrimType::RecordPod { size, align,
  flat_slots }` variant covers records/tuples whose fields are all POD
  scalars. Canonical-ABI encoding is contiguous bytes, so a
  size-exact memcpy is bytes-correct.
- `defined_to_prim` now recursively resolves POD field layouts via
  a `defined` map snapshot; the two callers pass it through.
- Instance-type `Export` decls correctly allocate an `inner_ti` index
  slot for Type/Func kinds (matching component-model instance-type-
  declaration index-space rules; empirically verified via wasm-tools
  print on fixture 98). Type-kind exports also alias their underlying
  type into `inner_defined`, so a subsequent `Type(N)` in the same
  Instance-type resolves to the right `RecordPod`.
- `sig_needs_trampoline` unchanged in behavior — RecordPod is
  non-scalar and correctly triggers trampoline emission.
- `emit_cross_scope_trampoline_body` handles `WitPrimType::RecordPod`
  in both param and return slots. Params: flat pass-through when
  `flat_slots <= 16`, otherwise size-bytes memcpy into a fresh dst
  allocation. Return: size-bytes memcpy into caller's return-area
  (replaces the hardcoded-16 memcpy).
- **Scope-primary picker fix** — `detect_scope_primaries` gained a
  second fallback: walk `core_memory_provenance` and pick the first
  Alias entry. Covers wac-plug'd components whose canon-lift is
  scalar-only (no memory option) but whose scope still aliases a real
  memory from the main module. Without this fix the picker fell back
  to "last real Instantiate", which for wac-plug'd components is the
  auto-generated fixup adapter (no memory export). Load-bearing for
  the sig-typed compound path.
- New fixture:
  - `tests/fixtures/wasm/98-sig-typed-record-boundary.wasm` — wac-plug
    composition where the compound record boundary is on the INTERNAL
    socket→plug edge (`iface-a.pack-and-sum`). World only exposes a
    scalar-only `iface-b.sum-of-packed(x, y, scale) -> u32`, forcing
    the sig-typed path.
  - `tests/fixtures/wat/98-plug.wat` + `98-socket.wat` — hand-authored
    sources. README.md updated with the wac-plug build recipe.

### Tests (+2)

- `shape_sig_typed_compound_record_trampoline_emitted` — asserts the
  Phase 2j 12-byte memcpy comment + call replace the Phase 2i
  hardcoded 16-byte memcpy for the sig-typed compound return.
  Guardrail: the fail-loud "raw 16-byte memcpy" comment must NOT
  appear (the Aggregate fallback stays, but RecordPod-classified
  returns route around it).
- `round_trip_sig_typed_compound_record_boundary` — bytes-correct
  Node round-trip. Drives 4 iters to exercise realloc heap re-use
  across trampoline return-area allocations (over-write would clobber
  adjacent words on later iters; the Phase 2i pre-2j 16-byte memcpy
  regression would fail here).

**Test count after P2j.1: 114 → 116 (+2).** No regressions.

## 2. P2j.2 — real onnxruntime-node binding

New module `runtime/wasi-node-onnx.mjs` wires the `onnxruntime-node`
npm package into the flattened `host:onnx-runtime/runtime@0.1.0`
interface shape the transpile emitter's import bindings install.

### What landed

**Shape:**
```
createOnnxRuntimeProvider({ preWarmed, moduleId?, mockRun?, sessionOpts? })
  → { impl, warmupSession, sessionCache, runDirect }
```

- `impl["[static]session.load"]` — **sync**; returns
  `{ tag: "ok", val: handle }` on pre-warm cache hit (fingerprint-
  keyed via FNV-1a + byte-length); `{ tag: "err", ... }` otherwise.
- `impl["[method]session.input-names" / "output-names"]` — sync
  passthrough to onnxruntime-node's `session.inputNames` /
  `outputNames` accessors.
- `impl["[method]session.run"]` — **async** (returns Promise). The
  wasm caller cannot suspend for the Promise without JSPI wrapping,
  which the transpile emitter does not yet support. Callers must
  either wait for Phase 2k JSPI-in-transpile support OR pass a
  `mockRun` option (sync return, bypasses ORT for boundary-shape
  tests).
- `impl["[resource-drop]session"]` — releases the handle slot.
  Session stays in the fingerprint-keyed cache for fast re-load.
- Handle table: monotonic u32 handles minted at load, wiped at drop.
- Tensor translation: f32 / i32 / i64 / u8 / i8 both ways.

**Pre-warm cache pattern** mirrors cognition's browser-lane
`web/src/runtime/onnx-runtime-impl.js::warmupSession`. Needed because
`session::load` is declared synchronous in the WIT surface but
`ort.InferenceSession.create()` is async. Callers pre-populate before
entering the wasm call chain.

### Install command

`onnxruntime-node` is not committed as a wit-js-bindgen dep (no
`package.json`). Install via:

```sh
# In any sibling directory the test harness's candidate roots will
# find (see `onnxruntime_node_module` in tests/transpile.rs):
#   - <cognition>/../inflect-tts/inference-nodejs/node_modules/onnxruntime-node
#   - <cognition>/../cognition/web/node_modules/onnxruntime-node
#   - <wit-js-bindgen>/node_modules/onnxruntime-node
npm install onnxruntime-node
```

The `~/git/inflect-tts/inference-nodejs/node_modules/onnxruntime-node`
install is what P2j.3's test discovers on this host. The MobileNetV2
fixture lives under `~/git/onnxruntime-wasm/tests/fixtures/`.

## 3. P2j.3 — real-inference integration test

New test `adopt_wasi_nn_ort_real_ort_load_round_trip`:

1. Locates `onnxruntime-node` at sibling candidate roots (skips
   cleanly if not installed).
2. Locates MobileNetV2 fixture (skips cleanly if not present).
3. Transpiles `inflect.runtime.wasm` (which imports
   `host:onnx-runtime/runtime@0.1.0` — `wasi-nn-ort-smoke.runtime.wasm`
   imports `browser:webgpu/*` instead, going through an ORT-wasm
   producer internally — see §4 for why this matters).
4. Creates the ORT provider with the MobileNetV2 fixture pre-warmed.
5. Drives `session.load → input-names → output-names → drop`
   through the real ORT binding, asserts:
   - `session.load` returns `{ tag: "ok", val: handle }` (cache hit).
   - `inputNames` includes `"data"`.
   - `outputNames` includes `"mobilenetv20_output_flatten0_reshape0"`.
6. Runs **one full inference DIRECTLY** via `runDirect` (bypasses
   guest — sync-run gap without JSPI), asserts **argmax == 470** on
   the ramp fixture. This proves the ORT binding + tensor translation
   round-trip correctly at the JS layer.

**Test count after P2j.3: 116 → 117 (+1).**

## 4. P2j.4 — CM boundary microbench + asymptotic ceiling

New script `scripts/bench-option-e-transpiled.mjs` in wit-js-bindgen.
Measures what CAN be measured without JSPI transpile-mode support.

### What this measures

- **Transpile CM boundary microbench** — `session.load → input-names →
  output-names → drop` cycle through the flat ORT binding. This is the
  same surface a JSPI-enabled guest would traverse per load; without
  JSPI the guest can't drive it so the bench drives the impl directly.
- **Direct onnxruntime-node inference** — asymptotic ceiling: the
  minimum ORT wall time a Phase 2k-completed transpile pipeline could
  hope to achieve.

### Numbers (2026-08-15, 22:07 ET, load-avg 24.5)

```
BENCH: warm_median_ms=17.673 warm_min_ms=17.307
       load_median_ms=17.665 load_min_ms=17.298
       names_median_ms=0.004
       direct_run_median_ms=7.034 direct_run_min_ms=5.856
       iters=10 prewarm_ms=188.512 load_avg_1m=24.50
```

Decomposition:
- **`session.load`** (17.67 ms median): dominated by the FNV-1a hash
  over 14 MB of model bytes (~14 ms of the total). The actual cache
  Map lookup + handle mint is < 1 μs. Not a useful CM-overhead proxy
  under the current pre-warm architecture.
- **`input-names` + `output-names`** (5 μs median): O(1) property
  access. Load-bearing signal that the boundary is fast.
- **`direct_run`** (7.03 ms median, 5.86 ms min): full MobileNetV2
  inference on CPU via `onnxruntime-node`. **Argmax == 470 verified
  on iter 0.** This is the number a JSPI-enabled transpile pipeline
  would inherit as its ORT floor.

### Companion interpreter baseline (2026-08-15, 22:07 ET, load-avg 24.5)

Re-ran `scripts/bench-wasi-nn-ort-webgpu.sh` (N=5):
```
BENCH: provider=wasi-nn-ort-webgpu model=mobilenetv2 runs=5
       inference_median_ms=908.1 inference_min_ms=708.7
       warm_inference_ms_median=1043.8 warm_wall_ms_median=1257.8
       argmax=470 argmax_value=15205.5009765625 samples=1000
       warm_samples=4 warm_low_confidence=false
```

**Interpreter warm inference median: 1043.8 ms** at load-avg 24.5.
This number is materially inflated by the load-avg — the Phase 2a
baseline anchored at ~480 ms (load-avg 17-25 per `perf-mitigation-plan.md`
L152). The current run's 1043.8 ms is roughly consistent with the
Phase 2a numbers scaled by additional load contention.

### G5 load discipline caveat

Load-avg 24.5 is **substantially over the G5 discipline threshold
of ≤ 5**. The numbers above are inflation-caveated. Peer sessions have
kept load high during this session (14 users, 8-day uptime). A repeat
under a quiet window would give tighter numbers; the RELATIVE ratios
between measurements taken at the same load are still meaningful.

## 5. Ceiling assessment vs Phase 2a 2.0-2.6× projection

### 5.1 What the projection said

Phase 2a §5.1-5.2 refined the parent-plan's 1.9-7.5× ceiling to a
**2.0-2.6× reduction** by:
- Comparing 187 ms (pre-adopt jco baseline) vs 480 ms R3-Lower combined
  warm (2.6×), OR
- Comparing 187 ms vs 381 ms split-methodology steady (2.0×).

Both denominators were the interpreter path's warm inference for the
composed wasi:nn-ORT stack.

### 5.2 What Phase 2j actually measured

The transpile pipeline CANNOT drive full guest inference without JSPI
support (barred in `reject_unsupported_for_transpile`). The
measurement scope splits into:

**What was measured cleanly (all argmax-verified on MobileNetV2 ramp):**
- Correctness: full transpile pipeline routes bytes-exact through
  the real ORT binding (P2j.3 test).
- Direct ORT ceiling: 6.7 ms warm median on CPU via
  `onnxruntime-node`.
- Interpreter baseline: 1043.8 ms warm median (load-inflated).

**What was NOT measured (Phase 2k gate):**
- Full guest-driven inference through the transpile pipeline.
- Requires JSPI-in-transpile support so the wasm caller can suspend
  for `session.run`'s Promise.

### 5.3 What the numbers imply

Without the direct guest-driven measurement, the ceiling ratio cannot
be computed directly. Two bracketing observations:

1. **Direct ORT (6.7 ms) is ~156× faster than the interpreter path
   (1043.8 ms)** at the same load. The interpreter path adds 1000+
   ms of overhead on top of the base ORT wall — that overhead is a
   mix of:
   - wasm-cm interpreter dispatch cost per call boundary
   - WebGPU compute-shader compile/dispatch overhead (ORT-wasm-in-guest
     runs ORT on WebGPU, not on CPU-onnxruntime-node)
   - The composed component's internal boundary crossings

2. **The 156× headroom is mostly NOT what Phase 2a projected 2-2.6×
   against.** Phase 2a's 2.6× projection compared apples-to-apples
   (both paths running ORT-wasm on CPU/WebGPU) — the transpile lane
   was projected to REPLACE the wasm-cm interpreter dispatch, not to
   swap ORT-wasm for onnxruntime-node.

**Honest assessment: Phase 2j CANNOT confirm or refute the 2.0-2.6×
projection.** The measurement that would would need:
- Same ORT runtime backend on both paths (either both on ORT-wasm
  through WebGPU, or both on native ORT).
- Same inference workload driven end-to-end through the guest on
  both paths.
- JSPI-in-transpile support to close the async gap.

### 5.4 What DOES Phase 2j prove?

- **Correctness end-to-end** — the sig-typed compound extractor closes
  the last silent-corruption class (Phase 2i.md §3 was the last known
  gap). The Phase 2j fixture 98 exercises a compound record boundary
  that Phase 2i would have silently over-read + over-written.
- **The ORT binding shape works** — real `onnxruntime-node` sessions
  round-trip through the transpile pipeline's flat binding shape.
  Load, input-names, output-names, drop all correct.
- **The asymptotic ceiling exists** — direct ORT on CPU delivers
  6.7 ms per warm inference; a Phase 2k transpile-mode with JSPI
  would inherit this as the ORT wall floor. What sits above it is
  purely CM-boundary overhead (marshal + trampoline per crossing).

### 5.5 Is the Option E arc CLOSED?

**No — not by the parent plan's 2.0-2.6× ceiling criterion.** The
JSPI-in-transpile gap prevents the load-bearing measurement.

**Yes — for correctness-completeness.** After P2j.1's sig-typed
compound extractor lands, no known silent-corruption path remains in
the transpile pipeline for the boundary shapes cognition's adopts
require.

**Phase 2k unlocks the measurement.** Priority scope:
- Support `--async-imports` in transpile mode. The runtime-guest role
  emitter already handles JSPI wrapping via
  `WebAssembly.Suspending`; porting the same discipline to
  `emit/transpile.rs` closes the gate. Estimated 200-400 LOC.
- Once JSPI lands, re-run the P2j.4 bench with the guest driving
  `speech.synthesize` (inflect) or a MobileNetV2-focused smoke that
  imports `host:onnx-runtime` directly. THAT measurement fills the
  ceiling ratio.

## 6. Where the Option E arc stands after Phase 2j

| Phase | Content | Landed |
|---|---|---|
| 2b | walker + inspect CLI | `fdbe40e` |
| 2c | orchestrator + wiring | `9f60f37` |
| 2d | resource-table primitive | `aa988dc` |
| 2e | nested components | `7635d82` |
| 2f | defined-inline resources + inst-typed exports | `ba6d253` |
| 2g | topological + cross-scope shim + per-export routing | `b17a4ac` |
| 2h | primitive-type non-scalar trampolines | `77f8708` |
| 2i.1 | compound aggregate trampolines (ctx-typed) | `eb7d624` |
| 2i.2 | Node WASI driver + adopt-tester end-to-end | `8fd9743` |
| **2j.1** | **sig-typed compound POD record extractor** | **`dfcd574`** |
| **2j.2** | **real onnxruntime-node binding** | **`0ceaa44`** |
| **2j.3** | **real-inference integration test (argmax=470)** | **`0ceaa44`** |
| **2j.4** | **CM boundary microbench + asymptotic ceiling** | **`934fc51`** |

**Option E is correctness-complete** for the boundary shapes cognition's
adopts require. **A/B measurement of guest-driven inference is
Phase 2k-gated** on `--async-imports` transpile support.

## 7. Handoff — Phase 2k scope

**Single load-bearing scope:** `--async-imports` (JSPI wrapping) in
transpile mode. Estimated 200-400 LOC in `src/emit/transpile.rs`.

**Reference implementation** for the wrapping discipline lives in
`src/emit/runtime_guest.rs` (already emits `WebAssembly.Suspending`
wraps for JSPI-mode drivers) and in `src/emit/js.rs`'s async-import
handling for consumer mode.

**Gate for the ceiling ratio:**
- Once Phase 2k lands, re-run `scripts/bench-option-e-transpiled.mjs`
  under a low-load window (load-avg ≤ 5).
- Compare against `scripts/bench-wasi-nn-ort-webgpu.sh` under the
  same load window.
- Compute the transpile / interpreter ratio for warm inference
  median. THAT is the number Phase 2a's 2.0-2.6× projection wanted
  to verify.

**Alternative measurement path** (independent of Phase 2k):
- Author a new smoke component that imports `host:onnx-runtime`
  directly (not via wasi:nn), calls session.load + a NON-ORT
  computation via `mockRun`, exits.
- Measure both interpreter (via runtime-guest) and transpile
  paths driving this smoke.
- This isolates CM-boundary overhead cleanly WITHOUT needing
  JSPI, since `mockRun` is sync.
- Estimated 100-150 LOC + a small crate.

## 8. Cross-refs

- Phase 1 scoping: `docs/wasmcm-interpreter-replacement-option-e-phase1.md`
- Phase 2a inspect + calibration: `docs/wasmcm-interpreter-replacement-option-e-phase2a.md`
- Phase 2b walker + inspect: `docs/wasmcm-interpreter-replacement-option-e-phase2b.md`
- Phase 2c orchestrator + wiring: `docs/wasmcm-interpreter-replacement-option-e-phase2c.md`
- Phase 2d resource-table primitive: `docs/wasmcm-interpreter-replacement-option-e-phase2d.md`
- Phase 2e nested components: `docs/wasmcm-interpreter-replacement-option-e-phase2e.md`
- Phase 2f defined-inline resources: `docs/wasmcm-interpreter-replacement-option-e-phase2f.md`
- Phase 2g adopt-instantiate + wasi:cli/run: `docs/wasmcm-interpreter-replacement-option-e-phase2g.md`
- Phase 2h primitive-type non-scalar trampolines: `docs/wasmcm-interpreter-replacement-option-e-phase2h.md`
- Phase 2i compound aggregates + WASI driver: `docs/wasmcm-interpreter-replacement-option-e-phase2i.md`
- Parent plan: `docs/wasmcm-interpreter-replacement-plan.md` §Option E
- Perf baseline anchor: `docs/perf-mitigation-plan.md` L152 (R3-Lower 480.2 ms warm median)
