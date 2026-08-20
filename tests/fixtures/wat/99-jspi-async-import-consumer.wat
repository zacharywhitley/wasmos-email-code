;; Pre-asyncified companion for the PR3.5d Consumer round-trip.
;;
;; Hand-authored core module that matches what the Consumer role's
;; emitted `instantiate()` expects: imports come in under the "$root"
;; namespace (world-level freestanding), matching what
;; `emit_instantiate` writes as `_wasmImports["$root"]["async-double"]`
;; at runtime. The transpile-role fixture (99-jspi-async-import.wasm)
;; is a component with the core module inside using `env` — a
;; different shape that only transpile can bridge.
;;
;; Exports the two names the driver looks for (`memory`,
;; `cabi_realloc`) so `bindInstance(instance, "memory",
;; "cabi_realloc")` can wire the state machine. `call(x)` forwards to
;; the async-double import so a round-trip harness can observe the
;; suspend/rewind cycle.
;;
;; Generation flow (see tests/fixtures/README.md):
;;   wasm-tools parse 99-jspi-async-import-consumer.wat \
;;     -o /tmp/consumer.wasm
;;   wasm-opt --asyncify \
;;     --pass-arg=asyncify-imports@$root.async-double \
;;     /tmp/consumer.wasm \
;;     -o tests/fixtures/wasm/99-jspi-async-import.asyncify.wasm

(module
  (import "$root" "async-double" (func $ad (param i32) (result i32)))
  (memory (export "memory") 2)
  (global $bump (mut i32) (i32.const 1024))
  (func (export "call") (param i32) (result i32)
    local.get 0
    call $ad
  )
  (func (export "cabi_realloc")
        (param $old_ptr i32) (param $old_size i32)
        (param $align i32) (param $new_size i32)
        (result i32)
    (local $ptr i32)
    global.get $bump
    local.set $ptr
    global.get $bump
    local.get $new_size
    i32.add
    global.set $bump
    local.get $ptr
  )
)
