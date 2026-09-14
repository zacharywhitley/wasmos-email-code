;; Plug component core module — exports iface-a.dispatch(n: u32) which
;; returns a general variant `event { tick, ping(u32), reset }` across
;; the wac-plug INTERNAL boundary. This exercises the Phase 2ℓ.6 general
;; Variant path: variant with mixed payload/no-payload arms and a
;; u32-typed payload arm.
;;
;; Canonical ABI encoding for dispatch:
;;   Param: n (u32) — 1 flat i32 slot.
;;   Return: indirect variant<3 cases>:
;;     - disc:    1 byte (3 cases <= 256, so 1-byte disc)
;;     - align_up to payload_align = 4 (u32 arm), so pad 3 bytes
;;     - payload: 4 bytes at align 4
;;     - overall_align = max(1, 4) = 4
;;     - total:   align_up(1 + 3_pad + 4, 4) = 8 bytes
;;   Return-area pointer supplied by caller.
;;
;; Before Phase 2ℓ.6 this was WitPrimType::Aggregate → 8-byte memcpy
;; happened to match the canonical size in this case, but silently
;; skipped the discriminant guard — a garbage disc byte would flow
;; through and downstream code would misinterpret the payload.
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
  ;; dispatch(n) -> ret_ptr
  ;;   n == 0     -> tick        (disc=0, no payload)
  ;;   n == 999   -> reset       (disc=2, no payload)
  ;;   else       -> ping(n * 2) (disc=1, payload=n*2)
  (func (export "local:sock/iface-a#dispatch")
        (param i32) (result i32)
    (local $ret i32) (local $disc i32) (local $payload i32)
    (if (i32.eqz (local.get 0))
      (then (local.set $disc (i32.const 0)) (local.set $payload (i32.const 0)))
      (else (if (i32.eq (local.get 0) (i32.const 999))
        (then (local.set $disc (i32.const 2)) (local.set $payload (i32.const 0)))
        (else (local.set $disc (i32.const 1))
              (local.set $payload (i32.mul (local.get 0) (i32.const 2)))))))
    ;; Allocate 8-byte return area at align 4.
    (local.set $ret
      (call $realloc (i32.const 0) (i32.const 0) (i32.const 4) (i32.const 8)))
    (i32.store8         (local.get $ret) (local.get $disc))
    (i32.store  offset=4 (local.get $ret) (local.get $payload))
    (local.get $ret))
  (func (export "cabi_post_local:sock/iface-a#dispatch") (param i32))
)
