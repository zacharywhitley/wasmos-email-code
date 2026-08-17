;; Plug component core module — exports iface-a.get-status(id) which
;; returns a `result<enum status-code, enum err-code>` across the
;; wac-plug INTERNAL boundary. This is the exact shape that trapped
;; adopted wasi:filesystem/types#[method]descriptor.get-type in the
;; Phase 2ℓ trap diagnosis: two-enum variant return.
;;
;; Canonical ABI encoding for get-status:
;;   Param: id (u32) — 1 flat i32 slot.
;;   Return: indirect result<enum, enum>:
;;     - disc:    1 byte (canonical 1-byte disc for 2-case variant)
;;     - payload: 1 byte (enum-in-enum, both 1-byte since <256 cases)
;;     - total:   2 bytes at align 1 (canonical `result<A, B>` layout).
;;   Return-area pointer supplied by caller (canonical indirect).
;;
;; Before Phase 2ℓ.6 the sig-typed extractor collapsed this return
;; to `WitPrimType::Aggregate` and the trampoline emitted an 8-byte
;; memcpy that clobbered 6 stale bytes of the caller's ret-area
;; window (silent corruption of adjacent locals / return-areas).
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
  ;; get-status(id) -> ret_ptr
  ;;   id == 0  -> err(err-code::not-found)      = (disc=1, payload=1)
  ;;   id == 1  -> ok(status-code::ready)        = (disc=0, payload=0)
  ;;   id == 2  -> ok(status-code::running)      = (disc=0, payload=1)
  ;;   id == 3  -> ok(status-code::stopped)      = (disc=0, payload=2)
  ;;   id >= 4  -> err(err-code::invalid-input)  = (disc=1, payload=0)
  (func (export "local:sock/iface-a#get-status")
        (param i32) (result i32)
    (local $ret i32) (local $disc i32) (local $payload i32)
    ;; Compute (disc, payload) from id.
    (if (i32.eq (local.get 0) (i32.const 0))
      (then (local.set $disc (i32.const 1)) (local.set $payload (i32.const 1)))
      (else (if (i32.eq (local.get 0) (i32.const 1))
        (then (local.set $disc (i32.const 0)) (local.set $payload (i32.const 0)))
        (else (if (i32.eq (local.get 0) (i32.const 2))
          (then (local.set $disc (i32.const 0)) (local.set $payload (i32.const 1)))
          (else (if (i32.eq (local.get 0) (i32.const 3))
            (then (local.set $disc (i32.const 0)) (local.set $payload (i32.const 2)))
            (else (local.set $disc (i32.const 1)) (local.set $payload (i32.const 0))))))))))
    ;; Allocate 2-byte return area at align 1.
    (local.set $ret
      (call $realloc (i32.const 0) (i32.const 0) (i32.const 1) (i32.const 2)))
    (i32.store8          (local.get $ret) (local.get $disc))
    (i32.store8 offset=1 (local.get $ret) (local.get $payload))
    (local.get $ret))
  (func (export "cabi_post_local:sock/iface-a#get-status") (param i32))
)
