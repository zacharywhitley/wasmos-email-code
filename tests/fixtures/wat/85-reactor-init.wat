;; Gap C reactor `_initialize` fixture.
;;
;; Synthetic component that models the wit-component `--reactor`
;; pattern: the guest module exports both a user function and an
;; `_initialize` reactor entry point. The user function's answer
;; depends on state set by `_initialize` — so a run that skips the
;; init returns a stale value; a run that fires the init first sees
;; the initialised value.
;;
;; Layout:
;;   - core module $reactor
;;       (global $marker (mut i32) i32.const 0)      ;; pre-init: 0
;;       (func $_initialize (export "_initialize")   ;; sets marker to 42
;;         i32.const 42 global.set $marker)
;;       (func $get-marker (export "get-marker") (result i32)
;;         global.get $marker)
;;   - one core-instance of $reactor.
;;   - canon lift `get-marker` from $reactor's exported core func.
;;   - component export `get-marker`.
;;
;; Assertion (Node driver in tests/transpile.rs): after
;; `instantiate(imports = {})`, calling `exp["get-marker"]()`
;; returns 42. If `emit_deferred_starts` fails to fire
;; `_initialize`, it returns 0.
(component
  (core module $reactor
    (global $marker (mut i32) i32.const 0)
    (func $init (export "_initialize")
      i32.const 42
      global.set $marker
    )
    (func $get (export "get-marker") (result i32)
      global.get $marker
    )
    (memory (export "memory") 1)
  )
  (core instance $r (instantiate $reactor))
  (alias core export $r "get-marker" (core func $get))
  (type $get_ty (func (result u32)))
  (func $get_l (type $get_ty) (canon lift (core func $get)))
  (export "get-marker" (func $get_l))
)
