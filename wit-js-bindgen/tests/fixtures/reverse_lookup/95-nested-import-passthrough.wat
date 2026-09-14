;; Task #11 Gap E — nested-component walk-out to top-level WIT import.
;;
;; Purpose: 91-wac-plug covers the composed multi-hop TERMINAL-empty
;; branch (nested walks land on CompFuncProv::Lift). No fixture
;; exercises the POSITIVE branch: an inner-scope core-module import
;; that the reverse walk chases OUT through
;; find_activating_instantiate to a top-level WIT import declaration.
;;
;; Structure:
;;   * root import "log" — top-level freestanding func (the walk's
;;     target terminal).
;;   * nested component $inner re-imports "log" (inner-scope Import).
;;     Inside $inner, "log" is canon-lowered into $env_i (core
;;     instance 0 = FromExports); core module $app imports env.log;
;;     core instance 1 = Instantiate $app (with env=$env_i).
;;   * root instantiates $inner (with "log"=$log_h) — outer Instantiate
;;     records `log` in args, and the reverse walk chases that arg
;;     back to root scope, landing on CompFuncProv::Import → returns
;;     ("$root", "log").
;;
;; Rebuild:
;;   wasm-tools parse \
;;     tests/fixtures/reverse_lookup/95-nested-import-passthrough.wat \
;;     -o tests/fixtures/reverse_lookup/95-nested-import-passthrough.wasm
(component
  (type $ty (func (param "n" u32)))
  (import "log" (func $log_h (type $ty)))
  (component $inner
    (import "log" (func $log_h (type $ty)))
    (core func $log_c (canon lower (func $log_h)))
    (core instance $env_i (export "log" (func $log_c)))
    (core module $app
      (import "env" "log" (func $log (param i32)))
      (func $run (export "run") (result i32)
        i32.const 7
        call $log
        i32.const 42)
      (memory (export "memory") 1))
    (core instance $app_i (instantiate $app
      (with "env" (instance $env_i))))
    (alias core export $app_i "run" (core func $run))
    (alias core export $app_i "memory" (core memory $mem))
    (type $run_ty (func (result u32)))
    (func $run_l (type $run_ty) (canon lift (core func $run) (memory $mem)))
    (export "run" (func $run_l)))
  (instance $inner_i (instantiate $inner
    (with "log" (func $log_h))))
  (alias export $inner_i "run" (func $run_outer))
  (export "run" (func $run_outer)))
