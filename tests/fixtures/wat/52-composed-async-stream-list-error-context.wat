;; Fixture 52 — composed-async stream<list<error-context>> hand-off
;; between two nested components. Producer canon-lifts `produce: async
;; func() -> stream<list<error-context>>`; consumer canon-lowers it
;; and re-exports as `do-work`. Locks the C6h-follow-3 cross-memory
;; error-context bridge contract on the STREAM-of-LIST-payload path:
;; the elemDesc factory arm emits `copyCross: ... =>
;; _copyListOfErrorContext(...)` (size: 8, align: 4) identically
;; regardless of whether the enclosing endpoint is a future or a
;; stream — the runtime pump (marshal.rs:1001) discriminates via
;; `side.startsWith("stream.")` and loops the same copyCross closure.
;; Sibling to fixture 50 (stream<error-context>, single-handle payload)
;; and fixture 51 (future<list<error-context>>, list-header payload
;; via the future endpoint).
;;
;; Structure mirrors fixture 51 exactly with `(stream $list_ec)` in
;; place of `(future $list_ec)`. No new src/ code required — this
;; arc is coverage consolidation only.
;;
;; Rebuild (wasm-tools 1.254.0, matches fixture 49/50/51 pin):
;;   wasm-tools parse \
;;     tests/fixtures/wat/52-composed-async-stream-list-error-context.wat \
;;     -o tests/fixtures/wasm/52-composed-async-stream-list-error-context.wasm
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
    (type $list_ec (list error-context))
    (type $stream_list_ec (stream $list_ec))
    (type $produce_ty (func async (result $stream_list_ec)))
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
    (type $list_ec (list error-context))
    (type $stream_list_ec (stream $list_ec))
    (type $produce_ty (func async (result $stream_list_ec)))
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
