;; S6-C fixture (spike S6 D2; engine-config experiment resolved). A trusted
;; CORE-MODULE actor whose ONLY linear memory is a tvm-wasm *imported region*
;; — a bounded memory the host fills, the guest reads IN PLACE. This is TRUE
;; zero-copy into the guest's address space (no host call, no canonical ABI),
;; like SIR — but the region is a tvm-managed `WasmosImportedRegion`
;; (alloc/generation/pin/policy), bringing the §19.2 managed data plane to
;; SIR-grade zero copy.
;;
;; Girder migration Stage 5 Path A (2026-09-24): the import is declared
;; `shared` so it accepts a wasmos-native `SharedMemory` handle. Shared
;; wasm memory is inherently non-relocatable — the zero-copy invariant this
;; actor relies on is preserved without needing `memory_may_move(false)`.
;;
;; ABI (identical to SIR's S1): handle(offset_bytes: i64, count_u64: i64) -> i64
;;   XOR-reduce `count_u64` little-endian u64s starting at byte `offset_bytes`.
;; Reads only; never stores (host owns the fill).
(module
  ;; module "tvm", name "r0" = `WasmosImportedRegion::import_name()` for
  ;; region id 0. Shared, bounded 1..65536 pages; matches any provided
  ;; shared memory in that range.
  (import "tvm" "r0" (memory 1 65536 shared))

  (func (export "handle") (param $off i64) (param $n i64) (result i64)
    (local $i i64)
    (local $acc i64)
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
