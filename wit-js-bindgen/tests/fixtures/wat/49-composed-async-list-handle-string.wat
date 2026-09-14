;; Fixture 49 — composed-async future<list<tuple<own<T>, string>>>
;; hand-off between two nested components. Producer canon-lifts
;; produce: async func() -> future<list<tuple<own<T>, string>>>;
;; consumer canon-lowers it and re-exports as do-work. Locks C6k
;; handle translation: _copyListOfHandleStringTuple invokes
;; _translateHandle on each per-element handle. Both producer and
;; consumer scopes hold their own inline resource table for T; the
;; wac-plug shared-table type-alias linking discipline is what
;; makes cross-scope handle translation short-circuit to the
;; original handle value.
;;
;; Structure mirrors fixture 48 with the future payload changed
;; from `string` to `list<tuple<own<T>, string>>`. Because the
;; transpiler doesn't yet support exported resources, `T` is
;; imported at the outer (root) component from a host interface;
;; producer and consumer both import T via `(sub resource)`
;; satisfied with the outer's imported T instance member.
;;
;; Rebuild:
;;   wasm-tools parse \
;;     tests/fixtures/wat/49-composed-async-list-handle-string.wat \
;;     -o tests/fixtures/wasm/49-composed-async-list-handle-string.wasm
(component
  (import "root:iface/host" (instance $host_iface
    (export "T" (type (sub resource)))))
  (alias export $host_iface "T" (type $t))
  (type $tuple_hs_r (tuple (own $t) string))
  (type $list_hs_r  (list $tuple_hs_r))
  (type $fut_lhs_r  (future $list_hs_r))
  (type $produce_ty_r (func async (result $fut_lhs_r)))
  (component $producer
    (import "T" (type $t (sub resource)))
    (type $tuple_hs (tuple (own $t) string))
    (type $list_hs  (list $tuple_hs))
    (type $fut_lhs  (future $list_hs))
    (type $produce_ty (func async (result $fut_lhs)))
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
    (func $produce_l (type $produce_ty)
      (canon lift (core func $produce)
        (memory $prod_mem)
        (realloc (core func $prod_realloc))
        async
        (callback (core func $prod_cb))))
    (export "produce" (func $produce_l))
  )
  (instance $prod_inst (instantiate $producer (with "T" (type $t))))

  (component $consumer
    (import "T" (type $t (sub resource)))
    (type $tuple_hs (tuple (own $t) string))
    (type $list_hs  (list $tuple_hs))
    (type $fut_lhs  (future $list_hs))
    (type $produce_ty (func async (result $fut_lhs)))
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
      (with "T" (type $t))
      (with "prod" (instance $prod_inst))))
  (alias export $cons_inst "do-work" (func $root_do_work))
  (export "do-work" (func $root_do_work) (func (type $produce_ty_r)))
)
