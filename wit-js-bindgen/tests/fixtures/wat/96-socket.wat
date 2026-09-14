;; Socket component core module — imports iface-a.add (scalar) and
;; exports iface-b.pack-and-sum(p: point) -> {sum, orig}.
;;
;; Top-level export carries a POD record ARG and a POD record RETURN
;; (with mixed u32 + f32 field types). Exercises Phase 2i's ctx-typed
;; trampoline for both COMPOUND PARAM (flat-passed since flat_slots<=16
;; and no variant) and INDIRECT RETURN (record flat_slots > 1).
;;
;; Canonical ABI encoding:
;;   pack-and-sum(x, y, scale) -> ret_ptr
;;   ret_ptr layout: [sum: u32; scaled_x: f32; scaled_y: f32] (12 bytes)
(module
  (import "local:sock/iface-a" "add" (func $add (param i32 i32) (result i32)))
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
  ;; pack-and-sum(x, y, scale) -> ret_ptr
  (func (export "local:sock/iface-b#pack-and-sum")
        (param i32 i32 f32) (result i32)
    (local $ret i32) (local $sum i32)
    (local.set $sum (call $add (local.get 0) (local.get 1)))
    (local.set $ret
      (call $realloc (i32.const 0) (i32.const 0) (i32.const 4) (i32.const 12)))
    (i32.store          (local.get $ret) (local.get $sum))
    (f32.store offset=4 (local.get $ret)
      (f32.mul (f32.convert_i32_s (local.get 0)) (local.get 2)))
    (f32.store offset=8 (local.get $ret)
      (f32.mul (f32.convert_i32_s (local.get 1)) (local.get 2)))
    (local.get $ret))
  (func (export "cabi_post_local:sock/iface-b#pack-and-sum") (param i32))
)
