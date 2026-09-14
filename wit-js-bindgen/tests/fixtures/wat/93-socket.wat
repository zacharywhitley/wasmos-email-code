;; Socket component core module — imports iface-a.greet, exports
;; iface-b.welcome (which just re-echoes the input via greet).
;; Exercises the Phase 2h cross-scope non-scalar trampoline.
(module
  (import "local:sock/iface-a" "greet" (func $greet (param i32 i32 i32)))
  (memory (export "memory") 1)
  (global $heap (mut i32) (i32.const 1024))
  (func $realloc (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    (local $p i32)
    (local.set $p (global.get $heap))
    (local.set $p (i32.and
      (i32.add (local.get $p) (i32.const 3))
      (i32.const -4)))
    (global.set $heap (i32.add (local.get $p) (local.get 3)))
    (local.get $p))
  ;; welcome(who_ptr, who_len) -> ret_ptr — calls greet(who), forwards result.
  (func (export "local:sock/iface-b#welcome") (param i32 i32) (result i32)
    (local $inner_ret i32) (local $out_ret i32)
    ;; Allocate 8-byte return area for the inner greet call.
    (local.set $inner_ret
      (call $realloc (i32.const 0) (i32.const 0) (i32.const 4) (i32.const 8)))
    ;; greet(who_ptr, who_len, inner_ret)
    (call $greet (local.get 0) (local.get 1) (local.get $inner_ret))
    ;; Allocate outer return area (8 bytes).
    (local.set $out_ret
      (call $realloc (i32.const 0) (i32.const 0) (i32.const 4) (i32.const 8)))
    ;; Copy [inner_ret+0, inner_ret+4] into $out_ret.
    (i32.store (local.get $out_ret) (i32.load (local.get $inner_ret)))
    (i32.store (i32.add (local.get $out_ret) (i32.const 4))
               (i32.load (i32.add (local.get $inner_ret) (i32.const 4))))
    (local.get $out_ret))
  (func (export "cabi_post_local:sock/iface-b#welcome") (param i32))
)
