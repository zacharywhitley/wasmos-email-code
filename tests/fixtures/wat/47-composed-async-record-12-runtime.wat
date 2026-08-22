;; Fixture 47-composed-async-record-12-runtime — functional companion
;; to 47-composed-async-record-12.wat and the 12-byte POD-aggregate
;; sibling of 46-composed-async-record-pod-runtime.wat. Same
;; nested-component topology (producer + consumer), same P3 async lift
;; signature but with a 12-byte POD payload: `produce: async func()
;; -> future<tuple<u32, u32, u32>>`. The core-module bodies actually
;; invoke the P3 canonical intrinsics ([task-return], [future.new],
;; [future.write]) so the emitted .mjs's do-work() resolves with a
;; concrete tuple payload rather than deadlocking at
;; `await t.returnPromise`.
;;
;; DESIGN. Authored per
;;   docs/design-async-phase-c8-stacking-b-pod-aggregate-12byte-runtime.md
;; layering on the imported-memory pattern rationale from
;;   docs/design-async-phase-c8-stacking-a-pod-aggregate-runtime.md.
;;
;; PAYLOAD TYPE NOTE. Uses `tuple<u32, u32, u32>` NOT
;; `record<u32,u32,u32>`: per the C6g DRIFT NOTE at
;; 46-composed-async-record.wat lines 8-20, wasm-tools 1.254 rejects a
;; `(canon lift ...)` whose result type transitively references a
;; canonical `record` with `func not valid to be used as export`, while
;; accepting the byte-equivalent `tuple<u32,u32,u32>` shape. Both
;; shapes resolve to the same WitPrimType::RecordPod { size: 12,
;; align: 4, flat_slots: 3 } at the walker.
;;
;; PAYLOAD VALUES. Producer writes (42, 100, 7) at offset 16;
;; consumer's do-work forwards the future handle unchanged; Node
;; driver asserts the resolved payload's three fields equal
;; (42, 100, 7) and prints `ROUNDTRIP_OK 42,100,7`.
;;
;; Imported-memory pattern (per C8-wat-fixup): identical to
;; 45-runtime's structure — each nested component instantiates a
;; $..._mem_host core module FIRST; its memory is aliased at
;; outer-component scope BEFORE canon aliases declare their
;; (memory ...) option; the main core module IMPORTS that memory.
;; Rationale: docs/design-async-phase-c8-wat-fixup.md §Q2.
;;
;; Rebuild:
;;   wasm-tools parse \
;;     tests/fixtures/wat/47-composed-async-record-12-runtime.wat \
;;     -o tests/fixtures/wasm/47-composed-async-record-12-runtime.wasm
(component
  (component $producer
    (type $rec_triple (tuple u32 u32 u32))
    (type $fut_rec (future $rec_triple))
    (type $produce_ty (func async (result $fut_rec)))

    ;; Memory-host module — instantiated FIRST so its memory is visible
    ;; to canon-alias (memory ...) options BEFORE main-module instantiate.
    (core module $prod_mem_host (memory (export "memory") 1))
    (core instance $prod_mem_i (instantiate $prod_mem_host))
    (alias core export $prod_mem_i "memory" (core memory $prod_mem))

    ;; Canon aliases — all three intrinsics bind to $prod_mem.
    ;; task.return's (memory ...) is functionally benign for the current
    ;; single-handle-arg shape (its param IS the u32 readable-future
    ;; handle; no memory dereference), but retained for consistency.
    (core func $canon_future_new   (canon future.new $fut_rec))
    (core func $canon_task_return
      (canon task.return (result u32) (memory $prod_mem)))
    (core func $canon_future_write
      (canon future.write $fut_rec async (memory $prod_mem)))

    (core module $prod_mod
      ;; Import memory from the outer memory-host — the guest AND the
      ;; canonical-intrinsic reads share one page.
      (import "mem" "memory" (memory 1))
      (import "" "[task-return]"  (func $task_return  (param i32)))
      (import "" "[future.new]"   (func $future_new   (result i64)))
      (import "" "[future.write]" (func $future_write (param i32 i32) (result i32)))

      (func $realloc (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
        ;; Fixed scratch slot at offset 16 (12 bytes wide, 4-aligned —
        ;; matches tuple<u32,u32,u32>'s size:12/align:4 layout).
        i32.const 16)

      (func $produce (export "produce") (result i32)
        (local $packed i64) (local $writable i32) (local $readable i32) (local $scratch i32)

        ;; scratch = cabi_realloc(0, 0, 12, 4) — 12-byte payload, 4-aligned.
        i32.const 0 i32.const 0 i32.const 12 i32.const 4
        call $realloc
        local.set $scratch

        ;; memory[scratch + 0] = 42u32   (tuple field 0 — "x")
        local.get $scratch
        i32.const 42
        i32.store

        ;; memory[scratch + 4] = 100u32  (tuple field 1 — "y")
        local.get $scratch
        i32.const 4
        i32.add
        i32.const 100
        i32.store

        ;; memory[scratch + 8] = 7u32    (tuple field 2 — "z")
        local.get $scratch
        i32.const 8
        i32.add
        i32.const 7
        i32.store

        ;; packed = [future.new]() — i64: writable<<32 | readable
        call $future_new
        local.tee $packed
        i32.wrap_i64
        local.set $readable
        local.get $packed
        i64.const 32
        i64.shr_u
        i32.wrap_i64
        local.set $writable

        ;; [future.write](writable, scratch) — deliver the 12-byte payload.
        local.get $writable
        local.get $scratch
        call $future_write
        drop

        ;; [task-return](readable)
        local.get $readable
        call $task_return

        ;; CALLBACK_EXIT — synchronous task.return above.
        i32.const 0)

      (func $cb (export "cb") (param i32 i32 i32) (result i32)
        i32.const 0)
    )

    (core instance $prod_ci (instantiate $prod_mod
      (with "mem" (instance
        (export "memory" (memory $prod_mem))))
      (with "" (instance
        (export "[task-return]"  (func $canon_task_return))
        (export "[future.new]"   (func $canon_future_new))
        (export "[future.write]" (func $canon_future_write))))))

    (alias core export $prod_ci "produce"       (core func $produce))
    (alias core export $prod_ci "cb"            (core func $prod_cb))
    (alias core export $prod_ci "cabi_realloc"  (core func $prod_realloc))
    ;; NOTE: $prod_mem already at outer scope; do not re-alias from $prod_ci.

    (func $produce_l (type $produce_ty)
      (canon lift (core func $produce)
        (memory $prod_mem)
        (realloc (core func $prod_realloc))
        async
        (callback (core func $prod_cb))))
    (export "produce" (func $produce_l))
  )
  (instance $prod_inst (instantiate $producer))

  (component $consumer
    (type $rec_triple (tuple u32 u32 u32))
    (type $fut_rec (future $rec_triple))
    (type $produce_ty (func async (result $fut_rec)))
    (import "prod" (instance $imp
      (export "produce" (func (type $produce_ty)))))
    (alias export $imp "produce" (func $import_produce))

    (core module $cons_mem_host (memory (export "memory") 1))
    (core instance $cons_mem_i (instantiate $cons_mem_host))
    (alias core export $cons_mem_i "memory" (core memory $cons_mem))

    (core func $lowered_produce
      (canon lower (func $import_produce) async (memory $cons_mem)))

    (core func $cons_canon_task_return
      (canon task.return (result u32) (memory $cons_mem)))

    (core module $cons_mod
      (import "mem" "memory" (memory 1))
      (import "cons_wire" "produce" (func $lowered_produce (param i32) (result i32)))
      (import "" "[task-return]"  (func $task_return  (param i32)))

      (func $realloc (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
        i32.const 16)

      ;; do-work — propagate the producer's future handle. The bridge
      ;; pump (_bridgeEndpoint) copies the 12-byte tuple payload across
      ;; memories via elemDesc.copy = (m, src, dst) => _copyBytes(m, src, m, dst, 12).
      (func $do_work (export "do-work") (result i32)
        (local $scratch i32)
        i32.const 0 i32.const 0 i32.const 4 i32.const 4
        call $realloc
        local.set $scratch
        local.get $scratch
        call $lowered_produce
        drop
        ;; canon lower(async) wrote the readable-future handle at [scratch];
        ;; forward it via task-return.
        local.get $scratch
        i32.load
        call $task_return
        i32.const 0)

      (func $cb (export "cb") (param i32 i32 i32) (result i32) i32.const 0)
    )

    (core instance $cons_ci
      (instantiate $cons_mod
        (with "mem" (instance
          (export "memory" (memory $cons_mem))))
        (with "cons_wire" (instance
          (export "produce" (func $lowered_produce))))
        (with "" (instance
          (export "[task-return]" (func $cons_canon_task_return))))))

    (alias core export $cons_ci "do-work"       (core func $do_work))
    (alias core export $cons_ci "cb"            (core func $cons_cb))
    (alias core export $cons_ci "cabi_realloc"  (core func $cons_realloc))

    (func $do_work_l (type $produce_ty)
      (canon lift (core func $do_work)
        (memory $cons_mem)
        (realloc (core func $cons_realloc))
        async
        (callback (core func $cons_cb))))
    (export "do-work" (func $do_work_l))
  )
  (instance $cons_inst
    (instantiate $consumer
      (with "prod" (instance $prod_inst))))
  (alias export $cons_inst "do-work" (func $root_do_work))
  (export "do-work" (func $root_do_work))
)
