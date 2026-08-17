;; Socket component core module — imports iface-a.get-flags (returns
;; `result<perms, error-code>` — 2 bytes at the wac-plug INTERNAL
;; boundary) and exports iface-b.encode(id) -> u32 which encodes:
;;   err  → 0x1_0000 | error-code
;;   ok   → 0x0_0000 | flags-payload
;;   >=0x10_0000 → sentinel-clobber (Phase 2ℓ.6 pre-fix 8-byte memcpy)
;;
;; Layout is identical to 9B (`result<enum, enum>` 2 bytes), except the
;; ok arm carries flags rather than an enum. The Phase 2ℓ.7 Flags
;; extractor is what makes the outer variant_layout resolve to (2, 1)
;; instead of degrading to Aggregate (which would return 8, over-
;; writing 6 bytes past the caller's 2-byte return-area).
(module
  (import "local:sock/iface-a" "get-flags"
    (func $get_flags (param i32 i32)))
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
  (func (export "local:sock/iface-b#encode")
        (param i32) (result i32)
    (local $ret_ptr i32) (local $disc i32) (local $payload i32)
    ;; Allocate 4 bytes so a stale 8-byte over-write from a Phase 2ℓ.6
    ;; pre-fix trampoline would clobber the sentinel bytes past the
    ;; 2-byte return-area.
    (local.set $ret_ptr
      (call $realloc (i32.const 0) (i32.const 0) (i32.const 1) (i32.const 4)))
    ;; Sentinel past the 2-byte return-area.
    (i32.store8 offset=2 (local.get $ret_ptr) (i32.const 0xa5))
    (i32.store8 offset=3 (local.get $ret_ptr) (i32.const 0x5a))
    (call $get_flags (local.get 0) (local.get $ret_ptr))
    (local.set $disc    (i32.load8_u          (local.get $ret_ptr)))
    (local.set $payload (i32.load8_u offset=1 (local.get $ret_ptr)))
    ;; Verify sentinel intact.
    (if (result i32) (i32.eq
        (i32.load8_u offset=2 (local.get $ret_ptr))
        (i32.const 0xa5))
      (then (if (result i32) (i32.eq
          (i32.load8_u offset=3 (local.get $ret_ptr))
          (i32.const 0x5a))
        (then
          ;; disc encoded in bit 16; payload in low byte
          (i32.or
            (i32.shl (local.get $disc) (i32.const 16))
            (local.get $payload)))
        (else (i32.const 0x100000))))
      (else (i32.const 0x100000))))
)
