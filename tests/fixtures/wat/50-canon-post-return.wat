;; Phase C — C2 canonical-option reader coverage fixture.
;;
;; Direct component-form WAT that exercises the `post-return` canonical
;; option on a canon.lift. Purpose is snapshot-inspect only: proves the
;; extended `CanonOptions.post_return_core_index` reader surfaces the
;; option correctly on a P3-shaped input. No JS emission behaviour is
;; asserted — C2 is a preparation PR (no downstream consumer yet).
;;
;; Rebuild:
;;   wasm-tools parse \
;;     tests/fixtures/wat/50-canon-post-return.wat \
;;     -o tests/fixtures/wasm/50-canon-post-return.wasm
(component
  (core module $m
    (func $f (export "f") (result i32)
      i32.const 42
    )
    (func $pr (export "post-return") (param i32))
    (func $realloc (export "cabi_realloc")
      (param i32 i32 i32 i32) (result i32)
      i32.const 0
    )
    (memory (export "memory") 1)
  )
  (core instance $m_i (instantiate $m))
  (alias core export $m_i "f" (core func $f))
  (alias core export $m_i "post-return" (core func $pr))
  (alias core export $m_i "cabi_realloc" (core func $realloc))
  (alias core export $m_i "memory" (core memory $mem))
  (type $f_ty (func (result u32)))
  (func $f_l (type $f_ty)
    (canon lift (core func $f)
      (memory $mem)
      (realloc (core func $realloc))
      (post-return (core func $pr))))
  (export "f" (func $f_l))
)
