;; Synthetic nested-component fixture for Option E Phase 2e tests.
;;
;; Structure:
;;   - Root component defines a nested component `$inner`.
;;   - `$inner` contains one core module `$m` exporting `add-one`.
;;   - Root instantiates `$inner` as a component-instance.
;;   - Root aliases `$inner`'s export back into root scope.
;;   - Root canon-lifts and re-exports.
;;
;; Exercises: nested-component-Instantiate + component-instance-export
;; aliasing at root scope. Simplest possible nested-component shape.
(component
  (component $inner
    (core module $m
      (func $ao (export "add-one") (param i32) (result i32)
        local.get 0
        i32.const 1
        i32.add
      )
      (memory (export "memory") 1)
    )
    (core instance $m_i (instantiate $m))
    (alias core export $m_i "add-one" (core func $ao))
    (alias core export $m_i "memory" (core memory $mem))
    (type $ao_ty (func (param "n" u32) (result u32)))
    (func $ao_l (type $ao_ty) (canon lift (core func $ao) (memory $mem)))
    (export "add-one" (func $ao_l))
  )
  (instance $inner_i (instantiate $inner))
  (alias export $inner_i "add-one" (func $ao_outer))
  (export "add-one" (func $ao_outer))
)
