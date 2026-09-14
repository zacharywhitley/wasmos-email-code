;; Task #11 Gap B — plain (non-method, non-resource) iface func on
;; the interface-literal wire shape.
;;
;; Purpose: 82-imported-resource covers [method]session.increment on
;; the (local:demo/iface, fn-name) wire; no fixture exercises a plain
;; iface func on that wire shape. Guards against a regression where
;; the walker's Instance-typed-export scan only recognises
;; [method]-prefixed names on interface literals.
;;
;; Core-side WAT (compiled via wasm-tools component embed + new
;; against 83-iface-plain-func.wit, world w).
(module
  (import "local:demo/calc" "double" (func $d (param i32) (result i32)))
  (func (export "run") (param i32) (result i32)
    local.get 0
    call $d)
  (memory (export "memory") 1))
