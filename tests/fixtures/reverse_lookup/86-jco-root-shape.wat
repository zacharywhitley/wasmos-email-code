;; Task #11 Gap A — jco `$root` core-import wire shape.
;;
;; Purpose: existing env-family fixtures resolve to the `$root`
;; TERMINAL (i.e. `Some(("$root", <wit>))`) but none write literal
;; `$root` as the core-side import module-name — the jco /
;; wit-component convention. This fixture is the first concrete
;; assertion that the reverse walker's step-1 strict compare
;; (`args[i].name == imp_mod`) matches when both the Instantiate
;; arg name and the core module's import module-name are literal
;; `$root`.
;;
;; Structure:
;;   * component-level import "double" (world-freestanding, WIT ns
;;     `$root`).
;;   * canon lower "double" → core func 0.
;;   * core instance 0 = FromExports bag exporting "double".
;;   * core module $app imports (`$root`, `double`).
;;   * core instance 1 = Instantiate $app with arg name "$root"
;;     bound to core instance 0.
;;   * component export "call" — canon lift of $app.call.
;;
;; Exercises: literal `$root` wire mod-name at the CORE import
;; boundary, walking to a `$root` freestanding-WIT terminal.
;;
;; Rebuild:
;;   wasm-tools parse \
;;     tests/fixtures/reverse_lookup/86-jco-root-shape.wat \
;;     -o tests/fixtures/reverse_lookup/86-jco-root-shape.wasm
(component
  (type $ty (func (param "x" u32) (result u32)))
  (import "double" (func $double_h (type $ty)))
  (core func $double_c (canon lower (func $double_h)))
  (core instance $root_i (export "double" (func $double_c)))
  (core module $app
    (import "$root" "double" (func $d (param i32) (result i32)))
    (func $call (export "call") (param i32) (result i32)
      local.get 0
      call $d)
    (memory (export "memory") 1))
  (core instance $app_i (instantiate $app
    (with "$root" (instance $root_i))))
  (alias core export $app_i "call" (core func $call))
  (alias core export $app_i "memory" (core memory $mem))
  (type $call_ty (func (param "x" u32) (result u32)))
  (func $call_l (type $call_ty) (canon lift (core func $call) (memory $mem)))
  (export "call" (func $call_l)))
