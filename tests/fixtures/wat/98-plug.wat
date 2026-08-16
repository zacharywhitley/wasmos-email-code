;; Plug component core module — exports iface-a.pack-and-sum which
;; carries a compound POD record ARG and a compound POD record RETURN
;; across the wac-plug INTERNAL boundary. Exercises Phase 2j's
;; sig-typed compound-with-fields extractor (the world does not
;; import/export iface-a; its WIT types are only recoverable via
;; wasmparser sig extraction).
;;
;; Canonical ABI encoding for pack-and-sum:
;;   Params flat-slots = 3 (x: i32, y: i32, scale: f32) — passed FLAT.
;;   Return: indirect ({sum: u32, scaled_x: f32, scaled_y: f32}) —
;;     return-area pointer supplied by caller, 12 bytes at align 4.
(module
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
  (func (export "local:sock/iface-a#pack-and-sum")
        (param i32 i32 f32) (result i32)
    (local $ret i32)
    (local.set $ret
      (call $realloc (i32.const 0) (i32.const 0) (i32.const 4) (i32.const 12)))
    (i32.store          (local.get $ret)
      (i32.add (local.get 0) (local.get 1)))
    (f32.store offset=4 (local.get $ret)
      (f32.mul (f32.convert_i32_s (local.get 0)) (local.get 2)))
    (f32.store offset=8 (local.get $ret)
      (f32.mul (f32.convert_i32_s (local.get 1)) (local.get 2)))
    (local.get $ret))
  (func (export "cabi_post_local:sock/iface-a#pack-and-sum") (param i32))
)
