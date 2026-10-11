# Option E Phase 2i — compound aggregates + Node WASI driver landed in wit-js-bindgen

**Date:** 2026-08-15
**Status:** Phase 2i **landed** on `wit-js-bindgen` feature branch
`feat/option-e-phase2i-aggregates-wasi` — two commits pushed to origin:
- [`eb7d624`](https://github.com/tegmentum/wit-js-bindgen/commit/eb7d624) — P2i.1 compound aggregate cross-scope trampolines
- [`8fd9743`](https://github.com/tegmentum/wit-js-bindgen/commit/8fd9743) — P2i.2 Node WASI driver + adopt-tester end-to-end

**Parent docs:**
[`wasmcm-interpreter-replacement-plan.md`](wasmcm-interpreter-replacement-plan.md)
§Option E,
[`wasmcm-interpreter-replacement-option-e-phase2h.md`](wasmcm-interpreter-replacement-option-e-phase2h.md)
(prior landing — primitive-type non-scalar trampolines + Aggregate fallback deferral).
**Scope:** wit-js-bindgen additions only. No cognition source changes;
no wasm-cm changes.

---

## 0. TL;DR — the finish line is crossed

**One adopt component now actually runs guest wasm through the
transpiled Option E pipeline and returns a properly-marshaled compound
value.**

The `adopt_wasi_nn_ort_tester_reaches_observable_output` integration
test drives `wasi-nn-ort-smoke.runtime.wasm` through its tester export
with a definitely-missing model path. The tester calls
`wasi:filesystem` through the WASI driver, gets a proper "No such
file" error back, and returns a `{ tag: "err", val: "..." }` result.

Observing that specific error string proves three things simultaneously:

1. Phase 2h + 2i cross-scope trampolines correctly bridge every
   internal wac-plug boundary the tester call traverses.
2. The WASI driver satisfies `wasi:cli/environment` + `wasi:filesystem`
   + `wasip2:host/primitives` during startup.
3. Real guest wasm code runs end-to-end and returns a properly-marshaled
   compound value.

**Test totals: 109 → 114 (+5).** All green.

## 1. P2i.1 — Compound aggregate cross-scope trampolines

Closes the Phase 2h Aggregate fallback for the ctx-typed trampoline
path. Records, tuples, options, results, variants at cross-scope
boundaries now marshal correctly. The silent-corruption risk on Phase
2h's Aggregate slot for compound-record args (as observed on
`inflect.runtime.wasm`'s `synthesize` call) is closed.

### What landed

- `src/emit/js.rs` — new memory-parameterized flat lift/lower helpers
  `emit_flat_lower_mem` + `lift_flat_expr_mem` cover
  record/tuple/option/result/variant/enum/flags/list. Compound helpers
  `_lift_<slug>` / `_lower_<slug>` already took memory as a parameter;
  new `return_area_layout` + `lift_expr_at` + `lower_stmt_at` +
  `contains_variant` exports as `pub(crate)` so the trampoline emitter
  can drive them.
- `src/emit/transpile.rs` — `emit_cross_scope_trampoline_body_ctx`
  walks `wit_parser::Type` params directly. Handles both flat and
  indirect param passing on each side independently:
  - **src convention**: `emit_export_body`'s (contains_variant →
    indirect) when the caller is JS; canonical (`flat_slots > 16`)
    when caller is wasm
  - **dst convention**: always canonical
  - For indirect return, the compound `_lift_<slug>` / `_lower_<slug>`
    helpers marshal between memories.
- New fixtures:
  - `tests/fixtures/wasm/96-nested-record-boundary.wasm` — compound
    record arg + compound record return with mixed field types
  - `tests/fixtures/wasm/97-nested-variant-boundary.wasm` — variant
    return + `option<u32>` indirect param, exercising the src/dst
    calling-convention bridge
- `tests/transpile.rs` — 4 new tests: shape assertions for record +
  variant trampoline emission, bytes-exact round-trip through Node.

**Test count after P2i.1: 109 → 113 (+4).** No regressions.

## 2. P2i.2 — Node WASI driver + adopt-tester end-to-end

Provides the minimum host bindings adopt components need to reach
observable post-startup guest execution.

### What landed

- **`runtime/wasi-node.mjs`** — standalone JS module exposing
  `hostImports()` factory. Covers:
  - Cognition's flattened `wasip2:host/primitives@0.1.0` interface
    (args/env/clocks/random/fs/streams) with Node stdlib backends
  - `wasi:cli/terminal-*` stubs (return `null` — no interactive
    terminal support)
  - Fail-loud `host:onnx-runtime/runtime@0.1.0` stub (real inference
    needs a caller-supplied `onnxRuntime` binding)
  - Caller overrides for `argv` / `env` / `stdout` / `preopens` /
    `onnxRuntime` / `webgpu`

- **`src/emit/transpile.rs`** — extended
  `lookup_wit_func_by_boundary_name` to fall back to bare-namespace
  matching. wasi 0.2's ABI is stable across the 0.2.<N> track, so a
  boundary sig recovered under one version is safe to use under
  another. Lets the ctx-typed trampoline hit versioned wasi
  boundaries even when the world imports a different version tag.

- **`tests/transpile.rs`** — new integration test:
  ```
  adopt_wasi_nn_ort_tester_reaches_observable_output
  ```
  Drives `wasi-nn-ort-smoke.runtime.wasm` through the tester export
  with a definitely-missing model path, asserts the returned
  `{ tag: "err", val: "..." }` compound value contains the expected
  error text.

**Test count after P2i.2: 113 → 114 (+1).** All 114 passing.

## 3. Known limitations

### WASI driver

- **No socket support** — guests reaching `wasi:sockets` will fail
  loudly.
- **Terminal stubs return null** — no interactive terminal support
  (adopt components don't need it).
- **ONNX Runtime driver is a fail-loud stub** — real inference needs
  a caller-supplied `onnxRuntime` binding wired into the driver's
  overrides.

### Trampoline sig-typed path

- Sig-typed path (wac-plug internal boundaries with wit-types
  recoverable only via `wasmparser`) still degrades to "raw 16-byte
  memcpy" for compound returns whose structure the extractor can't
  fully classify.
- Affects wasi interfaces like `wasi:cli/environment#get-environment`
  (returns `list<tuple<string, string>>`) when the boundary lives
  strictly inside the composed component (no ctx-level lookup path).
- Root cause: the sig extractor's `WitPrimType` lacks a
  compound-with-fields variant.
- **Follow-on work** — the bare-namespace fallback from P2i.2 covers
  the common wasi cases; this is a Phase 2j concern only if a specific
  adopt component boundary requires the pure sig-typed path.

## 4. Where the Option E arc stands after Phase 2i

| Phase | Content | Landed |
|---|---|---|
| 2b | walker + inspect CLI | `fdbe40e` |
| 2c | orchestrator + wiring | `9f60f37` |
| 2d | resource-table primitive | `aa988dc` |
| 2e | nested components | `7635d82` |
| 2f | defined-inline resources + inst-typed exports | `ba6d253` |
| 2g | topological + cross-scope shim + per-export routing | `b17a4ac` |
| 2h | primitive-type non-scalar trampolines | `77f8708` |
| 2i.1 | compound aggregate trampolines | `eb7d624` |
| 2i.2 | Node WASI driver + adopt-tester end-to-end | `8fd9743` |

**Option E is now A/B-benchable.** Correctness-complete for cross-scope
boundaries via the ctx-typed path; primitive-type + compound-type both
verified. Adopt-tester test proves real guest wasm executes and
returns marshaled compound values.

## 5. Handoff — Phase 2j scope

Two remaining threads before real inference numbers land:

**Sig-typed compound-with-fields extractor** — the pure sig-typed
trampoline path still degrades to raw memcpy for compound returns.
Bare-namespace fallback from P2i.2 covers the common wasi cases;
Phase 2j closes the last gap. ~150-200 LOC.

**Real ONNX Runtime binding + ceiling measurement** — the WASI
driver's `onnxRuntime` fail-loud stub is the last thing between the
adopt-tester and real inference numbers. Wiring a Node ONNX Runtime
via `onnxruntime-node` (npm) lets a full inference pass through the
transpiled pipeline. Once that lands, A/B benching vs the interpreter
path becomes trivial:
- Transpiled path: `time node out.mjs --model mobilenet_v2.onnx --input sample.bin`
- Interpreter path: existing `scripts/bench-wasi-nn-ort-adopt.sh` numbers

Both produce `warm_inference_ms` per iter; the ratio is Option E's
delivered ceiling against the interpreter path.

## 6. Cross-refs

- Phase 1 scoping: `docs/wasmcm-interpreter-replacement-option-e-phase1.md`
- Phase 2a inspect + calibration: `docs/wasmcm-interpreter-replacement-option-e-phase2a.md`
- Phase 2b walker + inspect: `docs/wasmcm-interpreter-replacement-option-e-phase2b.md`
- Phase 2c orchestrator + wiring: `docs/wasmcm-interpreter-replacement-option-e-phase2c.md`
- Phase 2d resource-table primitive: `docs/wasmcm-interpreter-replacement-option-e-phase2d.md`
- Phase 2e nested components: `docs/wasmcm-interpreter-replacement-option-e-phase2e.md`
- Phase 2f defined-inline resources: `docs/wasmcm-interpreter-replacement-option-e-phase2f.md`
- Phase 2g adopt-instantiate + wasi:cli/run: `docs/wasmcm-interpreter-replacement-option-e-phase2g.md`
- Phase 2h primitive-type non-scalar trampolines: `docs/wasmcm-interpreter-replacement-option-e-phase2h.md`
- Parent plan: `docs/wasmcm-interpreter-replacement-plan.md` §Option E
