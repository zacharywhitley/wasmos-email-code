;; Trivial no-args component. Exports "answer: func() -> s32" returning 42.
;; Bypasses the u32/s32 marshalling ambiguity that trips adapter-wasmtime's
;; blind VI32 -> CvS32 mapping when a function expects unsigned args.
;; Real type-coerced marshalling is Phase 4+ follow-up.
(component
  (core module $m
    (func (export "answer") (result i32)
      i32.const 42))
  (core instance $inst (instantiate $m))
  (func (export "answer") (result s32)
    (canon lift (core func $inst "answer"))))
