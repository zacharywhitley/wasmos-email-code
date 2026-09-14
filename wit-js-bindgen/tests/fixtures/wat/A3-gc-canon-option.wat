;; Batch 62 — minimal Gc-flagged component for fail-loud observability.
;;
;; Purpose: prove the batch-61 Phase B refusal is REACHABLE (live-tested)
;; rather than dead code. A single canon lift carrying the bare `gc`
;; canonical option (binary tag 0x09 — the WASM-GC ABI variant selector
;; documented at design/mvp/CanonicalABI.md §GC ABI variant). No memory /
;; realloc / post-return / async / callback / core-type companion options
;; — the fixture's ONLY point of interest is the `gc` flag.
;;
;; Expected behaviour on `transpile_component`:
;;   - wit-parser::decode() succeeds (Validator::new_with_features(
;;     WasmFeatures::all()) inside wit-parser flips cm_gc on).
;;   - `read_canon_options` (src/emit/transpile.rs:3404) captures
;;     `CanonOptions.is_gc_lane = true` per batch 61 Phase A.
;;   - The FIRST emit-side entry point that inspects a canon-lift's
;;     CanonOptions — `detect_primary` at src/emit/transpile.rs:8404 —
;;     encounters `is_gc_lane = true` and bail!()s with the batch-61
;;     Phase B message ("Gc canonical-option ... not implemented in this
;;     transpiler ... batch 61 Phase B").
;;
;; See docs/design-async-phase-c-gc-canon-option-consumer.md §10.1 for
;; the batch-62 sub-plan that this fixture implements.
;;
;; Rebuild:
;;   wasm-tools parse \
;;     tests/fixtures/wat/A3-gc-canon-option.wat \
;;     -o tests/fixtures/wasm/A3-gc-canon-option.wasm
(component
  (core module $m
    ;; Trivial lifted function body — its bit output is unobservable
    ;; because transpile bail!()s before any lift/lower codegen runs.
    (func $f (export "f") (result i32)
      i32.const 0
    )
  )
  (core instance $m_i (instantiate $m))
  (alias core export $m_i "f" (core func $f))
  (type $f_ty (func (result u32)))
  (func $f_l (type $f_ty)
    ;; Bare `gc` option — the ONLY canonical option on the lift. The
    ;; wasmparser 0.254 validator (validator/component.rs:2808-2821)
    ;; accepts a `gc`-only lift when `cm_gc` is on in WasmFeatures; the
    ;; `core-type` companion is only permitted on `canon lower`, per
    ;; validator/component.rs:2838-2840.
    (canon lift (core func $f) gc))
  (export "f" (func $f_l))
)
