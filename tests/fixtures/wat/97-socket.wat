;; Socket component core module — exports iface-b.classify(n: u32)
;; that returns a variant `shape { small(u32), medium(u32), large(f64) }`.
;; Also takes an option<u32> arg to exercise option indirection.
;;
;; The socket's core module speaks the canonical ABI variant flat
;; encoding: (disc, payload_slot_0). Since medium/small have u32
;; payloads and large has f64, the join is (i32, i64) — the payload
;; slot is an i64 view that we bitcast for the f64 case.
;;
;; Actually — canon-lift variants with mixed-type arms use join(...)
;; per the spec which picks the widest per position. small/medium
;; are u32 (1 slot), large is f64 (1 slot at f64 width). The join
;; is 1 slot at i64/f64 width. For simplicity this fixture uses
;; ONLY u32-payload arms so the join is (i32, i32) — one disc + one
;; u32 payload.
;;
;; Signature:
;;   classify(threshold-disc, threshold-val, n) -> ret_ptr
;;   ret_ptr[0..1] = disc (0=small,1=medium,2=large)
;;   ret_ptr[4..8] = payload (u32 for all three arms)
(module
  (import "local:sock/iface-a" "identity" (func $id (param i32) (result i32)))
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
  ;; classify(threshold_disc, threshold_val, n) -> ret_ptr
  ;;
  ;; option<u32> flat encoding: (disc, val) — 2 slots. Since option
  ;; contains a variant, JS caller upgrades to indirect (1 slot) but
  ;; wasm target uses flat (per canonical). The trampoline bridges.
  ;;
  ;; If threshold is present and n < threshold: small(n).
  ;; If threshold is present and n >= threshold: large(n).
  ;; If threshold is absent: medium(n).
  (func (export "local:sock/iface-b#classify")
        (param i32 i32 i32) (result i32)
    (local $ret i32) (local $n i32) (local $disc i32) (local $val i32)
    (local.set $n (call $id (local.get 2)))
    (local.set $val (local.get $n))
    ;; disc = threshold_present ? (n < threshold ? 0 : 2) : 1
    (if (i32.eqz (local.get 0))
      (then (local.set $disc (i32.const 1)))
      (else
        (if (i32.lt_u (local.get $n) (local.get 1))
          (then (local.set $disc (i32.const 0)))
          (else (local.set $disc (i32.const 2))))))
    (local.set $ret
      (call $realloc (i32.const 0) (i32.const 0) (i32.const 4) (i32.const 8)))
    (i32.store          (local.get $ret) (local.get $disc))
    (i32.store offset=4 (local.get $ret) (local.get $val))
    (local.get $ret))
  (func (export "cabi_post_local:sock/iface-b#classify") (param i32))
)
