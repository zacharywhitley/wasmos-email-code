;; Plug component core module — exports iface-a.stat(id) which returns
;; a `result<meta, error-code>` across the wac-plug INTERNAL boundary.
;; The `meta` record contains an `option<ts>` field — the exact
;; shape-class as wasi:filesystem/types#descriptor-stat's
;; `option<datetime>` fields that adopted `descriptor.stat` returned in
;; the Phase 2ℓ.6 landing doc §4 (the load-bearing trap origin).
;;
;; Canonical ABI layout on wasm32:
;;   record ts { seconds: u64, nanoseconds: u32 }
;;     - offset 0:  seconds (8B, align 8)
;;     - offset 8:  nanoseconds (4B, align 4)
;;     - padded to align 8 → 16B, align 8
;;   option<ts>:
;;     - disc (1B) + align_up(1, 8) = 8 + 16 = 24B, align 8
;;   record meta {
;;     kind: u8,       — offset 0
;;     size: u64,      — offset 8 (align 8)
;;     ts: option<ts>, — offset 16 (align 8)
;;   }
;;   → 16 + 24 = 40B, align 8 (already aligned)
;;   result<meta, error-code>:
;;     - disc (1B) + align_up(1, 8) = 8 + 40 = 48B, align 8
;;
;; Before Phase 2ℓ.7 the sig-typed extractor collapsed the meta record
;; to Aggregate (RecordPod extraction bails on the option<ts> field),
;; so the outer result then also degraded to Aggregate → the trampoline
;; emitted a 8-byte memcpy that clobbered 40 bytes of the caller's
;; 48-byte return-area (silent aggregate over-write).
;;
;; Phase 2ℓ.7 field_layout resolves the option<ts> field to (24, 8)
;; via the DefinedMap → try_record_layout produces (40, 8) →
;; RecordAggregate → outer variant_layout produces (48, 8) → exact
;; 48-byte memcpy of the return-area.
(module
  (memory (export "memory") 1)
  (global $heap (mut i32) (i32.const 1024))
  (func $realloc (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    (local $p i32)
    (local.set $p (global.get $heap))
    ;; align to 8
    (local.set $p (i32.and
      (i32.add (local.get $p) (i32.const 7))
      (i32.const -8)))
    (global.set $heap (i32.add (local.get $p) (local.get 3)))
    (local.get $p))
  ;; stat(id) -> ret_ptr
  ;;   id == 0  -> err(error-code::not-found)
  ;;   id == 1  -> ok(meta { kind=1, size=100, ts=none })
  ;;   id == 2  -> ok(meta { kind=2, size=200, ts=some({seconds=12345, nanoseconds=678}) })
  ;;   id >= 3  -> err(error-code::invalid)
  (func (export "local:sock/iface-a#stat")
        (param i32) (result i32)
    (local $ret i32)
    ;; Allocate 48-byte return area at align 8.
    (local.set $ret
      (call $realloc (i32.const 0) (i32.const 0) (i32.const 8) (i32.const 48)))
    (if (i32.eq (local.get 0) (i32.const 1))
      (then
        ;; ok(meta { kind=1, size=100, ts=none })
        (i32.store8         (local.get $ret) (i32.const 0))       ;; result disc=ok
        ;; meta starts at offset 8 (align_up(1, 8)=8)
        (i32.store8 offset=8  (local.get $ret) (i32.const 1))      ;; meta.kind=1
        (i64.store  offset=16 (local.get $ret) (i64.const 100))    ;; meta.size=100
        (i32.store8 offset=24 (local.get $ret) (i32.const 0)))     ;; meta.ts disc=none
      (else (if (i32.eq (local.get 0) (i32.const 2))
        (then
          ;; ok(meta { kind=2, size=200, ts=some({seconds=12345, nanoseconds=678}) })
          (i32.store8         (local.get $ret) (i32.const 0))
          (i32.store8 offset=8  (local.get $ret) (i32.const 2))
          (i64.store  offset=16 (local.get $ret) (i64.const 200))
          (i32.store8 offset=24 (local.get $ret) (i32.const 1))    ;; option disc=some
          ;; option<ts> payload starts at offset 24 + align_up(1, 8) = 32
          (i64.store  offset=32 (local.get $ret) (i64.const 12345))
          (i32.store  offset=40 (local.get $ret) (i32.const 678)))
        (else (if (i32.eqz (local.get 0))
          (then
            ;; id==0 → err(not-found=0)
            (i32.store8        (local.get $ret) (i32.const 1))
            (i32.store8 offset=8 (local.get $ret) (i32.const 0)))
          (else
            ;; id>=3 → err(invalid=1)
            (i32.store8        (local.get $ret) (i32.const 1))
            (i32.store8 offset=8 (local.get $ret) (i32.const 1))))))))
    (local.get $ret))
  (func (export "cabi_post_local:sock/iface-a#stat") (param i32))
)
