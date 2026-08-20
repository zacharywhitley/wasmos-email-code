;; Task #11 Gap D — resource static import on iface-literal wire.
;;
;; Purpose: no fixture places [static]session.<name> in a core
;; module. Static-method mangling is a distinct canonical-ABI form
;; from method/constructor; the walker's Instance-typed-export scan
;; must also traverse for statics. Companion [method] and canon
;; resource-drop imports keep the surrounding shape realistic.
;;
;; Compiled via wasm-tools component embed + new against
;; 84-static-import.wit, world w.
(module
  (import "local:demo/registry" "[static]session.make-default" (func $md   (result i32)))
  (import "local:demo/registry" "[method]session.get-id"        (func $gi   (param i32) (result i32)))
  (import "local:demo/registry" "[resource-drop]session"        (func $drop (param i32)))
  (func (export "run") (result i32)
    (local $h i32)
    call $md
    local.tee $h
    call $gi
    local.get $h
    call $drop)
  (memory (export "memory") 1))
