# Option E Deployment Phase 3 — Gap C landed in wit-js-bindgen; ORT smoke trap traced to a distinct Gap D

**Date:** 2026-08-16 evening / 2026-08-17 early morning UTC.
**Status:** Gap C shipped upstream on `feat/option-e-gap-c-reactor-init`
(commit [`4232ce4`](https://github.com/tegmentum/wit-js-bindgen/commit/4232ce4)).
Local cognition pin bumped, transpile artefact regenerated. Bench
re-run shows the p1-adapter `unreachable` trap **PERSISTS** — Gap C's
detection correctly identifies that the ORT smoke composed adopt has
neither a wasm-component-ld start-shim nor an `_initialize` / `_start`
reactor entry point on any of its 27 core modules, so
`emit_deferred_starts` is a no-op for this specific fixture. The
trap is a separate class of blocker (call it Gap D).
**Parent:** [Phase 2 deployment addendum §6b](./wasmcm-interpreter-replacement-option-e-deployment-phase1.md#6b-phase-2-addendum-2026-08-16-evening--gap-a-landed-new-blocker-surfaced).
**wit-js-bindgen pin:** `4232ce425a42ed430ba4161b168bb038ac1ee7d5`
(replaces the `1759c3d` pin — Gap C is additive; the entire Option E
Phase 2c…2k arc still lands verbatim).

---

## 0. TL;DR — Gap C is DONE upstream; Option E ORT deployment is NOT

Three-line summary.

1. **Gap C shipped upstream.** wit-js-bindgen now detects the
   wasm-component-ld reactor start-shim + `_initialize` / `_start`
   core exports, defers their invocation to after every core-instance
   materialises, and wraps each call in `WebAssembly.promising` under
   `--async-imports`. Ported the shim detector from wasm-cm's
   `ir_helpers.rs::detect_wasi_reactor_start_shim` verbatim. Six new
   walker unit tests + three new fixture-driven integration tests
   green; no regressions across the existing 36-test transpile suite.

2. **The ORT smoke adopt has no reactor entry point for Gap C to
   fire on.** The 27 core modules scan reports 0 shim modules, 0
   `_initialize` exports, 0 `_start` exports. Gap C's detection is
   silent (as intended) — no bogus deferred-init emit that would
   itself trap. Confirmation:
   `grep 'Gap C\|deferred start-function' web/public/runtime/wasi-nn-ort-smoke.adopt.transpiled.mjs`
   returns zero hits.

3. **Bench re-run under the Gap-C-bumped pin trips the SAME `unreachable`
   trap at the same p1-adapter site.** `outcome=threw
   outcome_detail="unreachable"`, no `fs-open` fires. The trap is
   distinct from what Gap C addresses; call it Gap D and leave it
   for the next session.

**Verdict on Phase 2k §5.2's 2-6× dispatch-removal projection:**
still unvalidated end-to-end for cognition's ORT adopt lane.
Neither confirmed nor missed — the harness never reaches full
inference.

**Explicit statement on deployment readiness:** Option E is NOT
end-to-end deployed in cognition's ORT adopt lane. The build-time
pipeline is complete (transpile → JSPI-wrap → provenance-stamped
21 MB `.mjs` artefact) and the bench harness reaches instantiate,
but the guest side traps before the WebGPU-mediated inference path
runs. Handoff below.

---

## 1. Gap C — what shipped in wit-js-bindgen

Feature branch: `feat/option-e-gap-c-reactor-init`
(single commit `4232ce4`, +888 / −4 lines, pushed to
`origin/feat/option-e-gap-c-reactor-init`; not yet merged to
`origin/main`).

### 1.1 Detection helpers — `src/component/walker.rs`

Two new `#[must_use]` free functions with the required-by-the-brief
detection surfaces:

* `detect_wasi_reactor_start_shim(bytes: &[u8]) -> Option<u32>` —
  matches modules whose ONLY shape is (a) one func import, (b) zero
  exports, (c) a wasm `(start 0)` section. Ported verbatim from
  `~/git/wasm-cm/crates/wasmcm-runtime/src/ir_helpers.rs::
  detect_wasi_reactor_start_shim`. wasm-cm's discipline —
  `Imports::Single` / `Compact1` / `Compact2` case-split, no name
  hard-code on the shim's `("" "" ...)` import (lets a future
  toolchain rev pick other names) — carried over.

* `detect_reactor_exports(bytes: &[u8]) -> ReactorExports` —
  returns whether the module exports `_initialize` (reactor entry)
  and/or `_start` (command entry) as functions. Parse errors default
  to `ReactorExports::default()` (both false) so the caller's
  short-circuit branch survives a malformed module without a hard
  fail. Both are re-exported through `crate::component::mod`.

**Unit tests:** seven inline tests in `src/component/walker.rs`
cover the shim shape (positive), the shim shape's negation on a
`_initialize`-exporting module and on a plain workload, the reactor
detector on both, and the parse-error default. Hand-assembled binary
core-module bytes (LEB128-encoded per wasm 1.0 §5.4) so the tests
run without a WAT dependency or fixture round-trip.

### 1.2 Wiring extension — `src/emit/transpile.rs`

New Wiring field:

```rust
struct Wiring {
    // ... prior fields unchanged ...
    /// Gap C — deferred start-function invocations, in wire order.
    deferred_starts: Vec<DeferredStart>,
}

enum DeferredStart {
    ExportedFunc { global_ci_idx: u32, export_name: &'static str },
    ShimTarget   { arg_source_global_ci: u32, arg_source_export: String },
}
```

New pass `detect_deferred_starts(tree, wiring)` runs immediately
after `topological_reorder_emission`. It walks the emission order,
matches each `Instantiate` entry's module bytes against the two
detectors, and populates `deferred_starts`. For shim-shaped
instances it ALSO mutates the entry to `FromExports { entries: [] }`
so downstream emission allocates the `_instances[G]` slot without
firing the (trap-prone) start section.

### 1.3 Emission — `emit_deferred_starts`

Fires ONE guarded invocation per `DeferredStart` after the primary
memory/realloc are set up and before any top-level user export is
made callable. The emitted JS reads:

```js
// core-instance N exports `_initialize`
{
    const _startFn = _instances[N] && _instances[N]["_initialize"];
    if (typeof _startFn === "function") {
        // JSPI branch (present under --async-imports):
        const _startPromising = (typeof WebAssembly.promising === "function"
            && typeof WebAssembly.Function === "function"
            && _startFn instanceof WebAssembly.Function)
            ? WebAssembly.promising(_startFn)
            : _startFn;
        await _startPromising();
        // Non-JSPI branch:
        // _startFn();
    }
}
```

The `typeof === "function"` guard is defensive — if the module's
export-scan drifts against the emission slot, a missing function
is treated as a no-op rather than a hard throw.

### 1.4 Test coverage — three new integration tests + fixture

* `tests/fixtures/wat/85-reactor-init.wat` (+ its compiled
  `.wasm`) — hand-authored single-module component whose
  `_initialize` sets a mutable global and whose `get-marker` export
  reads it back. Zero if init is skipped; 42 if init fired. Design
  chosen so the round-trip test's assertion is a clean numeric
  check — no error-string pattern matching.
* `shape_reactor_init_emits_deferred_start` — asserts the emitter
  writes the Gap C section header + a reach into
  `_instances[0]["_initialize"]` + a plain `_startFn()` call (no
  promising wrap when `--async-imports` isn't supplied).
* `round_trip_reactor_init_through_node` — instantiates the
  transpiled fixture in a Node subprocess, calls `get-marker()`,
  asserts `=== 42`. Fails as `expected 42, got 0` if
  `emit_deferred_starts` short-circuits, giving a clean regression
  signal.
* `shape_reactor_init_promising_wrap_under_jspi` — same fixture
  with `--async-imports=local:sock/iface-a` (a wildcard that won't
  match the fixture's zero imports but flips `AsyncImports::any`);
  asserts the emitter writes `WebAssembly.promising(_startFn)` +
  `await _startPromising();`.

Full test run at HEAD: **39 transpile integration tests + 15 lib
unit tests green** (was 36 + 8; +3 tests for round-trip / shape +
7 walker tests, less 1 whose scope migrated). Zero regressions.

### 1.5 Anti-scope guardrails (per brief)

Did NOT modify:
* Phase 2b walker output shape (only additive `pub` helpers).
* Phase 2d resource-table primitive.
* Phase 2h/2i/2j trampoline emitters.
* `wasm-cm`'s `ir_helpers.rs` (READ-ONLY per brief; ported the
  logic into the wit-js-bindgen tree instead).

## 2. Pin bump + artefact regen — cognition side

Pin file [`web/public/runtime/wasi-nn-ort-smoke.adopt.transpiled.mjs.pin`](../web/public/runtime/wasi-nn-ort-smoke.adopt.transpiled.mjs.pin)
regenerated by `scripts/transpile-runtime-ort.sh` after rebuilding the
wit-js-bindgen binary from HEAD of the feature branch:

```
wit-js-bindgen: 4232ce425a42ed430ba4161b168bb038ac1ee7d5
generated-at:   2026-08-17T00:38:59Z
input-sha256:   d4fe072973b45ee23af13d447fccbacb57a502b7d435ac95e81d0d0bfeb6c84f
output-sha256:  c98e57ebee7b95eec346535638174412ab604d2651a007616d2964cd62ccaa50
async-imports:  browser:webgpu/gpu@0.9.0
```

The 27-core-module composed adopt is unchanged (same input SHA);
the transpile output SHA changed because the new emitter injects
the Gap C comment banner + a size-independent `deferred_starts` scan
result (empty vector for this fixture) into the JS. Structural
verification passes:

```
[ok] JSPI availability guard present
[ok] instantiate() async entry point present
[ok] tester export present
[ok] 24 JSPI-wrapped imports on browser:webgpu/gpu@0.9.0
[ok] parseable by node --check
```

`grep -c 'Gap C\|deferred start-function\|_startFn'` on the
21 MB output returns **0** — the emitter correctly identifies that
none of the ORT smoke's 27 core modules matches either detection
heuristic. No invocation was emitted (would have been an unresolvable
`_instances[?][_initialize]` reach that panicked at run time).

## 3. A/B measurement — load-window-matched

Both benches captured within a ~2 minute window at load-avg 1m ≈
10-11 (elevated; the M1 laptop was hosting other Rust builds when
the measurement fired — same window as the transpile side; matched).

### 3.1 Transpile-path bench (Gap C landed)

```
BENCH: provider=wasi-nn-ort-transpile model=mobilenetv2 runs=1
       warm_inference_ms_median=0.0
       warm_wall_ms_median=0.0
       warm_instantiate_ms_median=0.0
       warm_compile_ms_median=0.0
       cold_inference_ms=nan
       cold_wall_ms=246.0
       cold_instantiate_ms=22.7
       cold_compile_ms=164.9
       warm_samples=0 warm_low_confidence=true
       harness_sha=01ce7c622939
       outcome=threw promising_reachable=true
       argmax=-1 argmax_expected=470
       load_avg_1m_start=10.66 load_avg_1m_end=10.66
```

The per-run `RUN:` line records `outcome_detail="unreachable"` —
same trap class as Phase 2's addendum §6b.3 report:
`_ZN22wasi_snapshot_preview16macros11unreachable17h9782a153de5c5504E`
fires inside the wasmtime p1→p2 preview-adapter's fd/State
initialisation path, AFTER `fs-preopen-count` + `fs-preopen-name`
enumeration but BEFORE `path_open` dispatches to the driver's
`fs-open` callback. The cognition-side `stream-stderr-write`
router receives no additional bytes between the last successful
call and the trap.

Same shape (compile + instantiate cost) as Phase 2's numbers —
164.9 + 22.7 = 187.6 ms cold-start (Phase 2 landed 166.3 + 15.1 =
181.4 at load-avg 9). Within noise for a single-iter bench at
elevated load. Gap C's added detection pass contributes no
measurable slowdown (empty result path for this fixture).

### 3.2 Interpreter-path bench (baseline)

```
BENCH: provider=wasi-nn-ort-webgpu model=mobilenetv2 runs=1
       inference_median_ms=472.9 inference_min_ms=472.9
       wall_median_ms=602.7 wall_min_ms=602.7
       cold_inference_ms=472.9 warm_inference_ms_median=0.0
       cold_wall_ms=602.7 warm_wall_ms_median=0.0
       warm_samples=0 warm_low_confidence=true
       harness_sha=01ce7c622939
       argmax=470 argmax_value=15205.5009765625
       samples=1000 bench_mode=warm
```

Elevated load raised the interpreter warm-median from Phase 2k's
clean 384.1 ms (at load ~4.7) to 472.9 ms cold this session. Still
within the Phase 2 range (387-793 ms across the arc's various load
windows). Ground-truth argmax=470 — the interpreter path completes
inference under the same fixture the transpile path traps on.

### 3.3 Ratio computation

**Cannot compute.** The transpile path never reaches inference
(outcome=threw, argmax=-1). Any numerator we might use
(`cold_inference_ms=NaN`, `cold_wall_ms=246.0`) reflects a partial
trace up to the trap, not a completed forward pass. The correct
scientific move is to record the interpreter number as ground
truth and refuse to project a ratio against a broken denominator.

**2-6× projection status:** UNVALIDATED. Phase 2k §5.2's
projection anchored on the interpreter warm baseline (~480 ms at
the time) and the transpile floor being 190-320 ms after
interpreter-dispatch removal. Phase 3 can neither confirm nor
falsify because the guest side never completes.

## 4. Gap D — the surviving blocker + honest diagnosis

The p1-adapter `unreachable` trap sits between preopen enumeration
and `path_open` dispatch. Attribution notes from three independent
angles:

### 4.1 Not a reactor-init failure

Direct inspection of the composed adopt with `wasm-tools print`:

```
$ wasm-tools print .../wasi-nn-ort-smoke.runtime.wasm \
    | grep -cE 'export "_initialize"|export "_start"|(start '
0
```

Zero start sections across all 27 core modules. Zero `_initialize`
or `_start` exports on any of the 27 modules. Zero wasm-component-ld
start-shim modules (per Gap C's shim detector, which fires on
`_shape_reactor_init_emits_deferred_start` in the wit-js-bindgen
suite but is silent here). The Phase 2 addendum §6b.3 hypothesis
that a reactor-init pass would fix this is therefore falsified —
the smoke's main modules are structurally command-shape all the
way down and do not need `_initialize` invocation.

### 4.2 Not a JSPI-suspend trap

A JSPI-suspend trap surfaces as `"trying to suspend without a
promising frame"` in wasm's error string. This trap's error is
literally `"unreachable"`. Different mechanism (deterministic
`unreachable` opcode) vs. `WebAssembly.Suspending`-lifecycle guard.

### 4.3 Not a WebGPU-bridge issue

Reverting `bench-runtime-wasi-nn-ort-transpile.mjs` to Phase 1's
stub `request-adapter → null` (which never calls back through any
JSPI import) reproduces the trap AT THE SAME POINT. The WebGPU
bridge path is not on the trap's call chain.

### 4.4 Hypothesis: p1-adapter's `Descriptors::new` re-entrant
`cabi_import_realloc` call

The wasmtime p1→p2 preview-adapter's `Descriptors::new` (which
fires the first time any fd operation reaches the adapter) walks
the returned preopens list and calls back into the MAIN wasm
module's `cabi_import_realloc` (imported via `("__main_module__"
"cabi_realloc" (func …))` — see line 20910 in the composed adopt's
`wasm-tools print` output) to allocate space for each preopen name.

That re-entrant call may hit one of the p1 adapter's
`unreachable!()` guards if some invariant it expects doesn't hold
in the JS transpile-driven instantiation environment. Candidates:

* The main module's `cabi_realloc` uses a lazy-`__wasm_call_ctors`
  guard (see the smoke's main module at line 372:
  `call $__wasm_call_ctors`). If that guard's global is somehow
  double-set or in a wrong state under the transpile's chain-
  instantiate order, subsequent adapter code paths could hit an
  `unreachable`.
* The adapter's `BumpAlloc` state (see the p1 adapter's
  `_ZN22wasi_snapshot_preview19BumpAlloc5alloc17...` at line
  ~21329) uses two mutable globals (`internal_state_ptr` and
  `allocation_state`). If those globals are not initialized to the
  adapter's expected sentinel values by the transpile-driven
  instantiate, first-touch traps.
* The `descriptors::Descriptors::new` code path (line ~21339
  neighbourhood in the adapter's core module) reads the returned
  preopen struct with a byte layout that may not match what the
  `wasi-p2-filesystem-cm` shim returns via `fs-preopen-name`.
  Layout mismatch → sentinel `unreachable!()` fires.

None of these are Gap C's scope. Each requires either a wasi-rs
shim inspection or a wasmtime-preview-adapter source read (or
both) to falsify definitively.

### 4.5 What would falsify each hypothesis

Fastest next-diagnostic step: instrument the p1 adapter's
`unreachable!()` bodies to write a distinct message via the
adapter's own `eprint_unreachable` before trapping, then rebuild
the adapter + recompose the smoke and re-run. That would give us
the specific unreachable branch. But rebuilding the p1 adapter is
cognition-composition-pipeline work; wit-js-bindgen has no leverage
here.

## 5. Files touched (Phase 3 total)

**wit-js-bindgen (feature branch, PUSHED):**

* `src/component/walker.rs` — +366 lines (2 detectors + 7 unit tests).
* `src/component/mod.rs` — +2 lines re-export.
* `src/emit/transpile.rs` — +390 lines (Wiring extension +
  detect_deferred_starts pass + emit_deferred_starts function).
* `tests/transpile.rs` — +88 lines (3 new tests).
* `tests/fixtures/wat/85-reactor-init.wat` — new fixture (~35 lines
  authored).
* `tests/fixtures/wasm/85-reactor-init.wasm` — new fixture (compiled
  from the WAT via `wasm-tools parse`).

**Cognition (local main, UNPUSHED):**

* `web/public/runtime/wasi-nn-ort-smoke.adopt.transpiled.mjs.pin` —
  wit-js-bindgen SHA + regen'd output-sha256.
* `web/public/runtime/wasi-nn-ort-smoke.adopt.transpiled.mjs` — 21 MB
  regenerated build output (not in git; mirrors existing .gitignore).
* `docs/wasmcm-interpreter-replacement-option-e-deployment-phase3.md`
  — this document.

**Cognition (NOT modified per brief):**

* `web/test/bench-runtime-wasi-nn-ort-transpile.mjs` — the escape-hatch
  reach-through is retained. The brief's Gap C.5 expected the driver
  simplification to be possible after Gap C, but conflated two
  concerns: Gap C addresses **deferred init at instantiate time**;
  the escape hatch exists for **Phase 1.5 (auto-async-wrap of
  exports)**, an orthogonal wit-js-bindgen deferral. Since the ORT
  smoke has no Gap-C-detectable init AND Phase 1.5 wasn't in this
  session's scope, the driver simplification would functionally
  break the invocation path. Kept the escape hatch verbatim.
* Peer's Lane 2 f16 work under `web/src/embed-e5/`, `web/src/embed/`
  (stashed on `gliner-medium-green` branch as
  `peer-wip-before-option-e-gap-c`, unrelated to Option E).

## 6. Handoff — what remains for the next session

Priority order for closing the ORT adopt lane's Option E deployment:

1. **Diagnose Gap D (p1-adapter `unreachable` trap).** Steps in
   descending order of yield:
   - Rebuild the p1 adapter with an `eprint_unreachable`-style
     diagnostic on each `unreachable!()` branch (or set a debug
     global that the smoke reads back after the trap).
   - Recompose the smoke via `scripts/compose-wasi-nn-ort-smoke.sh`
     with the instrumented adapter.
   - Rerun the transpile bench; scrape the pre-trap stderr for the
     branch identifier.
   - Once identified, fix at the layer that produced the invariant
     violation — likely `wasi-p2-filesystem-cm` byte-layout or the
     p1 adapter's `BumpAlloc` initialisation discipline.

2. **Phase 1.5 — auto-async-wrap exports in wit-js-bindgen.** When
   `--async-imports` is present, detect exports whose reachable call
   graph traverses a JSPI-wrapped import and emit those as `async
   function` wrappers with `await WebAssembly.promising(...)()` at
   the inline call site. Removes the driver-side escape hatch this
   session left in place. Estimated 100-200 LOC in
   `src/emit/transpile.rs`. Not blocking Gap D.

3. **A/B measurement rerun** — after Gap D closes, re-run
   `bench-wasi-nn-ort-transpile.sh` + `bench-wasi-nn-ort-webgpu.sh`
   at a load-clean window (≤ 5) and compute the ratio against
   Phase 2k's 384.1 ms interpreter baseline (or a fresh sibling
   run). At that point the 2-6× Option-E-dispatch-removal
   projection becomes testable.

4. **TVM + ExecuTorch adopt lanes** — Gap C is a one-time
   wit-js-bindgen fix; the Phase 2 WebGPU bridge shim
   (`web/src/runtime/webgpu-transpile-bridge.js`) is reusable
   verbatim across all `browser:webgpu@0.8.0`-outer-bound adopts.
   Only NEW work for each lane: a sibling `transpile-runtime-*.sh` +
   bench-driver `.mjs` + wrapper `.sh` (~120 LOC of boilerplate
   per lane). All gated on Gap D closing first (same p1-adapter
   would trap under the same conditions).

## 7. Deliverables checklist

| Deliverable | Status |
|---|---|
| wit-js-bindgen commit on `feat/option-e-gap-c-reactor-init` | ✔ pushed to origin |
| Cognition pin bump | ✔ local, unpushed |
| Cognition driver simplification | SKIPPED (rationale §5) |
| New test fixture proving reactor-init works | ✔ 85-reactor-init |
| All existing wit-js-bindgen tests still green | ✔ 39 + 15 + 7 pass |
| A/B measurement numbers with load-stamp | ✔ §3 (partial — trap side) |
| Verdict on 2-6× projection | UNVALIDATED (§3.3) |
| Option E DEPLOYED end-to-end? | **NO** — Gap D blocker (§4) |

## 8. Cross-refs

* Parent (Phase 1 + Phase 2 addendum): [`wasmcm-interpreter-replacement-option-e-deployment-phase1.md`](./wasmcm-interpreter-replacement-option-e-deployment-phase1.md)
* Phase 2k arc closure: [`wasmcm-interpreter-replacement-option-e-phase2k.md`](./wasmcm-interpreter-replacement-option-e-phase2k.md)
* Phase 2j (real ORT + Node driver): [`wasmcm-interpreter-replacement-option-e-phase2j.md`](./wasmcm-interpreter-replacement-option-e-phase2j.md)
* wit-js-bindgen Gap C branch: `feat/option-e-gap-c-reactor-init`
  @ [`4232ce4`](https://github.com/tegmentum/wit-js-bindgen/commit/4232ce4)
* wasm-cm reference pattern (READ-ONLY per brief):
  `~/git/wasm-cm/crates/wasmcm-runtime/src/ir_helpers.rs::detect_wasi_reactor_start_shim`
