;; Socket component core module — imports iface-a.stat (returns
;; `result<meta, error-code>` — 48 bytes at the wac-plug INTERNAL
;; boundary) and exports iface-b.probe(id: u32) -> u64 which encodes
;; enough of the returned record into a scalar for round-trip
;; verification.
;;
;; probe(id) -> u64 encoding:
;;   if err → 0xFF00_0000_0000_0000 | error-code-value
;;   if ok  → high 32:  (ts_present<<24) | (kind<<16) | 0
;;            low  32:  size (low 32 bits, since our test sizes are small)
;;            AND: if ts_present, also verify seconds+nanoseconds match
;;                 and OR-in a sentinel bit that survives.
;;
;; The socket also allocates a 56-byte ret_area (48 for the result
;; plus 8 sentinel bytes) and verifies the sentinel is intact after
;; the trampoline call — a Phase 2ℓ.6 pre-fix run's 8-byte memcpy
;; would leave 40 bytes of the return-area uninitialized (reads
;; garbage), and a hypothetical over-copy would clobber the sentinel.
(module
  (import "local:sock/iface-a" "stat"
    (func $stat (param i32 i32)))
  (memory (export "memory") 1)
  (global $heap (mut i32) (i32.const 1024))
  (func $realloc (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    (local $p i32)
    (local.set $p (global.get $heap))
    (local.set $p (i32.and
      (i32.add (local.get $p) (i32.const 7))
      (i32.const -8)))
    (global.set $heap (i32.add (local.get $p) (local.get 3)))
    (local.get $p))
  ;; probe(id) -> u64
  (func (export "local:sock/iface-b#probe")
        (param i32) (result i64)
    (local $ret_ptr i32) (local $disc i32) (local $kind i32)
    (local $size i64) (local $ts_disc i32) (local $seconds i64)
    (local $nanos i32) (local $result i64)
    ;; Allocate 56 bytes: 48 for the result + 8 sentinel.
    (local.set $ret_ptr
      (call $realloc (i32.const 0) (i32.const 0) (i32.const 8) (i32.const 56)))
    ;; Write sentinel pattern at offset 48.
    (i64.store offset=48 (local.get $ret_ptr) (i64.const 0x123456789abcdef0))
    ;; Fill first 48 bytes with a marker so we can detect stale-memcpy.
    ;; Phase 2ℓ.6 pre-fix 8-byte memcpy would leave offsets 8..48 =
    ;; 0xAA (garbage marker) instead of the actual values.
    (i64.store offset=0  (local.get $ret_ptr) (i64.const 0xAAAAAAAAAAAAAAAA))
    (i64.store offset=8  (local.get $ret_ptr) (i64.const 0xAAAAAAAAAAAAAAAA))
    (i64.store offset=16 (local.get $ret_ptr) (i64.const 0xAAAAAAAAAAAAAAAA))
    (i64.store offset=24 (local.get $ret_ptr) (i64.const 0xAAAAAAAAAAAAAAAA))
    (i64.store offset=32 (local.get $ret_ptr) (i64.const 0xAAAAAAAAAAAAAAAA))
    (i64.store offset=40 (local.get $ret_ptr) (i64.const 0xAAAAAAAAAAAAAAAA))
    ;; Call trampoline.
    (call $stat (local.get 0) (local.get $ret_ptr))
    ;; Verify sentinel.
    (if (i64.ne
          (i64.load offset=48 (local.get $ret_ptr))
          (i64.const 0x123456789abcdef0))
      (then (return (i64.const 0xDEAD0000BEEF0000))))
    ;; Read discriminant.
    (local.set $disc (i32.load8_u (local.get $ret_ptr)))
    (if (i32.eq (local.get $disc) (i32.const 1))
      (then
        ;; err arm: read error-code payload at offset 8.
        (local.set $kind (i32.load8_u offset=8 (local.get $ret_ptr)))
        (return (i64.or
          (i64.const 0xFF00000000000000)
          (i64.extend_i32_u (local.get $kind))))))
    ;; ok arm
    (local.set $kind    (i32.load8_u offset=8  (local.get $ret_ptr)))
    (local.set $size    (i64.load    offset=16 (local.get $ret_ptr)))
    (local.set $ts_disc (i32.load8_u offset=24 (local.get $ret_ptr)))
    ;; If ts_disc still 0xAA (stale-memcpy marker), report gap.
    (if (i32.eq (local.get $ts_disc) (i32.const 0xAA))
      (then (return (i64.const 0xBAD00AA00000AAAA))))
    ;; Compose base = (ts_disc<<24) | (kind<<16) upper 32 | size lower 32
    (local.set $result
      (i64.or
        (i64.shl
          (i64.extend_i32_u
            (i32.or
              (i32.shl (local.get $ts_disc) (i32.const 24))
              (i32.shl (local.get $kind)    (i32.const 16))))
          (i64.const 32))
        (i64.and (local.get $size) (i64.const 0xFFFFFFFF))))
    (if (i32.eq (local.get $ts_disc) (i32.const 1))
      (then
        ;; Read ts payload at offset 32.
        (local.set $seconds (i64.load offset=32 (local.get $ret_ptr)))
        (local.set $nanos   (i32.load offset=40 (local.get $ret_ptr)))
        ;; Verify exact values expected for id==2.
        (if (i64.ne (local.get $seconds) (i64.const 12345))
          (then (return (i64.const 0xBAD_5EC5_00000000))))
        (if (i32.ne (local.get $nanos) (i32.const 678))
          (then (return (i64.const 0xBAD_9A05_00000000))))
        ;; OR-in a sentinel bit at position 40 to signal
        ;; the option-payload check passed.
        (local.set $result
          (i64.or (local.get $result) (i64.const 0x10000000000)))))
    (local.get $result))
)
