;; M3 SIR fixture (DESIGN.md §13.3; spike S1 resolved).
;;
;; A core-module actor whose ONLY linear memory is the imported, shared,
;; immutable region (the SIR). It reads the dataset *in place* and returns a
;; scalar — the big buffer is never copied per actor (true zero-copy fan-out).
;; Reads only; never stores → respects immutability by convention (the engine
;; cannot enforce read-only on linear memory, §13.3 limitation 1).
;;
;; ABI (S1): handle(offset_bytes: i64, count_u64: i64) -> i64
;;   XOR-reduce `count_u64` little-endian u64s starting at byte `offset_bytes`.
(module
  (import "girder:sir" "region" (memory 1 65536 shared))

  (func (export "handle") (param $off i64) (param $n i64) (result i64)
    (local $i i64)
    (local $acc i64)
    ;; S12 gate hook: a sentinel count (u64::MAX) traps deterministically, so a
    ;; control-actor can govern restart-vs-escalate for a non-component (SIR)
    ;; supervisor too (gate c12_control_governs_sir_supervisor). The real
    ;; reduction never uses this count (m3 uses small, real counts).
    (if (i64.eq (local.get $n) (i64.const -1)) (then unreachable))
    (local.set $acc (i64.const 0))
    (local.set $i (i64.const 0))
    (block $done
      (loop $loop
        (br_if $done (i64.ge_u (local.get $i) (local.get $n)))
        (local.set $acc
          (i64.xor
            (local.get $acc)
            (i64.load
              (i32.wrap_i64
                (i64.add (local.get $off)
                         (i64.mul (local.get $i) (i64.const 8)))))))
        (local.set $i (i64.add (local.get $i) (i64.const 1)))
        (br $loop)))
    (local.get $acc))
)
