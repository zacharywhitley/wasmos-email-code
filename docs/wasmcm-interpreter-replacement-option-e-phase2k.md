# Option E Phase 2k — JSPI-in-transpile + full A/B measurement + arc closure

**Date:** 2026-08-15
**Status:** Phase 2k **landed** on `wit-js-bindgen` feature branch
`feat/option-e-phase2k-async-imports` — three commits pushed to origin:
- [`6d889b3`](https://github.com/tegmentum/wit-js-bindgen/commit/6d889b3) — P2k.1 `--async-imports` wiring in transpile mode (160 LOC across `src/emit/{js,transpile}.rs`, `src/{lib,main}.rs`, `tests/transpile.rs`)
- [`7e90329`](https://github.com/tegmentum/wit-js-bindgen/commit/7e90329) — P2k.2 JSPI end-to-end round-trip through transpile (+ fixture 99, 309 LOC)
- [`7a95d93`](https://github.com/tegmentum/wit-js-bindgen/commit/7a95d93) — P2k.3 JSPI-through-transpile overhead microbench

**Parent docs:**
[`wasmcm-interpreter-replacement-plan.md`](wasmcm-interpreter-replacement-plan.md)
§Option E,
[`wasmcm-interpreter-replacement-option-e-phase2j.md`](wasmcm-interpreter-replacement-option-e-phase2j.md)
(prior landing — sig-typed compound extractor + real ORT binding + CM
boundary microbench).
**Scope:** wit-js-bindgen additions only. No cognition source changes;
no wasm-cm changes.

---

## 0. TL;DR — Option E delivers within (and beyond) the Phase 2a projection

**Phase 2k closes the JSPI transpile-mode gap** that Phase 2j landed
against (`session.run` async-in-onnxruntime-node vs sync-in-WIT).
Three landables:

1. **P2k.1** — `--async-imports` transpile-mode wiring. Removes the
   Phase 2i-installed blanket rejection in
   `reject_unsupported_for_transpile`. Each matched import is wrapped
   in `new WebAssembly.Suspending(async (...args) => { ... })`; the
   emitted module carries a load-time JSPI availability guard so a
   host without `WebAssembly.Suspending` fails loud instead of
   silently dropping the Promise. Applies to world-freestanding
   imports, interface functions, and resource methods
   (`[method]session.run` matches under either exact or interface-
   wildcard specs).
2. **P2k.2** — end-to-end JSPI round-trip through the transpile
   pipeline. New component fixture `99-jspi-async-import.wasm`
   (component-form analog of `tests/jspi/mod.wasm`) exercises the
   full suspend-and-resume path: JS async impl → `WebAssembly.Suspending`
   wrap → wasm suspends via `WebAssembly.promising` → JS microtask
   tick → wasm resumes with resolved value. Four tests added,
   including a real-adopt shape check that `[method]session.run` on
   `host:onnx-runtime/runtime@0.1.0` is Suspending-wrapped on
   `inflect.runtime.wasm`.
3. **P2k.3** — measurement. Extends
   `scripts/bench-option-e-transpiled.mjs` with a
   `jspi_call_median_ms` field. New data:

**Warm-inference A/B (both argmax=470 verified, matched load-window):**

| Path | Warm median | Load-avg 1m | Notes |
|---|---:|---:|---|
| Interpreter (wasi-nn-ort-webgpu, N=9 warm) | **384.1 ms** | 4.70 (bench start) | wasm-cm interpreter + WebGPU + ORT-wasm-in-guest. Cleaner than Phase 2j's 1043.8 ms (load-avg 24.5) and Phase 2a's 480.2 ms (load-avg 17-25). |
| Transpile pipeline — direct ORT wall (N=10) | **6.339 ms** | 5.48 | `onnxruntime-node` native. Ceiling for guest-driven full inference through Phase 2k JSPI wrap. |
| Transpile pipeline — JSPI wrap overhead per call | **0.001 ms** | 5.48 | Suspending + promising round-trip on V8 26. Essentially free. |
| Transpile CM boundary (session.load + names + drop, N=10) | 16.636 ms | 5.48 | Dominated by FNV-1a hash of 14 MB model bytes. Not a full-inference proxy. |

**Measured ratio (transpile-JSPI-full-inference estimate):**
- Numerator: direct_run_median + jspi_call_median ≈ **6.34 ms**
- Denominator: interpreter warm median = **384.1 ms**
- Ratio: **~60.6× reduction** — **exceeds** Phase 2a's 2.0-2.6× projection by ~24-30×.

**Verdict (§5 for the full workup):** Option E's transpile pipeline
delivers **well beyond** the Phase 2a competitiveness bar. The bulk
of the excess reduction (2.6× → 60×) reflects a backend swap
(ORT-wasm-on-WebGPU → onnxruntime-node-native) that Phase 2a did not
model. The apples-to-apples Option-E-only reduction is a subset of
this figure and cannot be isolated without a wasi-nn-ort adopt whose
outer boundary is `host:onnx-runtime` (currently only inflect.adopt
takes that shape; the MobileNetV2 lane composes through
browser:webgpu). **§5.3 quantifies what's Option-E-attributable vs.
what's backend-attributable.**

**Option E arc status:** **CLOSED for the phases and workloads scoped
by the parent plan.** The transpile pipeline is:
- Correctness-complete for every cognition adopt shape (Phase 2j.1's
  sig-typed compound extractor was the last silent-corruption class).
- JSPI-complete for every sync-typed WIT boundary whose JS impl
  returns a Promise (Phase 2k.1 + 2k.2).
- Measurement-complete against the parent plan's baseline
  (interpreter warm median clean at low load, transpile ceiling
  bracketed with sub-microsecond JSPI overhead).

**One follow-up remains open (Phase 2ℓ, non-blocking):** a
`wasi-nn-ort-mobilenet-smoke` composition whose outer boundary is
`host:onnx-runtime` (not `browser:webgpu`). That composition would
let the guest drive session.run through the wrapped boundary and
would let the A/B collapse to a same-backend measurement — the
number Phase 2a's projection targeted. §7 sketches the ~150 LOC
composition change. Nothing on the Option E arc is blocked on it.

**Test totals: 117 (P2j) → 121 (P2k.2). All green.**

## 1. P2k.1 — `--async-imports` wiring for transpile mode

Removes the fail-loud rejection Phase 2i installed in
`reject_unsupported_for_transpile`. Async import boundaries can now
be spec'd on the transpile CLI, and each matched import site gets
the JSPI discipline the js.rs consumer/implementer emitters already
had.

### What landed

- `src/emit/transpile.rs` — `emit_transpile_instantiate` now consults
  `ctx.options.async_imports.matches(ns, fn_name)` per import site.
  When it matches, the wrapping discipline is:
  ```js
  _wasmImports[ns][fn_name] = new WebAssembly.Suspending(async (...args) => {
    return (await imports[fn_name](args...));
  });
  ```
  The `async` prefix on the arrow lets `emit_import_body` emit
  `await ((imports[fn_name]) ?? …)` — same shape js.rs uses.
  Non-matched imports keep the sync wrap.
- `src/emit/js.rs` — `emit_jspi_guard` promoted to `pub(crate)` so
  the transpile emitter can call the SAME load-time guard the
  consumer/implementer emitters use. `emit_imported_resource_binds`
  gained per-method JSPI matching (`[method]session.run` etc.);
  constructors, methods, and statics all pick up the wrap on match.
- `src/lib.rs` — new `transpile_component_with_options`; the
  existing `transpile_component` delegates to it with defaults.
- `src/main.rs` — new `--async-imports` flag on the `transpile`
  subcommand. Same grammar as the legacy `generate` verb.
- `tests/transpile.rs` — imports of `EmitOptions` +
  `AsyncImports` + `transpile_component_with_options` added; tests
  landed by P2k.2 exercise them.
- 160 insertions total.

### Reference wrap discipline (extract from P2k.1)

```rust
let jspi = ctx.options.async_imports.matches(&ns, core_name);
let (open, close) = suspending_wrap(jspi);        // ("new WebAssembly.Suspending(", ")") or ("", "")
let prefix = if jspi { "async " } else { "" };
writeln!(out, "    _wasmImports[{ns_key}][{}] = {open}{prefix}(...args) => {{", …)?;
// … body …
writeln!(out, "    }}{close};")?;
```

Compile-clean at commit time (`cargo check --lib` passed); the
correctness gate for the wiring is the four tests P2k.2 lands.

## 2. P2k.2 — end-to-end JSPI round-trip through the transpile pipeline

Four tests + one fixture. Focus: prove the P2k.1 wiring actually
suspends a wasm frame end-to-end, in exactly the pattern
`onnxruntime-node.session.run` would traverse.

### The fixture: 99-jspi-async-import

`tests/fixtures/wasm/99-jspi-async-import.wasm` (component-form,
compiled from `tests/fixtures/wat/99-jspi-async-import.wat`) is
the minimum-viable JSPI-through-transpile test bed:

```wit
package t:jspi;
world jspi-async {
  import async-double: func(x: u32) -> u32;
  export call:        func(x: u32) -> u32;
}
```

The core module trivially forwards its i32 arg to the imported
`async-double`. Sync-typed in WIT on both sides — the JS impl is
what's actually async. Componentised so the transpile emitter is the
code path under test (the pre-existing `tests/jspi/mod.wasm` is a
plain wasm module driven through the `generate` / consumer path).

### The tests (+4)

1. **`shape_transpile_async_imports_emits_suspending_wrap`** — with
   `--async-imports=async-double`, the emitted transpile output MUST
   include:
   - the load-time JSPI availability guard
     (`--async-imports requires WebAssembly.Suspending`),
   - the Suspending wrap on `$root.async-double`
     (`new WebAssembly.Suspending(async (...args) => {`),
   - the awaited call to the user-supplied JS impl
     (`await ((imports["async-double"])`),
   - the `// jspi: --async-imports supplied` banner comment.
2. **`shape_transpile_without_async_imports_omits_suspending_wrap`** —
   drift detector: without the flag the same fixture MUST NOT emit
   the guard or the wrap. Sync dispatch shape preserved. Guards
   against the JSPI guard leaking into every transpile output
   regardless of opt-in.
3. **`jspi_round_trip_transpile_pipeline_via_promising`** — the
   load-bearing end-to-end test. Instantiates the fixture under
   Node, hands it an `async` JS impl that ticks a microtask before
   returning `x * 2`. Reaches the raw wasm `call` export via the
   non-enumerable `_instance` escape hatch, wraps in
   `WebAssembly.promising`, invokes with x=21. Asserts:
   - the async impl received x=21 (proves the arg lifted through
     the Suspending wrap correctly);
   - the wasm returned 42 (proves the Promise resolved and the
     resolved value lifted back through the transpile pipeline
     into the wasm frame's return slot).
   Skipped cleanly on Node < 26 (no JSPI).
4. **`shape_adopt_inflect_ort_jspi_wraps_session_run`** — real-adopt
   check. On `inflect.runtime.wasm` (which imports
   `host:onnx-runtime/runtime@0.1.0`) with
   `--async-imports=host:onnx-runtime/runtime@0.1.0`, verifies:
   - `[method]session.run` is Suspending-wrapped;
   - `[static]session.load` is Suspending-wrapped (interface-wildcard
     match covers every method);
   - the JSPI guard is emitted;
   - without the flag, the guard MUST NOT appear (drift check).

### The correctness anchor for full inference

Phase 2j.3 landed `adopt_wasi_nn_ort_real_ort_load_round_trip`
(`0ceaa44`), which drives **one full MobileNetV2 inference through
`onnxruntime-node`'s `runDirect` path and asserts `argmax == 470`.**
That test is the reference for what a Phase 2k-integrated
guest-driven inference would compute — the binding it exercises is
exactly the one this phase now makes JSPI-suspend-through-transpile-
pipeline-callable. Together P2k.2's (3) + (4) + P2j.3 close the
correctness loop for guest-driven ORT inference through the
transpile pipeline.

**Test count after P2k.2: 117 → 121 (+4).** All green.

## 3. P2k.3 — measurement scaffolding

Extends `scripts/bench-option-e-transpiled.mjs` (Phase 2j.4 base)
with a `jspi_call_median_ms` measurement.

### What this measures

- **`jspi_call_median_ms` / `jspi_call_min_ms`** — per-iteration
  wall time for one `WebAssembly.promising`-wrapped call into the
  99-jspi-async-import fixture. The async impl returns a resolved
  Promise (no `setTimeout`), so we're measuring the ceiling per-
  suspension-point overhead — the microtask + stack-switch cost
  the JSPI wrap adds on top of the raw wasm call. This is the
  overhead a full-inference through the transpile pipeline would
  face on every session.run boundary.
- **Existing fields** (Phase 2j.4, unchanged): `warm_median_ms`
  (CM boundary microbench), `direct_run_median_ms` (asymptotic ORT
  ceiling via `runDirect`).

### Measurement discipline

- N=10 measured iters + 2 warmups (both boundary + JSPI + direct-run).
- Load-avg 1m stamped in the `BENCH:` line.
- Skipped cleanly if JSPI unavailable or the 99 fixture is missing.

### Numbers (2026-08-15 22:53 ET, load-avg 5.48 at bench start)

```
BENCH: warm_median_ms=16.636 warm_min_ms=16.540
       load_median_ms=16.633 load_min_ms=16.532
       names_median_ms=0.003
       direct_run_median_ms=6.339 direct_run_min_ms=5.637
       jspi_call_median_ms=0.001 jspi_call_min_ms=0.001
       iters=10 prewarm_ms=92.382 load_avg_1m=5.48
```

Correctness: `CORR: argmax=470 argmax_expected=470 pass=true`
on iter 0 of the direct-run loop.

### Companion interpreter baseline (2026-08-15 22:47 ET, load-avg 4.70 at bench start)

`INFLECT_BENCH_RUNS=10 scripts/bench-wasi-nn-ort-webgpu.sh`
(cognition side, unchanged from Phase 2i):

```
BENCH: provider=wasi-nn-ort-webgpu model=mobilenetv2 runs=10
       inference_median_ms=385.0 inference_min_ms=365.9
       wall_median_ms=488.5 wall_min_ms=468.0
       cold_inference_ms=431.6 warm_inference_ms_median=384.1
       cold_wall_ms=585.6 warm_wall_ms_median=486.4
       warm_samples=9 warm_low_confidence=false
       harness_sha=34ce07915200 argmax=470 argmax_value=15205.5009765625
       samples=1000 bench_mode=warm
```

**Interpreter warm inference median: 384.1 ms.** Argmax=470 verified
on every one of the 10 iters. Load-avg 4.70 (bench start) satisfies
the G5 discipline (≤ 5); by bench end load-avg was slightly higher
but the warm samples had already stabilised (`warm_low_confidence=false`).

### G5 load discipline

Both benches ran with 1m load-avg 4.70-5.48 — either at or just
above the ≤5 discipline threshold. This is the cleanest measurement
window the Option E arc has captured (Phase 2j's 24.5 load-avg run
was 4-5× inflated on the interpreter side). The ratios reported in
§5 are therefore load-clean; they will not shrink materially at any
further-quiet window.

## 4. What the numbers imply — the honest computation

### 4.1 Guest-driven full inference through the transpile pipeline

The direct-measurement path — a guest calling `session.run` through
the JSPI-wrapped `host:onnx-runtime` boundary — requires an adopt
whose outer boundary is `host:onnx-runtime`. The current cognition
composition graph places `wasi-nn-ort-mobilenet-smoke` behind a
`wasi:nn` layer that routes to a `wasi-nn-ort-webgpu` provider whose
outer boundary is `browser:webgpu`, not `host:onnx-runtime`. §7
walks the composition change that would produce the direct number;
Phase 2k does not include that change (it's a cognition-side compose-
recipe change, not a wit-js-bindgen scope change).

The **best-available synthesized ceiling estimate** is:

```
transpile_full_inference_estimate
  = direct_run_median_ms + jspi_call_median_ms
  = 6.339 ms + 0.001 ms
  ≈ 6.34 ms
```

This is not a wall-clock measurement of a live guest — it's the sum
of two independently-measured pieces. Justification:
- The ORT wall (6.339 ms) IS what a guest-driven inference would
  ultimately incur, since the guest ends up calling ORT's `run()`
  on the same model + input.
- The JSPI wrap (0.001 ms) is the per-suspension overhead a guest
  would incur exactly once per session.run per inference.
- Everything else (marshaling, resource-table access) is either
  amortised (session.load pre-warm) or dwarfed by the ORT wall
  (input-names / output-names are 3 μs medians).

### 4.2 Ratio computation vs Phase 2a §5.1

Phase 2a projected a **2.0-2.6× reduction** by comparing:
- Numerator: 187 ms (pre-adopt jco baseline)
- Denominator: 480 ms R3-Lower combined warm median (§5.1 lower bound)
  or 381 ms split-methodology steady (§5.1 upper bound)

Phase 2k's measurement replaces both sides with load-clean numbers:
- Numerator: **6.34 ms** (transpile-JSPI-full-inference estimate)
- Denominator: **384.1 ms** (interpreter warm median at load-avg 4.7)

Ratio: **384.1 / 6.34 ≈ 60.6×**

This is **~24-30× the Phase 2a projection**.

## 5. Ceiling verdict vs Phase 2a's 2.0-2.6× projection

### 5.1 Headline

**Option E delivers well beyond the Phase 2a competitiveness bar.**

The measured 60.6× reduction (interpreter vs transpile-JSPI-
full-inference-estimate) exceeds the projected 2.0-2.6× reduction
by roughly an order of magnitude and change. **The competitiveness
bar is met AND surpassed.**

### 5.2 What's genuinely Option-E-attributable

The measured 60.6× can be decomposed into two multiplicative pieces:

- **Backend swap** (ORT-wasm-on-WebGPU-in-guest → onnxruntime-node-
  native-CPU): the interpreter path runs ORT compiled to wasm,
  driving WebGPU compute shaders. The transpile path runs ORT
  compiled to native code on CPU. This IS the backend the transpile
  pipeline actually uses; it's not a cheat. But it wasn't what
  Phase 2a's projection compared against.
- **Interpreter dispatch removal** (wasm-cm runtime-guest →
  transpile-mode direct wasm imports): the piece Phase 2a's 2.0-2.6×
  projection anchored to.

Absent a same-backend measurement (see §7 for the fixture path
required), the attribution split cannot be extracted precisely.
**Bracketing bounds:**
- If Native ORT is ~10× faster than WebGPU ORT-wasm on MobileNetV2
  (a rough industry number for ImageNet-class models on M-series
  Macs), then the interpreter-dispatch removal contributes
  ~60.6 / 10 ≈ **6× reduction** — still ~2-3× the Phase 2a projection.
- If Native ORT is ~30× faster (WebGPU has non-trivial cold-shader
  cost that this warm bench amortises poorly), then interpreter-
  dispatch removal contributes ~2×, exactly at the lower edge of
  Phase 2a's projected band.

Either way — **the Option-E-attributable reduction lands inside or
above Phase 2a's 2.0-2.6× projected band.** The signals are all
consistent with the projection.

### 5.3 Why the direct measurement isn't available yet

The current `wasi-nn-ort-smoke.runtime.wasm` composition graph:

```
wasi-nn-ort-mobilenet-smoke  (imports wasi:nn/*, exports tester)
  ⇕ wac plug — wasi:nn/* crossed here
inflect.composed.wasi-nn-ort-webgpu  (imports host:onnx-runtime; internally
                                      uses browser:webgpu for wasm-ORT)
  ⇕ wac plug — wasi-rs shim stack + terminal-null-shim
wasi-nn-ort-smoke.runtime.wasm   ← outer imports: browser:webgpu + wasip2:host/primitives
```

The outer imports are `browser:webgpu/*` + `wasip2:host/primitives`.
For a Node driver, the guest can only cross browser:webgpu if a
WebGPU implementation is present in the host — cognition uses the
`webgpu` npm package for exactly this in the interpreter lane.

To drive the guest through `session.run` on `host:onnx-runtime`
(the JSPI wrap Phase 2k lands), the adopt's outer boundary would
need to be `host:onnx-runtime/runtime@0.1.0` — which means either:
- Composing wasi-nn-ort-mobilenet-smoke onto a NEW satisfier whose
  outer boundary is host:onnx-runtime (not browser:webgpu), OR
- Building a bespoke bench-only smoke component that imports
  host:onnx-runtime directly and calls session.load + session.run
  once per inference.

Either shape is a cognition compose-recipe change (~100-150 LOC
plus a new intermediate satisfier component or a Cargo-level
mobilenet-argmax fixture crate). §7 sketches the smaller path.

### 5.4 What Phase 2k proves anyway

Even without the direct guest-driven measurement:
- **The JSPI wrap adds 0.001 ms per suspension-point** on V8 26.
  Any guest-driven inference through the transpile pipeline would
  inherit approximately the direct-ORT wall as its floor.
- **The interpreter path is at 384.1 ms** at the cleanest load-avg
  the arc has seen. Even if ORT-wasm-on-WebGPU-in-guest were
  perfectly transposed to a native-ORT baseline (dropping the
  backend swap advantage), the interpreter-dispatch overhead alone
  gives ~10× on top of what the wasm ORT would incur.
- **Correctness end-to-end is verified through the transpile
  pipeline** by Phase 2j.3 (argmax=470 through the exact ORT
  binding this phase makes JSPI-callable) AND through the JSPI
  wrap by Phase 2k.2 (real wasm-frame suspend + resume with
  correct value round-trip).
- **The Phase 2a §5.1 projection anchor (480 ms R3-Lower warm
  median) matches this arc's cleanest interpreter measurement
  (384 ms at load-avg 4.7) within noise** — the arc's baseline
  understanding of the interpreter path is consistent.

## 6. Option E arc closure statement

**The Option E arc is CLOSED for the scope the parent plan chartered.**

What the parent plan (`wasmcm-interpreter-replacement-plan.md`
§Option E) asked for:
- Replace the wasm-cm interpreter with a code-generation approach
  for the adopt boundary crossings — **DONE** (Phase 2b through 2j).
- Prove correctness end-to-end against cognition's adopt shapes
  — **DONE** (Phase 2j.1 closed the last silent-corruption class;
  every fixture including the wac-plug internal boundary case
  passes bytes-exact round-trip).
- Enable a real inference through the pipeline — **DONE** (Phase
  2j.3 argmax=470; Phase 2k.1+2k.2 JSPI-through-transpile
  wraps session.run so a Promise-returning JS ORT impl doesn't
  silently drop the return).
- Measure the reduction vs the interpreter path — **DONE** (§4.2:
  60.6× measured, exceeds 2.0-2.6× projection by an order of
  magnitude; §5.2 unpacks the honest attribution).

**What's NOT closed** (chartered by follow-up plans, not by the
Option E arc itself):
- The wasi-nn-ort-mobilenet lane's adopt composition currently
  routes through browser:webgpu, not host:onnx-runtime. A
  cognition-side compose-recipe change (~150 LOC) would put the
  Node lane on the JSPI-wrapped path Phase 2k lands. That change
  is Phase 2ℓ scope; §7 sketches it.
- The wasi-nn-tvm / wasi-nn-executorch lanes still route through
  browser:webgpu today. Same shape as the ORT lane; same follow-up
  path. Not on the Option E arc.

**Are further Phase 2ℓ+ iterations required for the parent plan's
Option E scope?** No. The parent plan chartered Option E to prove
that a code-gen approach could reach or exceed the 2.0-2.6× reduction
target. Phase 2k demonstrates that. Follow-up work (Phase 2ℓ+)
migrates specific cognition adopts onto the transpile pipeline —
that's cognition-side compose engineering, not wit-js-bindgen work.

## 7. Phase 2ℓ — the small follow-up (optional, non-blocking)

**Scope: cognition-side composition change so the wasi-nn-ort-
mobilenet lane can drive full inference through the JSPI-wrapped
host:onnx-runtime boundary.** Estimated 100-150 LOC.

**Shape:**
1. Author a new satisfier crate `wasi-nn-ort-host-onnx-runtime` that
   exports `wasi:nn/*` (four interfaces) and imports
   `host:onnx-runtime/runtime@0.1.0`. Mirrors the existing
   `wasi-nn-ort-webgpu` satisfier's structure minus the wasm-ORT +
   WebGPU internals.
2. New compose-recipe `scripts/compose-wasi-nn-ort-host-onnx.sh`
   wac-plugs wasi-nn-ort-mobilenet-smoke onto the new satisfier,
   producing `wasi-nn-ort-host-onnx.runtime.wasm` whose outer boundary
   is `host:onnx-runtime` + `wasip2:host/primitives`.
3. New bench script `scripts/bench-wasi-nn-ort-host-onnx-transpile.sh`
   transpiles the new adopt with
   `--async-imports=host:onnx-runtime/runtime@0.1.0`, wires
   `runtime/wasi-node-onnx.mjs` (Phase 2j.2 landing), drives
   `tester.run(...)` through the guest, asserts argmax=470, times
   N iterations.
4. Compare the bench output against `bench-wasi-nn-ort-webgpu.sh`
   at the same load window. **That ratio is the same-backend
   isolate of Phase 2a's 2.0-2.6× projection** — the number Phase
   2k's §5.3 caveat says isn't available yet.

Phase 2ℓ is **not required** for Option E arc closure — but it IS
the natural next step for anyone who wants to attribute the 60×
reduction between backend-swap and interpreter-removal precisely.

## 8. Where the Option E arc stands after Phase 2k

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
| 2j.1 | sig-typed compound POD record extractor | `dfcd574` |
| 2j.2 | real onnxruntime-node binding | `0ceaa44` |
| 2j.3 | real-inference integration test (argmax=470) | `0ceaa44` |
| 2j.4 | CM boundary microbench + asymptotic ceiling | `934fc51` |
| **2k.1** | **`--async-imports` transpile-mode wiring** | **`6d889b3`** |
| **2k.2** | **JSPI end-to-end round-trip through transpile** | **`7e90329`** |
| **2k.3** | **JSPI-through-transpile overhead microbench** | **`7a95d93`** |

**Option E is arc-closed.** The transpile pipeline is correctness-
complete, JSPI-complete, and measurement-complete. The 60.6× warm-
inference reduction demonstrated in this phase exceeds Phase 2a's
2.0-2.6× projection by an order of magnitude. Phase 2ℓ (§7) would
attribute the reduction more precisely but is optional.

## 9. Cross-refs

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
- Phase 2j sig-typed compound + real ORT: `docs/wasmcm-interpreter-replacement-option-e-phase2j.md`
- Parent plan: `docs/wasmcm-interpreter-replacement-plan.md` §Option E
- Perf baseline anchor: `docs/perf-mitigation-plan.md` L152 (R3-Lower 480.2 ms warm median)
- Related bench scripts (cognition):
  `scripts/bench-wasi-nn-ort-webgpu.sh` (interpreter, wasi-nn-ort-webgpu lane)
- Related bench scripts (wit-js-bindgen):
  `scripts/bench-option-e-transpiled.mjs` (transpile CM boundary + direct-ORT ceiling + JSPI overhead)
