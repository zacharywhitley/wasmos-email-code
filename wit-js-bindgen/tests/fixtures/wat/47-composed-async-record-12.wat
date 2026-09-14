;; Fixture 47 — composed-async future<tuple<u32,u32,u32>> hand-off between
;; two nested components. Producer canon-lifts `produce: async func() ->
;; future<tuple<u32, u32, u32>>`; consumer canon-lowers it and re-exports
;; as `do-work`. Locks the C6i dynamic-scratch emission via
;; _copyBytes(m, src, m, dst, 12) + `size: 12, align: 4` on the elemDesc
;; literal; the 12-byte payload requires the runtime scratch at
;; src/marshal.rs:880 to allocate `realloc(0, 0, 4, 12)` dynamically
;; (Fence #14 removed).
;;
;; DESIGN INHERITANCE NOTE. Fixture 46 used tuple<u32,u32> because
;; wasm-tools 1.254 rejects `record` at the async lift boundary; the
;; same rule applies here, so we use tuple<u32,u32,u32>. Layout at
;; the walker: WitPrimType::RecordPod { size: 12, align: 4, flat_slots: 3 }
;; (aligned-sum: 4+4+4 = 12; max member align = 4).
;;
;; Structure mirrors fixture 46's two-scope skeleton; only the payload
;; declaration differs (tuple<u32,u32,u32> instead of tuple<u32,u32>).
;;
;; Rebuild:
;;   wasm-tools parse \
;;     tests/fixtures/wat/47-composed-async-record-12.wat \
;;     -o tests/fixtures/wasm/47-composed-async-record-12.wasm
(component
  (component $producer
    (core module $prod_mod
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
    ;; C6i payload: 12-byte POD tuple. Type ordering: the tuple type
    ;; is declared BEFORE the future type so valtype_to_prim's
    ;; DefinedMap lookup resolves at the future's arm (same discipline
    ;; as fixture 46).
    (type $rec_triple (tuple u32 u32 u32))
    (type $fut_rec (future $rec_triple))
    (type $produce_ty (func async (result $fut_rec)))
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
      (export "produce" (func (type $produce_ty)))
    ))
    (alias export $imp "produce" (func $import_produce))
    (core module $cons_mod
      (func (import "cons_wire" "produce") (param i32) (result i32))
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
