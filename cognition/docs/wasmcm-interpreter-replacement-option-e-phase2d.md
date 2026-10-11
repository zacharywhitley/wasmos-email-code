# Option E Phase 2d — packed resource-table primitive landed in wit-js-bindgen

**Date:** 2026-08-14
**Status:** Phase 2d (resource-table primitive) **landed** on
`wit-js-bindgen` feature branch `feat/option-e-phase2d-resource-table`
at [`aa988dc`](https://github.com/tegmentum/wit-js-bindgen/commit/aa988dc).
Additive JS_RUNTIME extension; no emitter integration — Phase 2c
(orchestrator + cross-module wiring) will be the first consumer.
**Parent docs:**
[`wasmcm-interpreter-replacement-plan.md`](wasmcm-interpreter-replacement-plan.md)
§Option E,
[`wasmcm-interpreter-replacement-option-e-phase2a.md`](wasmcm-interpreter-replacement-option-e-phase2a.md)
§1.4 (handle-table coordination — the gap this primitive fills),
[`wasmcm-interpreter-replacement-option-e-phase2b.md`](wasmcm-interpreter-replacement-option-e-phase2b.md)
(prior landing).
**Scope:** wit-js-bindgen additions only. No cognition source changes;
no wasm-cm changes.

---

## 0. TL;DR

Landed the Phase 2a §1.4 handle-table gap as a **parallel primitive**
(Option (b) per Phase 2a — less blast radius than extending the flat
`_makeHandleTable`).

- **Added to `src/marshal.rs`** (JS_RUNTIME string):
  - `const T_FLAG = 1 << 30;` — owned/borrowed bit marker
  - `const HANDLE_TABLES = [];` — cross-scope registry
  - `function _makeResourceTable(scopeIndex)` — table constructor
    with slot 0 reserved, free-list stack, bidirectional
    rep/wrapper Maps, scope-index registration
  - `function _rscTableCreate(t, rep, owned)` +
    `_rscTableCreateOwn` + `_rscTableCreateBorrow`
  - `function _rscTableGet(t, handle)` — returns
    `{ rep, owned }` per canonical-ABI semantics
  - `function _rscTableRemove(t, handle)` — pushes handle to
    free-list, returns `{ rep, owned }` so caller can decide
    drop behavior based on the owned flag
  - `function _rscCaptureSet` / `_rscCaptureGetWrapper` /
    `_rscCaptureGetRep` / `_rscCaptureDelete` — bidirectional
    JS-identity preservation

- **New test file `tests/resource_table.rs`** (10 tests, all pass):
  - 5 shape assertions on JS_RUNTIME (verify each function + constant
    appears with correct signature)
  - 5 Node subprocess drivers exercising:
    - Round-trip own + borrow + slot reuse
    - Capture-table identity preservation + bidirectional lookup
    - Handle-0 rejection + stale-handle rejection + double-remove rejection
    - Scope-index registration across multiple tables (`HANDLE_TABLES[1]`,
      `[2]`, `[3]`) + cross-table slot isolation
    - `_makeResourceTable` scope-index validation (rejects negative,
      fractional, non-numeric)

- **Blesses `tests/expected/**/*.mjs` snapshots** — the runtime string
  is inlined verbatim into every generated `.mjs`, so every snapshot
  picks up ~88 lines. No emitter-visible surface change; snapshot
  deltas are runtime-string-only.

**Test totals**: 83 pass, 0 fail. Was 73 pass at Phase 2b; +10 for the
new resource_table tests.

## 1. Semantic contract

The primitive fulfills three canonical-ABI-conformant guarantees the
flat `_makeHandleTable` does NOT model, per Phase 2a §1.4:

1. **own vs borrow distinction**. Owned handles must be dropped by
   the scope that created them; borrowed handles must not. The
   primitive stores the flag as `entry.owned` (boolean) and returns
   it from `_rscTableGet` / `_rscTableRemove` so callers can consult
   it before triggering a destructor. Wrong flag = silent
   use-after-free.

2. **scope-index registration**. Every table registers itself in
   `HANDLE_TABLES[scopeIndex]` at construction. Phase 2c's
   cross-module wiring machinery (which sees handle values crossing
   `wac-plug` adapter boundaries between distinct components) will
   look up destination tables by scope index.

3. **JS-side identity preservation**. `_rscCaptureSet(t, rep,
   wrapper)` populates two Maps so:
   - `_rscCaptureGetWrapper(t, rep)` returns the JS wrapper the guest
     will see on subsequent passes of the same rep back into JS
   - `_rscCaptureGetRep(t, wrapper)` returns the rep for a JS
     wrapper the host is about to hand to the guest

## 2. What Phase 2d intentionally does NOT do

- **No emitter integration.** `src/emit/js.rs` still calls
  `_makeHandleTable()` at import shim boundaries. The parallel
  primitive is standalone until Phase 2c wires it into transpile
  output. Deliberate — Option (b) discipline.
- **No packed-array layout under the hood.** Phase 2a §1.4 cited jco's
  packed `[scope|T_FLAG, rep|T_FLAG]` array as the reference storage.
  The primitive here matches the **semantic** contract (T_FLAG as
  module-scope constant, HANDLE_TABLES registry, bidirectional
  identity Maps) using JS objects for slot storage. Packing to a
  single flat array is a memory optimization deferred to Phase 2c or
  later — the accessor surface stays stable across that change.
- **No cross-scope handle translation.** Handles crossing wac-plug
  adapter boundaries between distinct components need scope
  translation. Phase 2c owns that (the wiring resolver knows the
  source and destination scopes; the resource table doesn't).

## 3. What Phase 2c will consume

- Per-resource-type `HANDLE_TABLES[scopeIndex]` lookups when emitting
  cross-module import trampolines. The scope-index assignment happens
  at emit time (Phase 2c walker maps resource-import declarations to
  stable scope indices; primitive already accepts arbitrary integer
  scope indices).
- `_rscTableGet` return-shape `{ rep, owned }` when a trampoline
  needs to check ownership before dispatching a destructor.
- `_rscCaptureSet` / `_rscCaptureGetWrapper` for the wrapper-identity
  layer the wasi-polyfill code may rely on.

## 4. Test coverage

The 5 Node-subprocess drivers cover the failure modes Phase 2a §1.4
flagged as silent-correctness risks. Rerun via `cargo test -p
wit-js-bindgen --test resource_table`; skipped rather than failed if
Node is not on PATH (matches `tests/jspi.rs` discipline).

## 5. Phase 2c handoff

Prerequisites for Phase 2c emitter code to land:

1. **Calibration bench at low load** — refined jco baseline vs current
   cognition adopt under matched subprocess-per-iter methodology.
   Still parked (bench window blocked by openj9/sjlj repros +
   accumulated compile heat; see
   [`wasmcm-interpreter-replacement-plan.md`](wasmcm-interpreter-replacement-plan.md)
   §5.5.5.1).
2. **User competitiveness-bar declaration** — MET 2026-08-13
   (subprocess-per-iter parity vs ORT Web 85.5 ms — post-Option-E
   projected ~2.2× behind that bar).

Phase 2c code scope per Phase 2a §5.3 remains ~500-700 LOC (the
orchestrator + cross-module wiring resolver) — Phase 2d does not
change that estimate. The primitive is now standing infrastructure
Phase 2c can rely on.

## 6. Cross-refs

- Phase 1 scoping: `docs/wasmcm-interpreter-replacement-option-e-phase1.md`
- Phase 2a inspect + calibration: `docs/wasmcm-interpreter-replacement-option-e-phase2a.md`
  §1.4 (handle-table coordination gap) + §5.3 (competitiveness bar)
- Phase 2b walker + inspect CLI: `docs/wasmcm-interpreter-replacement-option-e-phase2b.md`
- Parent plan: `docs/wasmcm-interpreter-replacement-plan.md` §Option E
- Blocked calibration: `docs/wasmcm-interpreter-replacement-plan.md` §5.5.5.1
- ExecuTorch browser fan-out (adjacent): `docs/executorch-browser-deployment-fanout-2026-08-14.md`
