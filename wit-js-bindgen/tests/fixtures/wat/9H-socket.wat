;; Phase 2ℓ.12 V7 — socket component core module.
;;
;; Imports the plug's iface-a.cell resource operations across the
;; wac-plug INTERNAL boundary. Exports iface-b.probe(init) which:
;;   1. Calls [constructor]cell(init) → handle.
;;   2. Calls [method]cell.peek(handle) → u32 payload.
;;   3. Drops the cell.
;;   4. Returns the payload.
;;
;; If the V7 fix is active, the trampoline delivers the raw rep to
;; the plug's peek → returns `init`.
;; If NOT active, the trampoline delivers a re-minted slot index →
;; plug reads unmapped low memory → returns 0 (silent corruption).
;;
;; probe(init) == init proves the fix is engaged.
(module
  (import "local:sock/iface-a" "[constructor]cell"
    (func $ctor (param i32) (result i32)))
  (import "local:sock/iface-a" "[method]cell.peek"
    (func $peek (param i32) (result i32)))
  (import "local:sock/iface-a" "[resource-drop]cell"
    (func $drop (param i32)))
  (memory (export "memory") 1)
  (global $heap (mut i32) (i32.const 1024))
  (func $realloc (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    (local $p i32)
    (local.set $p (global.get $heap))
    (local.set $p
      (i32.and
        (i32.add
          (local.get $p)
          (i32.sub (local.get 2) (i32.const 1)))
        (i32.sub (i32.const 0) (local.get 2))))
    (global.set $heap (i32.add (local.get $p) (local.get 3)))
    (local.get $p))

  ;; probe(init) -> u32
  (func (export "local:sock/iface-b#probe")
        (param i32) (result i32)
    (local $h i32) (local $v i32)
    (local.set $h (call $ctor (local.get 0)))
    (local.set $v (call $peek (local.get $h)))
    (call $drop (local.get $h))
    (local.get $v))
)
