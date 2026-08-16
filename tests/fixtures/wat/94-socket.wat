(module
  (import "local:sock/iface-a" "sum" (func $sum (param i32 i32) (result i32)))
  (memory (export "memory") 1)
  (global $heap (mut i32) (i32.const 1024))
  (func $realloc (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    (local $p i32)
    (local.set $p (global.get $heap))
    (local.set $p (i32.and (i32.add (local.get $p) (i32.const 3)) (i32.const -4)))
    (global.set $heap (i32.add (local.get $p) (local.get 3)))
    (local.get $p))
  ;; pass(xs_ptr, xs_len) -> u32 — forwards to sum.
  (func (export "local:sock/iface-b#pass") (param i32 i32) (result i32)
    (call $sum (local.get 0) (local.get 1)))
)
