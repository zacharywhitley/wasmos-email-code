;; Phase 2ℓ.12 V8 — socket component: imports iface-a.read(n) ->
;; result<list<u8>, err-code> (INTERNAL wac-plug boundary) and
;; exports iface-b.drain(n) -> u32 which:
;;
;;   * On Ok(list): reads back each byte from the caller-facing ptr
;;     (which MUST have been rewritten by the trampoline to point into
;;     THIS socket module's memory), sums them, and returns the sum.
;;     Also verifies a sentinel byte written past the 12-byte ret-area
;;     was not clobbered (a pre-Phase-2ℓ.12 8-byte fallback memcpy
;;     would spill into unrelated ret-area bytes — pre-fix
;;     `_copyBytes(dstMem, ret, srcMem, ret, 8)` copies only the
;;     disc+padding, so the ptr field at offset 4-7 stays whatever
;;     the socket wrote there before the call — a dst-mem address).
;;
;;   * On Err(err-code): returns 0xFF0000 | err-code so the driver
;;     can distinguish err paths from small sum values.
;;
;;   * If the trampoline dereferences the list ptr against the WRONG
;;     memory (silent-corruption pre-fix), reads out-of-range or
;;     wrong bytes → sum won't match the expected `n*(n-1)/2` and the
;;     driver assertion catches it.
;;
;;   * Sentinel bytes past the 12-byte ret-area detect over-copy;
;;     drain returns 0xFFFFFF00 | sentinel_offset if the sentinel byte
;;     doesn't match the pre-set value.
(module
  (import "local:sock/iface-a" "read"
    (func $read (param i32 i32)))
  (memory (export "memory") 1)
  (global $heap (mut i32) (i32.const 1024))
  (func $realloc (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    (local $p i32)
    (local.set $p (global.get $heap))
    (local.set $p
      (i32.and
        (i32.add
          (local.get $p)
          (i32.sub (local.get 2) (i32.const 1)))
        (i32.sub (i32.const 0) (local.get 2))))
    (global.set $heap (i32.add (local.get $p) (local.get 3)))
    (local.get $p))

  ;; drain(n) -> u32
  (func (export "local:sock/iface-b#drain")
        (param i32) (result i32)
    (local $ret i32) (local $disc i32) (local $ptr i32) (local $len i32)
    (local $sum i32) (local $i i32) (local $byte i32) (local $sentinel i32)
    ;; Allocate 20 bytes for the ret area (12 for the result + 8
    ;; sentinel past it at offset 12). Alignment 4.
    (local.set $ret
      (call $realloc (i32.const 0) (i32.const 0) (i32.const 4) (i32.const 20)))
    ;; Pre-fill sentinel bytes at offsets 12..20 with 0x5A 0xA5 0x5A 0xA5 ...
    ;; A pre-fix 8-byte memcpy at bytes 0..8 into a 12-byte result
    ;; would leave the sentinel untouched, but a hypothetical
    ;; over-copy would corrupt it — belt-and-braces.
    (i32.store offset=12 (local.get $ret) (i32.const 0xA55AA55A))
    (i32.store offset=16 (local.get $ret) (i32.const 0xA55AA55A))
    ;; Also pre-fill the ret-area's own bytes with 0xEE so a pre-fix
    ;; 8-byte memcpy leaves bytes 8..12 (the `len` slot) stale.
    (i32.store        (local.get $ret) (i32.const 0xEEEEEEEE))
    (i32.store offset=4 (local.get $ret) (i32.const 0xEEEEEEEE))
    (i32.store offset=8 (local.get $ret) (i32.const 0xEEEEEEEE))
    ;; Call trampoline. Args: (n, ret_ptr).
    (call $read (local.get 0) (local.get $ret))
    ;; Load disc, disc payload.
    (local.set $disc (i32.load8_u (local.get $ret)))
    ;; Verify sentinel bytes still intact.
    (local.set $sentinel (i32.load offset=12 (local.get $ret)))
    (if (i32.ne (local.get $sentinel) (i32.const 0xA55AA55A))
      (then (return (i32.const 0xFFFFFF01))))
    (local.set $sentinel (i32.load offset=16 (local.get $ret)))
    (if (i32.ne (local.get $sentinel) (i32.const 0xA55AA55A))
      (then (return (i32.const 0xFFFFFF02))))
    ;; Guard: disc must be 0 or 1.
    (if (i32.gt_u (local.get $disc) (i32.const 1))
      (then (return (i32.const 0xFFFFFF03))))
    (if (i32.eq (local.get $disc) (i32.const 1))
      (then
        ;; Err: return 0xFF0000 | err-code
        (local.set $byte (i32.load8_u offset=4 (local.get $ret)))
        (return (i32.or (i32.const 0xFF0000) (local.get $byte)))))
    ;; Ok: read (ptr, len) at payload_off = 4.
    (local.set $ptr (i32.load offset=4 (local.get $ret)))
    (local.set $len (i32.load offset=8 (local.get $ret)))
    ;; Guard: len should equal n.
    (if (i32.ne (local.get $len) (local.get 0))
      (then (return (i32.const 0xFFFFFF04))))
    ;; Sum bytes.
    (local.set $sum (i32.const 0))
    (local.set $i (i32.const 0))
    (block $done
      (loop $more
        (br_if $done (i32.ge_u (local.get $i) (local.get $len)))
        (local.set $byte
          (i32.load8_u
            (i32.add (local.get $ptr) (local.get $i))))
        (local.set $sum (i32.add (local.get $sum) (local.get $byte)))
        (local.set $i (i32.add (local.get $i) (i32.const 1)))
        (br $more)))
    (local.get $sum))
)
