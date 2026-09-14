;; Walk-correctness #3 — A0: two instantiations of the SAME core module,
;; each wired to a DIFFERENT synthetic env instance backing a distinct
;; canon-lowered top-level import.
;;
;; Baseline for the multi-activation family: unlike A1/A2 the multi-
;; plicity is at the CORE-instance layer, so per-`local_ci_idx` keying
;; already disambiguates the reverse walk today (no fix required). Both
;; `$app` instances present the wire (env, log) but resolve back to
;; distinct freestanding root imports (`log-a`, `log-b`).
;;
;; Structure:
;;   - two component-level freestanding imports `log-a`, `log-b`.
;;   - canon-lower each into two synthetic core instances $env_a_i,
;;     $env_b_i, each exporting "log".
;;   - one core module $app with (import "env" "log").
;;   - two Instantiate records for $app: $app_a_i with env=$env_a_i,
;;     $app_b_i with env=$env_b_i.
;;   - top-level exports "run-a" / "run-b" reach each app's `run`.
;;
;; Reverse walk expectation (both today and post-fix):
;;   * (scope=[], ci=<$app_a_i>, "env", "log") -> [("$root", "log-a")]
;;   * (scope=[], ci=<$app_b_i>, "env", "log") -> [("$root", "log-b")]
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
