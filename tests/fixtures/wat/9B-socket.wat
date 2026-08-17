;; Socket component core module — imports iface-a.get-status (returns
;; `result<status-code, err-code>` at the wac-plug INTERNAL boundary)
;; and exports iface-b.status-tag(id) -> u32 which internally forwards
;; through iface-a and returns the disc byte encoded as a u32:
;;   0     -> ok  (with any payload byte)
;;   256   -> err (with any payload byte)
;;   >=512 -> discriminant guard failed (should never fire when 9B is
;;            wired correctly; a Phase 2ℓ.5 pre-fix run would hit here
;;            because the stale 8-byte memcpy corrupted the returned
;;            discriminant read-back).
;;
;; The exported signature is scalar (u32 -> u32) so the WORLD-level
;; ctx-typed trampoline path stays trivial. The INTERNAL socket→plug
;; boundary carries the `result<enum, enum>` — that's where Phase 2ℓ.6's
;; sig-typed variant-shape extractor fires.
;;
;; Return-area layout for `result<enum, enum>` per canonical ABI:
;;   [0..1] disc (u8, 0=ok / 1=err)
;;   [1..2] payload (u8, arm-specific enum discriminant)
;; Total: 2 bytes at align 1. Anything MORE than 2 bytes copied here is
;; silent over-write into srcMem's realloc window (the Phase 2ℓ.5 bug).
(module
  (import "local:sock/iface-a" "get-status"
    (func $get_status (param i32 i32)))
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
  ;; status-tag(id) -> u32
  ;;   Return 0    if get-status(id) == ok(_)
  ;;   Return 256  if get-status(id) == err(_)
  (func (export "local:sock/iface-b#status-tag")
        (param i32) (result i32)
    (local $ret_ptr i32) (local $disc i32) (local $payload i32)
    (local $sentinel i32)
    ;; Allocate 4 bytes for the ret area so a stale 8-byte over-write
    ;; from a Phase 2ℓ.5 pre-fix trampoline would clobber a follow-up
    ;; sentinel field (below). The result<enum,enum> only needs 2
    ;; bytes; padding to 4 keeps subsequent stores from getting
    ;; captured accidentally.
    (local.set $ret_ptr
      (call $realloc (i32.const 0) (i32.const 0) (i32.const 1) (i32.const 4)))
    ;; Write a sentinel just past the 2-byte return-area so a stale
    ;; 8-byte over-write would corrupt it. We check the sentinel
    ;; after the call.
    (i32.store8 offset=2 (local.get $ret_ptr) (i32.const 0xa5))
    (i32.store8 offset=3 (local.get $ret_ptr) (i32.const 0x5a))
    ;; Call trampoline. Args: (id, ret_ptr).
    (call $get_status (local.get 0) (local.get $ret_ptr))
    (local.set $disc    (i32.load8_u          (local.get $ret_ptr)))
    (local.set $payload (i32.load8_u offset=1 (local.get $ret_ptr)))
    ;; Verify the sentinel bytes past the return-area are intact.
    ;; A Phase 2ℓ.5 pre-fix trampoline's 8-byte memcpy over srcMem's
    ;; 4-byte alloc would clobber these; return >=512 to signal that.
    (if (result i32) (i32.eq
        (i32.load8_u offset=2 (local.get $ret_ptr))
        (i32.const 0xa5))
      (then (if (result i32) (i32.eq
          (i32.load8_u offset=3 (local.get $ret_ptr))
          (i32.const 0x5a))
        (then (i32.mul (local.get $disc) (i32.const 256)))
        (else (i32.const 512))))
      (else (i32.const 512))))
)
