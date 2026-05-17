;; S6-B fixture (spike S6 D2). A trusted CORE-MODULE actor on the tvm-wasm
;; *raw imports* fast path — module "tvm", plain (i32|i64) core-wasm calls,
;; ONE host scratch copy per transfer, i32 error codes, NO component-model
;; canonical ABI. Parallel to the SIR core-module fixture (sir_actor.wat):
;; host pre-creates the region, the guest operates within it.
;;
;; The region is created host-side (raw imports expose no `create`); its id
;; is passed in. ABI (SIR-style scalar): handle(region_id, n) -> i64
;;   * fill guest memory [0,n): byte i = i & 0xff
;;   * h  = tvm.alloc(region_id, n)         (0 => alloc failed)
;;   * rc = tvm.write(h, 0, n)              (guest mem -> region, 1 copy)
;;   * rc = tvm.read (h, DST, n)            (region -> guest mem, 1 copy)
;;   * return sum of bytes [DST, DST+n)     (== host reference checksum)
;; Negative returns are typed error sentinels (no region/alloc/write/read).
(module
  (import "tvm" "alloc" (func $alloc (param i32 i32) (result i64)))
  (import "tvm" "write" (func $write (param i64 i32 i32) (result i32)))
  (import "tvm" "read"  (func $read  (param i64 i32 i32) (result i32)))
  (memory (export "memory") 2)

  (func (export "handle") (param $region i64) (param $n i64) (result i64)
    (local $i i32)
    (local $nn i32)
    (local $h i64)
    (local $rc i32)
    (local $acc i64)
    (local.set $nn (i32.wrap_i64 (local.get $n)))

    ;; fill [0,nn): byte i = i & 0xff
    (local.set $i (i32.const 0))
    (block $fdone
      (loop $f
        (br_if $fdone (i32.ge_u (local.get $i) (local.get $nn)))
        (i32.store8 (local.get $i) (i32.and (local.get $i) (i32.const 0xff)))
        (local.set $i (i32.add (local.get $i) (i32.const 1)))
        (br $f)))

    ;; h = tvm.alloc(region, nn)
    (local.set $h
      (call $alloc (i32.wrap_i64 (local.get $region)) (local.get $nn)))
    (if (i64.eqz (local.get $h)) (then (return (i64.const -1))))

    ;; tvm.write(h, 0, nn) — guest memory -> region
    (local.set $rc (call $write (local.get $h) (i32.const 0) (local.get $nn)))
    (if (i32.ne (local.get $rc) (i32.const 0))
      (then (return (i64.const -2))))

    ;; tvm.read(h, 65536, nn) — region -> guest memory (page 2)
    (local.set $rc
      (call $read (local.get $h) (i32.const 65536) (local.get $nn)))
    (if (i32.ne (local.get $rc) (i32.const 0))
      (then (return (i64.const -3))))

    ;; checksum sum of bytes [65536, 65536+nn)
    (local.set $acc (i64.const 0))
    (local.set $i (i32.const 0))
    (block $sdone
      (loop $s
        (br_if $sdone (i32.ge_u (local.get $i) (local.get $nn)))
        (local.set $acc
          (i64.add (local.get $acc)
            (i64.load8_u (i32.add (i32.const 65536) (local.get $i)))))
        (local.set $i (i32.add (local.get $i) (i32.const 1)))
        (br $s)))
    (local.get $acc))
)
