;; Phase 2ℓ.12 V8 — plug component: exports iface-a.read(n) ->
;; result<list<u8>, err-code>. On Ok returns a list of n bytes
;; [0, 1, ..., n-1] freshly allocated in this component's memory. On
;; Err (n == 0 || n > 64) returns err-code::invalid.
;;
;; Canonical ABI return-area layout for `result<list<u8>, err-code>`:
;;   disc:        1 byte  at align 1
;;   payload_off: 4 bytes  (align_up(1, max(list_align=4, err_align=1)))
;;   payload:     max(8 = list_header, 1 = err_enum) = 8 bytes
;;   total:       12 bytes at align 4
;;
;; Ok layout:  [disc=0][pad][ptr][len]                     (12 bytes)
;; Err layout: [disc=1][pad][err_disc][unused]             (12 bytes)
;;
;; Before Phase 2ℓ.12 V8 the sig-typed extractor collapsed this shape
;; to `WitPrimType::Aggregate` and the trampoline emitted an 8-byte
;; memcpy of the (disc, header)_padding — the list ptr embedded in the
;; caller's ret-area still pointed into THIS module's memory, so the
;; caller read garbage (unmapped low memory) when it tried to
;; dereference the list. Under wasi-p2 p1-adapter that same silent
;; corruption fired `assert_eq!(data.as_ptr(), ptr)` at line 1257.
(module
  (memory (export "memory") 1)
  (global $heap (mut i32) (i32.const 1024))
  (func $realloc (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    (local $p i32)
    (local.set $p (global.get $heap))
    ;; align_up($p, arg[2])
    (local.set $p
      (i32.and
        (i32.add
          (local.get $p)
          (i32.sub (local.get 2) (i32.const 1)))
        (i32.sub (i32.const 0) (local.get 2))))
    (global.set $heap (i32.add (local.get $p) (local.get 3)))
    (local.get $p))

  ;; read(n) -> ret_ptr (indirect return per canonical ABI)
  ;;   n == 0 || n > 64 -> err(err-code::invalid = 1)
  ;;   else             -> ok(list<u8> = [0, 1, ..., n-1])
  (func (export "local:sock/iface-a#read")
        (param i32) (result i32)
    (local $ret i32) (local $listp i32) (local $i i32) (local $err i32)
    ;; Allocate 12-byte return area at align 4.
    (local.set $ret
      (call $realloc (i32.const 0) (i32.const 0) (i32.const 4) (i32.const 12)))
    ;; Detect err path.
    (local.set $err
      (i32.or
        (i32.eqz (local.get 0))
        (i32.gt_u (local.get 0) (i32.const 64))))
    (if (local.get $err)
      (then
        ;; disc=1 (Err), err-code disc at payload_off (=4).
        (i32.store8 (local.get $ret) (i32.const 1))
        ;; err-code::invalid = 1
        (i32.store8 offset=4 (local.get $ret) (i32.const 1)))
      (else
        ;; Allocate n bytes for the list payload at align 1.
        (local.set $listp
          (call $realloc (i32.const 0) (i32.const 0) (i32.const 1) (local.get 0)))
        ;; Fill list[i] = i for i in 0..n.
        (local.set $i (i32.const 0))
        (block $done
          (loop $more
            (br_if $done (i32.ge_u (local.get $i) (local.get 0)))
            (i32.store8
              (i32.add (local.get $listp) (local.get $i))
              (local.get $i))
            (local.set $i (i32.add (local.get $i) (i32.const 1)))
            (br $more)))
        ;; disc=0 (Ok), ptr at payload_off (+4), len at payload_off+4 (+8).
        (i32.store8 (local.get $ret) (i32.const 0))
        (i32.store offset=4 (local.get $ret) (local.get $listp))
        (i32.store offset=8 (local.get $ret) (local.get 0))))
    (local.get $ret))
  (func (export "cabi_post_local:sock/iface-a#read") (param i32))
)
