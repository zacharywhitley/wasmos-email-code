;; Socket component core module — imports iface-a.pack-and-sum (compound
;; POD record ARG/RETURN) and exports iface-b.sum-of-packed(x, y, scale)
;; which internally forwards through iface-a and returns the compound's
;; `sum` field.
;;
;; The exported entrypoint's SIGNATURE is scalar (u32, u32, f32) -> u32,
;; so the world-level (ctx-typed) trampoline is trivially the Phase 2g
;; scalar shim. The INTERNAL socket→plug boundary carries the compound
;; record; that's the boundary Phase 2j's sig-typed compound extractor
;; must reach.
;;
;; When the socket calls iface-a.pack-and-sum through wac-plug:
;;   - It lowers args flat (i32, i32, f32) into its own memory. The
;;     socket then passes them + a return-area pointer (in socket
;;     memory) to the trampoline. The trampoline must copy socket's
;;     return-area layout in and out with the correct 12-byte size —
;;     the Phase 2i baseline hardcoded 16 bytes here, which is silent
;;     over-read + over-write corruption when the record is only 12
;;     bytes. Phase 2j's RecordPod size tracking closes that gap.
(module
  (import "local:sock/iface-a" "pack-and-sum"
    (func $pack (param i32 i32 f32 i32)))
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
  ;; sum-of-packed(x, y, scale) -> u32
  ;; Sum is the first u32 field of the returned packed record.
  (func (export "local:sock/iface-b#sum-of-packed")
        (param i32 i32 f32) (result i32)
    (local $ret_ptr i32)
    (local $sum i32)
    ;; Allocate the 12-byte return-area for the compound record in
    ;; socket's own memory. The trampoline copies from plug's return
    ;; area (in plug memory) INTO this buffer.
    (local.set $ret_ptr
      (call $realloc (i32.const 0) (i32.const 0) (i32.const 4) (i32.const 12)))
    ;; Call trampoline. Args: (x, y, scale, ret_ptr).
    (call $pack (local.get 0) (local.get 1) (local.get 2) (local.get $ret_ptr))
    (local.set $sum (i32.load (local.get $ret_ptr)))
    ;; If the trampoline's return-copy over-read + over-wrote (Phase 2i
    ;; behavior with hardcoded 16-byte memcpy), the extra 4 bytes past
    ;; the record could clobber $sum or an adjacent slot. Phase 2j's
    ;; 12-byte accurate memcpy prevents that.
    (local.get $sum))
)
