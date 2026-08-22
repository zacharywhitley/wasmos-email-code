;; Fixture 45-runtime — functional companion to 45-composed-async.wat.
;; Same nested-component topology (producer + consumer), same P3 async
;; lift signature `produce: async func() -> future<u32>`, same
;; consumer-side canon-lower + re-export as `do-work`. Difference: the
;; core-module bodies actually invoke the P3 canonical intrinsics
;; ([task-return], [future.new], [future.write]) so the emitted .mjs's
;; do-work() resolves with a concrete payload rather than deadlocking
;; at `await t.returnPromise`. Fixture 45-composed-async.wat's stub
;; bodies (i32.const 0) return CALLBACK_EXIT without calling
;; task-return; that fixture is snapshot-testable but NOT round-trip
;; executable. See docs/design-async-phase-c8-*.md §Q3.
;;
;; Rebuild:
;;   wasm-tools parse \
;;     tests/fixtures/wat/45-runtime.wat \
;;     -o tests/fixtures/wasm/45-runtime.wasm
(component
  (component $producer
    (type $fut_u32 (future u32))
    (type $produce_ty (func async (result $fut_u32)))
    (core module $prod_mod
      ;; Intrinsic imports — the canon-lifted intrinsic core funcs are
      ;; passed in via the `(with "" ...)` instantiate clause below.
      ;; [future.new] returns i64 packed = (writable << 32 | readable).
      (import "" "[task-return]"  (func $task_return  (param i32)))
      (import "" "[future.new]"   (func $future_new   (result i64)))
      (import "" "[future.write]" (func $future_write (param i32 i32) (result i32)))

      (memory (export "memory") 1)
      (func $realloc (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
        ;; Trivial bump allocator — always returns 16 (fixed scratch slot).
        i32.const 16)

      (func $produce (export "produce") (result i32)
        (local $packed i64) (local $writable i32) (local $readable i32) (local $scratch i32)

        ;; scratch = cabi_realloc(0, 0, 4, 4)
        i32.const 0 i32.const 0 i32.const 4 i32.const 4
        call $realloc
        local.set $scratch

        ;; memory[scratch] = 42u32
        local.get $scratch
        i32.const 42
        i32.store

        ;; packed = [future.new]()
        call $future_new
        local.tee $packed
        ;; readable = low 32 bits
        i32.wrap_i64
        local.set $readable
        ;; writable = high 32 bits (packed >> 32)
        local.get $packed
        i64.const 32
        i64.shr_u
        i32.wrap_i64
        local.set $writable

        ;; [future.write](writable, scratch) — deliver the value
        local.get $writable
        local.get $scratch
        call $future_write
        drop

        ;; [task-return](readable) — resolve caller's returnPromise
        local.get $readable
        call $task_return

        ;; Return CALLBACK_EXIT (0) — the guest ran to task.return
        ;; synchronously.
        i32.const 0)

      (func $cb (export "cb") (param i32 i32 i32) (result i32)
        ;; Callback intrinsically returns CALLBACK_EXIT — the guest
        ;; ran to task.return synchronously in $produce above.
        i32.const 0)
    )

    ;; Intrinsic canon-lift wiring — outer-scope canon aliases produce
    ;; the core funcs the module imports. Task-return's payload is the
    ;; guest's return type (a u32) since fixture 45's async lift signature
    ;; is `func async (result future<u32>)` — task.return is called with
    ;; the FUTURE HANDLE (as a u32-shaped i32) so the caller's return-
    ;; promise resolves with the handle we then bridge cross-scope.
    (core func $canon_future_new   (canon future.new $fut_u32))

    ;; Producer libc satisfies the `(memory ...)` canonical option on
    ;; the intrinsics BEFORE the main module is instantiated (the main
    ;; module's own memory is only alias-able after instantiate).
    (core module $prod_libc (memory (export "memory") 1))
    (core instance $prod_libc_i (instantiate $prod_libc))

    (core func $canon_task_return  (canon task.return (result u32) (memory $prod_libc_i "memory")))
    (core func $canon_future_write (canon future.write $fut_u32 async (memory $prod_libc_i "memory")))

    (core instance $prod_ci (instantiate $prod_mod
      (with "" (instance
        (export "[task-return]"  (func $canon_task_return))
        (export "[future.new]"   (func $canon_future_new))
        (export "[future.write]" (func $canon_future_write))))))

    (alias core export $prod_ci "produce"       (core func $produce))
    (alias core export $prod_ci "cb"            (core func $prod_cb))
    (alias core export $prod_ci "cabi_realloc"  (core func $prod_realloc))
    (alias core export $prod_ci "memory"        (core memory $prod_mem))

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
    (type $fut_u32 (future u32))
    (type $produce_ty (func async (result $fut_u32)))
    (import "prod" (instance $imp
      (export "produce" (func (type $produce_ty)))))
    (alias export $imp "produce" (func $import_produce))
    (core module $cons_mod
      ;; canon-lowered async import — one param i32 for the return-slot ptr.
      (import "cons_wire" "produce" (func $lowered_produce (param i32) (result i32)))
      (import "" "[task-return]"  (func $task_return  (param i32)))

      (memory (export "memory") 1)
      (func $realloc (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
        i32.const 16)

      ;; do-work simply propagates the producer's future handle — the
      ;; bridge (_bridgeEndpoint) copies the payload across memories.
      ;; The canon-lower(async) call writes the packed subtask/return
      ;; slot at [$scratch]; we forward the u32 stored there as our
      ;; own return future handle.
      (func $do_work (export "do-work") (result i32)
        (local $scratch i32)
        i32.const 0 i32.const 0 i32.const 4 i32.const 4
        call $realloc
        local.set $scratch
        local.get $scratch
        call $lowered_produce
        drop
        ;; task-return(readable_future_from_producer) — the lowered
        ;; produce wrote the future handle at [$scratch].
        local.get $scratch
        i32.load
        call $task_return
        i32.const 0)

      (func $cb (export "cb") (param i32 i32 i32) (result i32) i32.const 0)
    )
    ;; Consumer scope needs a memory alias for the canon.lower(async)
    ;; option BEFORE the instance is instantiated.
    (core module $cons_libc (memory (export "memory") 1))
    (core instance $cons_libc_i (instantiate $cons_libc))
    (core func $lowered_produce
      (canon lower (func $import_produce) async (memory $cons_libc_i "memory")))

    (core func $cons_canon_task_return
      (canon task.return (result u32) (memory $cons_libc_i "memory")))

    (core instance $cons_ci
      (instantiate $cons_mod
        (with "cons_wire" (instance
          (export "produce" (func $lowered_produce))))
        (with "" (instance
          (export "[task-return]" (func $cons_canon_task_return))))))

    (alias core export $cons_ci "do-work"       (core func $do_work))
    (alias core export $cons_ci "cb"            (core func $cons_cb))
    (alias core export $cons_ci "cabi_realloc"  (core func $cons_realloc))
    (alias core export $cons_ci "memory"        (core memory $cons_mem))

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
