;; Task #11 Gap C — resource constructor import on iface-literal wire.
;;
;; Purpose: no existing fixture places [constructor]session in a core
;; module's import section. The walker's Instance-typed-export scan
;; must resolve constructor imports so PR 3's Asyncify allow-list can
;; wrap them; a None here would silently exclude constructor
;; asyncification. Adds a sibling [method]session.get to prove the
;; constructor's addition did not shadow the existing method path,
;; and a [resource-drop]session to pin canon-intrinsic negatives.
;;
;; Compiled via wasm-tools component embed + new against
;; 82b-constructor-import.wit, world w.
(module
  (import "local:demo/counter" "[constructor]session"   (func $ctor (param i32) (result i32)))
  (import "local:demo/counter" "[method]session.get"    (func $get  (param i32) (result i32)))
  (import "local:demo/counter" "[resource-drop]session" (func $drop (param i32)))
  (func (export "run") (param i32) (result i32)
    local.get 0
    call $ctor
    local.tee 0
    call $get
    local.get 0
    call $drop)
  (memory (export "memory") 1))
