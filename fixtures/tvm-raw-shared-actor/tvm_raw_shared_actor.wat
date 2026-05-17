;; S6-B cross-actor fixture (upstream add_raw_shared). A trusted CORE-MODULE
;; actor on the tvm-wasm raw fast path bound to the runtime's SHARED
;; substrate — so a region written by one raw actor is readable by another
;; (the raw analogue of the component shared path). Two exports:
;;
;;   wr(region_id, n) -> i64   fill guest mem [0,n) with i&0xff;
;;                             h = tvm.alloc(region_id, n);  (0 => -1)
;;                             rc = tvm.write(h, 0, n);      (rc!=0 => -2)
;;                             return h  (the PACKED handle, shared)
;;   rd(handle, n)     -> i64  rc = tvm.read(handle, 65536, n); (rc!=0 => -3)
;;                             return sum of bytes [65536, 65536+n)
;;
;; Actor A calls `wr` (region created host-side in the shared substrate),
;; passes the packed handle to actor B which calls `rd` — proving cross-actor
;; raw region visibility with no per-store cached-memory corruption.
(module
  (import "tvm" "alloc" (func $alloc (param i32 i32) (result i64)))
  (import "tvm" "write" (func $write (param i64 i32 i32) (result i32)))
  (import "tvm" "read"  (func $read  (param i64 i32 i32) (result i32)))
  (memory (export "memory") 2)

  (func (export "wr") (param $region i64) (param $n i64) (result i64)
    (local $i i32)
    (local $nn i32)
    (local $h i64)
    (local $rc i32)
    (local.set $nn (i32.wrap_i64 (local.get $n)))
    (local.set $i (i32.const 0))
    (block $fd
      (loop $f
        (br_if $fd (i32.ge_u (local.get $i) (local.get $nn)))
        (i32.store8 (local.get $i) (i32.and (local.get $i) (i32.const 0xff)))
        (local.set $i (i32.add (local.get $i) (i32.const 1)))
        (br $f)))
    (local.set $h
      (call $alloc (i32.wrap_i64 (local.get $region)) (local.get $nn)))
    (if (i64.eqz (local.get $h)) (then (return (i64.const -1))))
    (local.set $rc (call $write (local.get $h) (i32.const 0) (local.get $nn)))
    (if (i32.ne (local.get $rc) (i32.const 0)) (then (return (i64.const -2))))
    (local.get $h))

  (func (export "rd") (param $h i64) (param $n i64) (result i64)
    (local $i i32)
    (local $nn i32)
    (local $rc i32)
    (local $acc i64)
    (local.set $nn (i32.wrap_i64 (local.get $n)))
    (local.set $rc
      (call $read (local.get $h) (i32.const 65536) (local.get $nn)))
    (if (i32.ne (local.get $rc) (i32.const 0)) (then (return (i64.const -3))))
    (local.set $acc (i64.const 0))
    (local.set $i (i32.const 0))
    (block $sd
      (loop $s
        (br_if $sd (i32.ge_u (local.get $i) (local.get $nn)))
        (local.set $acc
          (i64.add (local.get $acc)
            (i64.load8_u (i32.add (i32.const 65536) (local.get $i)))))
        (local.set $i (i32.add (local.get $i) (i32.const 1)))
        (br $s)))
    (local.get $acc))
)
