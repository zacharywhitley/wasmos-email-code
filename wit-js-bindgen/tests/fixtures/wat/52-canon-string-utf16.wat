;; Phase C — C2 canonical-option reader coverage fixture.
;;
;; Direct component-form WAT that exercises the `string-encoding=utf16`
;; canonical option on a canon.lift returning a component-level
;; `string`. Purpose is snapshot-inspect only: proves the extended
;; `CanonOptions.string_encoding` reader lands on
;; `StringEncoding::Utf16` when the wasmparser variant is `UTF16`.
;; No JS emission behaviour is asserted — C2 is a preparation PR
;; (no downstream consumer yet; the emitter still assumes UTF-8).
;;
;; Rebuild:
;;   wasm-tools parse \
;;     tests/fixtures/wat/52-canon-string-utf16.wat \
;;     -o tests/fixtures/wasm/52-canon-string-utf16.wasm
(component
  (core module $m
    (func $f (export "f") (result i32)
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
  (alias core export $m_i "cabi_realloc" (core func $realloc))
  (alias core export $m_i "memory" (core memory $mem))
  (type $f_ty (func (result string)))
  (func $f_l (type $f_ty)
    (canon lift (core func $f)
      (memory $mem)
      (realloc (core func $realloc))
      string-encoding=utf16))
  (export "f" (func $f_l))
)
