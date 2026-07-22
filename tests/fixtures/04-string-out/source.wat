;; 04-string-out — hello: func() -> string
;; Exercises: canon lift with post-return.
;; String is 2 flat i32s (ptr, len). MAX_FLAT_RESULTS is 1 in the
;; standard ABI, so the return spills: the core func returns a single
;; i32 pointer into linear memory where the (ptr, len) pair has been
;; laid out. The post-return func receives that same i32 pointer and
;; is responsible for freeing any realloc'd buffers.
(component
  (core module $m
    (memory (export "mem") 1)
    (func (export "cabi_realloc")
      (param i32 i32 i32 i32) (result i32)
      i32.const 0)
    ;; hello returns a single i32 pointing at (ptr, len) in memory.
    (func (export "hello") (result i32)
      i32.const 0)
    ;; post-return receives that same pointer and cleans up.
    (func (export "cabi_post_hello") (param i32)
      nop))
  (core instance $inst (instantiate $m))
  (func (export "hello") (result string)
    (canon lift (core func $inst "hello")
      (memory $inst "mem")
      (realloc (func $inst "cabi_realloc"))
      (post-return (func $inst "cabi_post_hello")))))
