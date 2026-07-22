;; 03-string-in — log: func(string)
;; Exercises: string param → (ptr, len) flat-lower, canon lift with
;; memory + realloc options. String flat count is 2, well under
;; MAX_FLAT_PARAMS.
(component
  (core module $m
    (memory (export "mem") 1)
    (func (export "cabi_realloc")
      (param i32 i32 i32 i32) (result i32)
      i32.const 0)
    (func (export "log") (param i32 i32)
      nop))
  (core instance $inst (instantiate $m))
  (func (export "log") (param "msg" string)
    (canon lift (core func $inst "log")
      (memory $inst "mem")
      (realloc (func $inst "cabi_realloc")))))
