;; Synthetic component that canon-lowers a host-provided function.
;;
;; Structure:
;;   - component-level import "log-i32" — a function (i32) → nothing.
;;   - canon lower "log-i32" → core func in a synthetic instance.
;;   - core module $app imports env.log, calls it, returns 42.
;;   - component export "run" — canon lift of $app's `run`.
;;
;; Exercises: host-facing canon-lowered import wiring.
(component
  (type $log_ty (func (param "n" u32)))
  (import "log-i32" (func $log_h (type $log_ty)))
  (core func $log_c (canon lower (func $log_h)))
  (core instance $env_i (export "log" (func $log_c)))
  (core module $app
    (import "env" "log" (func $log (param i32)))
    (func $run (export "run") (result i32)
      i32.const 7
      call $log
      i32.const 42
    )
    (memory (export "memory") 1)
  )
  (core instance $app_i (instantiate $app
    (with "env" (instance $env_i))
  ))
  (alias core export $app_i "run" (core func $run))
  (alias core export $app_i "memory" (core memory $mem))
  (type $run_ty (func (result u32)))
  (func $run_l (type $run_ty) (canon lift (core func $run) (memory $mem)))
  (export "run" (func $run_l))
)
