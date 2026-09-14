;; Phase C — C2 canonical-option reader coverage fixture.
;;
;; Direct component-form WAT that exercises the `async` + `callback`
;; canonical options on a canon.lift (the P3 stackless-async lift
;; shape). Purpose is snapshot-inspect only: proves the extended
;; `CanonOptions.is_async` + `CanonOptions.callback_core_index` reader
;; surfaces both options correctly on a P3-shaped input. No JS emission
;; behaviour is asserted — C2 is a preparation PR (no downstream
;; consumer yet).
;;
;; Rebuild:
;;   wasm-tools parse \
;;     tests/fixtures/wat/51-canon-async.wat \
;;     -o tests/fixtures/wasm/51-canon-async.wasm
(component
  (core module $m
    ;; The stackless-async lift returns an i32 status word (event ptr /
    ;; STARTED encoding per the canonical ABI).
    (func $f (export "f") (result i32)
      i32.const 0
    )
    ;; The callback the runtime re-enters on progress events. Signature
    ;; is `(param $event i32) (param $index i32) (param $payload i32)
    ;; (result i32)` per the canonical ABI.
    (func $cb (export "cb") (param i32 i32 i32) (result i32)
      i32.const 0
    )
    (func $realloc (export "cabi_realloc")
      (param i32 i32 i32 i32) (result i32)
      i32.const 0
    )
    (memory (export "memory") 1)
  )
  (core instance $m_i (instantiate $m))
  (alias core export $m_i "f" (core func $f))
  (alias core export $m_i "cb" (core func $cb))
  (alias core export $m_i "cabi_realloc" (core func $realloc))
  (alias core export $m_i "memory" (core memory $mem))
  (type $f_ty (func (result u32)))
  (func $f_l (type $f_ty)
    (canon lift (core func $f)
      (memory $mem)
      (realloc (core func $realloc))
      async
      (callback (core func $cb))))
  (export "f" (func $f_l))
)
