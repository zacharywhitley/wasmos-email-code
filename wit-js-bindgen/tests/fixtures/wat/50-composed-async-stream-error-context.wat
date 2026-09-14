;; Fixture 50 — composed-async stream<error-context> hand-off between
;; two nested components. Producer canon-lifts `produce: async func()
;; -> stream<error-context>`; consumer canon-lowers it and re-exports
;; as `do-work`. Locks the C6h cross-memory error-context bridge
;; contract on the STREAM-endpoint path (sibling to fixture 49's
;; future-endpoint proof): the elemDesc factory arm emits
;; `copyCross: ... => _bridgeErrorContext` identically regardless of
;; whether the enclosing endpoint is a future or a stream; the
;; runtime pump (marshal.rs:580) discriminates via
;; `side.startsWith("stream.")` and loops the same copyCross closure.
;; See docs/design-async-phase-c6h-follow-1-stream-error-context.md §5.
;;
;; Structure mirrors fixture 49 exactly with `(stream error-context)`
;; in place of `(future error-context)`. The pump's `while (true)`
;; loop discipline for streams (vs futures' one-shot break) does not
;; affect emit — the copyCross closure body is byte-identical.
;;
;; Rebuild:
;;   wasm-tools parse \
;;     tests/fixtures/wat/50-composed-async-stream-error-context.wat \
;;     -o tests/fixtures/wasm/50-composed-async-stream-error-context.wasm
(component
  (component $producer
    (core module $prod_mod
      ;; async lift returns i32 status word.
      (func $produce (export "produce") (result i32)
        i32.const 0
      )
      (func $cb (export "cb") (param i32 i32 i32) (result i32)
        i32.const 0
      )
      (func $realloc (export "cabi_realloc")
        (param i32 i32 i32 i32) (result i32)
        i32.const 0
      )
      (memory (export "memory") 1)
    )
    (core instance $prod_ci (instantiate $prod_mod))
    (alias core export $prod_ci "produce"       (core func $produce))
    (alias core export $prod_ci "cb"            (core func $prod_cb))
    (alias core export $prod_ci "cabi_realloc"  (core func $prod_realloc))
    (alias core export $prod_ci "memory"        (core memory $prod_mem))
    (type $stream_ec (stream error-context))
    (type $produce_ty (func async (result $stream_ec)))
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
    (type $stream_ec (stream error-context))
    (type $produce_ty (func async (result $stream_ec)))
    (import "prod" (instance $imp
      (export "produce" (func (type $produce_ty)))
    ))
    (alias export $imp "produce" (func $import_produce))
    (core module $cons_mod
      ;; canon-lowered async import — one param i32 for the return-slot ptr.
      (func (import "cons_wire" "produce") (param i32) (result i32))
      ;; async lift returns i32 status word.
      (func $do_work (export "do-work") (result i32)
        i32.const 0
      )
      (func $cb (export "cb") (param i32 i32 i32) (result i32)
        i32.const 0
      )
      (func $realloc (export "cabi_realloc")
        (param i32 i32 i32 i32) (result i32)
        i32.const 0
      )
      (memory (export "memory") 1)
    )
    ;; Consumer scope needs a memory alias for the canon.lower(async)
    ;; option BEFORE the instance is instantiated. Use an inline libc
    ;; core module to satisfy the memory requirement.
    (core module $cons_libc (memory (export "memory") 1))
    (core instance $cons_libc_i (instantiate $cons_libc))
    (core func $lowered_produce
      (canon lower (func $import_produce) async (memory $cons_libc_i "memory")))
    (core instance $cons_ci
      (instantiate $cons_mod
        (with "cons_wire" (instance
          (export "produce" (func $lowered_produce))))))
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
