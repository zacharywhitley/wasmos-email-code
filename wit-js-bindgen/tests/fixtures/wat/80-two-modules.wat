;; Synthetic 2-core-module component for Option E Phase 2c tests.
;;
;; Structure:
;;   - core module $lib   — exports `add(i32, i32) -> i32`.
;;   - core module $app   — imports `env.add`, exports `add-then-double`.
;;   - core instance $lib_i = instantiate($lib).
;;   - core instance $app_i = instantiate($app, env = $lib_i).
;;   - canon lift `add-then-double` from $app_i's core func.
;;   - component export `add-then-double`.
;;
;; Exercises: cross-module wiring (app.env → lib exports).
(component
  (core module $lib
    (func $add (export "add") (param i32 i32) (result i32)
      local.get 0
      local.get 1
      i32.add
    )
    (memory (export "memory") 1)
  )
  (core module $app
    (import "env" "add" (func $add (param i32 i32) (result i32)))
    (func $atd (export "add-then-double") (param i32 i32) (result i32)
      local.get 0
      local.get 1
      call $add
      i32.const 2
      i32.mul
    )
    (memory (export "memory") 1)
  )
  (core instance $lib_i (instantiate $lib))
  (core instance $app_i (instantiate $app
    (with "env" (instance $lib_i))
  ))
  (alias core export $app_i "add-then-double" (core func $atd))
  (alias core export $app_i "memory" (core memory $mem))
  (type $atd_ty (func (param "a" u32) (param "b" u32) (result u32)))
  (func $atd_l (type $atd_ty) (canon lift (core func $atd) (memory $mem)))
  (export "add-then-double" (func $atd_l))
)
