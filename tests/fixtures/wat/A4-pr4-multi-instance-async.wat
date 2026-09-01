;; Batch 69 (PR 4 Phase G) — canonical multi-instance transpile fixture.
;;
;; Purpose: prove PR 4 (batches 63–68) end-to-end via a self-contained
;; fixture that lives entirely inside this repo. Locks the PR 4 emit
;; shape in a committed snapshot:
;;
;;   (a) `const _drivers = [];` — the per-instance driver-map array.
;;   (b) `_drivers[<g>] = { suspend, invoke, abortAndReset }` — one
;;       façade entry per real `Instantiate` core-instance.
;;   (c) `_SUSPENSION_BACKENDS[<backend>].bindInstance(_inst_<g>, ...)`
;;       — the per-instance post-`instantiate` bind loop (batch 67 Phase
;;       C, src/emit/transpile.rs :6249).
;;   (d) `const _driver = _drivers[<primary>];` — the D5 backward-compat
;;       alias (batch 64 §D5) that lets primary-consumer wrap sites keep
;;       the pre-batch-67 `_driver.suspend(...)` text byte-invariantly.
;;   (e) `_wasmImports["$root"]["<log-non-primary>"] = _drivers[<i>]
;;       .suspend(...)` — the non-primary-consumer wrap site that
;;       differentiates from the primary alias form (batch 66 Phase B
;;       `SuspendSite::PerInstanceDriver`).
;;
;; Structural sibling of A0-multi-inst-core.wat with two differences:
;;   * async-imports=log-a,log-b are the ONLY difference in transpile
;;     options — the fixture bytes are re-authored (not shared) so the
;;     comments carry the batch-69 authority + PR-4-shape rationale
;;     rather than the walk-correctness rationale that made A0.
;;   * `log-a` reaches `$app_a_i` (the primary — first canon-lift's
;;     memory is `$mem_a`, so `detect_primary` returns global ci 0);
;;     `log-b` reaches `$app_b_i` (global ci 1, non-primary). Marking
;;     both `--async-imports=log-a,log-b` exercises BOTH shapes at once:
;;     `log-a` emits `_driver.suspend(...)` (via the D5 alias), `log-b`
;;     emits `_drivers[1].suspend(...)` (via `PerInstanceDriver`).
;;
;; No multi-consumer WIT imports — each of `log-a` / `log-b` is
;; consumed by exactly one core-instance, so batch 68's fail-loud bail
;; at src/emit/transpile.rs :5900 does NOT trigger. This is the
;; canonical "PR 4 works end-to-end" fixture; multi-consumer bail is
;; exercised elsewhere via the fail-loud negative test.
;;
;; Authorities:
;;   * `docs/design-async-phase-b-pr4-per-instance-driver-map-scout.md`
;;     (batch 63) — Phase B PR 4 scout scope; §10 named the eventual
;;     canonical fixture.
;;   * `docs/design-async-phase-b-pr4-subscout-multi-consumer.md`
;;     (batch 64) — §10 refined the estimate: "eliminated the 500–1500
;;     line snapshot (covered by hand-authored 2-instance WATs of ~30–50
;;     lines each)."
;;
;; Rebuild:
;;   wasm-tools parse \
;;     tests/fixtures/wat/A4-pr4-multi-instance-async.wat \
;;     -o tests/fixtures/wasm/A4-pr4-multi-instance-async.wasm
(component
  (type $log_ty (func (param "n" u32)))
  (import "log-a" (func $log_a_h (type $log_ty)))
  (import "log-b" (func $log_b_h (type $log_ty)))

  (core func $log_a_c (canon lower (func $log_a_h)))
  (core func $log_b_c (canon lower (func $log_b_h)))

  (core instance $env_a_i (export "log" (func $log_a_c)))
  (core instance $env_b_i (export "log" (func $log_b_c)))

  (core module $app
    (import "env" "log" (func $log (param i32)))
    (func $run (export "run") (param i32) (result i32)
      local.get 0
      call $log
      local.get 0
    )
    (memory (export "memory") 1)
  )

  (core instance $app_a_i (instantiate $app
    (with "env" (instance $env_a_i))
  ))
  (core instance $app_b_i (instantiate $app
    (with "env" (instance $env_b_i))
  ))

  (alias core export $app_a_i "run" (core func $run_a))
  (alias core export $app_a_i "memory" (core memory $mem_a))
  (alias core export $app_b_i "run" (core func $run_b))
  (alias core export $app_b_i "memory" (core memory $mem_b))

  (type $run_ty (func (param "x" u32) (result u32)))
  (func $run_a_l (type $run_ty) (canon lift (core func $run_a) (memory $mem_a)))
  (func $run_b_l (type $run_ty) (canon lift (core func $run_b) (memory $mem_b)))
  (export "run-a" (func $run_a_l))
  (export "run-b" (func $run_b_l))
)
