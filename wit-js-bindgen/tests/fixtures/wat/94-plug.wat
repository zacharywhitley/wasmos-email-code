(module
  (memory (export "memory") 1)
  (global $heap (mut i32) (i32.const 1024))
  (func $realloc (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    (local $p i32)
    (local.set $p (global.get $heap))
    (local.set $p (i32.and (i32.add (local.get $p) (i32.const 3)) (i32.const -4)))
    (global.set $heap (i32.add (local.get $p) (local.get 3)))
    (local.get $p))
  ;; sum(xs_ptr, xs_len) -> u32 (scalar). Sums the u32 list.
  (func (export "local:sock/iface-a#sum") (param i32 i32) (result i32)
    (local $acc i32) (local $i i32)
    (local.set $acc (i32.const 0))
    (local.set $i (i32.const 0))
    (block $exit
      (loop $lp
        (br_if $exit (i32.ge_u (local.get $i) (local.get 1)))
        (local.set $acc (i32.add (local.get $acc)
          (i32.load (i32.add (local.get 0) (i32.shl (local.get $i) (i32.const 2))))))
        (local.set $i (i32.add (local.get $i) (i32.const 1)))
        (br $lp)))
    (local.get $acc))
)
