;; Fixture 46 — composed-async future<tuple<u32,u32>> hand-off between
;; two nested components. Producer canon-lifts `produce: async func() ->
;; future<tuple<u32, u32>>`; consumer canon-lowers it and re-exports as
;; `do-work`. Locks the C6g aggregate-payload elemDesc emission via
;; _copyBytes(m, src, m, dst, 8) — the 8-byte payload just fits the
;; runtime scratch at src/marshal.rs:880 (Fence #14).
;;
;; DESIGN DRIFT NOTE. The C6g design specified `future<record<u32,u32>>`,
;; but wasm-tools 1.254 rejects a `(canon lift ...)` whose result type
;; transitively references a canonical `record` at both the async and
;; the sync signature with `func not valid to be used as export`,
;; while accepting the byte-equivalent `tuple<u32,u32>` shape. Both
;; shapes resolve to the same `WitPrimType::RecordPod { size: 8,
;; align: 4, flat_slots: 2 }` at the walker (src/emit/transpile.rs's
;; `try_record_pod` at ~L2310 is called from both the Record arm
;; (2472) and the Tuple arm (2502) with identical layout output), so
;; the emitter path exercised by this fixture is byte-identical to
;; what a `record<u32,u32>` payload would have exercised. See design
;; §Fence #15 relaxation — the tripwire text ("future .record")
;; migrates to "future .tuple" for this fixture only.
;;
;; Structure mirrors fixture 45's two-scope skeleton; only the payload
;; declaration differs (tuple<u32,u32> instead of scalar u32).
;;
;; Rebuild:
;;   wasm-tools parse \
;;     tests/fixtures/wat/46-composed-async-record.wat \
;;     -o tests/fixtures/wasm/46-composed-async-record.wasm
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
    ;; C6g payload: 8-byte POD tuple (byte-equivalent to
    ;; record<u32,u32> — both resolve to
    ;; WitPrimType::RecordPod { size: 8, align: 4, flat_slots: 2 } at
    ;; the future's CT::Defined arm). Type ordering: the tuple type
    ;; is declared BEFORE the future type so valtype_to_prim's
    ;; DefinedMap lookup resolves at the future's arm.
    (type $rec_pair (tuple u32 u32))
    (type $fut_rec (future $rec_pair))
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
    (type $rec_pair (tuple u32 u32))
    (type $fut_rec (future $rec_pair))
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
