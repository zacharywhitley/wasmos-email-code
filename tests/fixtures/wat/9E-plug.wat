;; Plug component core module — exports iface-a.get-flags(id) which
;; returns a `result<perms, error-code>` across the wac-plug INTERNAL
;; boundary. `perms` is a flags type with 5 members. Same shape-class
;; as wasi:filesystem/types#descriptor.get-flags's `result<descriptor-
;; flags, error-code>` (7 flags, 1-byte payload) — the second of the
;; six aggregate fallbacks Phase 2ℓ.6 landing doc §4 called out.
;;
;; Canonical ABI layout on wasm32:
;;   flags perms (5 flags) → 1 byte, align 1 (u8 backing per canonical
;;     ABI: ≤8 flags bucket)
;;   result<perms, error-code>:
;;     - disc (1B) + align_up(1, 1) = 1 + 1 = 2B, align 1
;;
;; Before Phase 2ℓ.7 the sig-typed extractor treated `flags` as
;; Aggregate (no `Flags` arm in defined_to_prim), so the outer result
;; degraded to Aggregate → the trampoline emitted an 8-byte memcpy that
;; clobbered 6 stale bytes of the caller's 2-byte return-area (same
;; corruption class as the Phase 2ℓ.5 `result<enum, enum>` bug).
;;
;; Phase 2ℓ.7 adds `flags_size_align` and `WitPrimType::Flags`, so
;; arm_layout resolves the perms arm to (1, 1) → outer variant_layout
;; produces (2, 1) → exact 2-byte memcpy.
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
  ;; get-flags(id) -> ret_ptr
  ;;   id == 0  -> err(error-code::denied)
  ;;   id == 1  -> ok(perms { read })                    = 0b00001
  ;;   id == 2  -> ok(perms { read, write })             = 0b00011
  ;;   id == 3  -> ok(perms { read, write, exec })       = 0b00111
  ;;   id == 4  -> ok(perms { read, write, sync, mmap }) = 0b11011
  ;;   id >= 5  -> err(error-code::not-found)
  (func (export "local:sock/iface-a#get-flags")
        (param i32) (result i32)
    (local $ret i32) (local $disc i32) (local $payload i32)
    (if (i32.eqz (local.get 0))
      (then (local.set $disc (i32.const 1)) (local.set $payload (i32.const 0)))
      (else (if (i32.eq (local.get 0) (i32.const 1))
        (then (local.set $disc (i32.const 0)) (local.set $payload (i32.const 0x01)))
        (else (if (i32.eq (local.get 0) (i32.const 2))
          (then (local.set $disc (i32.const 0)) (local.set $payload (i32.const 0x03)))
          (else (if (i32.eq (local.get 0) (i32.const 3))
            (then (local.set $disc (i32.const 0)) (local.set $payload (i32.const 0x07)))
            (else (if (i32.eq (local.get 0) (i32.const 4))
              (then (local.set $disc (i32.const 0)) (local.set $payload (i32.const 0x1B)))
              (else (local.set $disc (i32.const 1)) (local.set $payload (i32.const 1))))))))))))
    ;; Allocate 2-byte ret area at align 1.
    (local.set $ret
      (call $realloc (i32.const 0) (i32.const 0) (i32.const 1) (i32.const 2)))
    (i32.store8         (local.get $ret) (local.get $disc))
    (i32.store8 offset=1 (local.get $ret) (local.get $payload))
    (local.get $ret))
  (func (export "cabi_post_local:sock/iface-a#get-flags") (param i32))
)
