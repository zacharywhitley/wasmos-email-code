;; 05-list — sum: func(list<u32>) -> u32
;; Exercises: list<T> flat-lowering. list flat count is 2 (ptr, len).
;; Params fit flat (2 <= MAX_FLAT_PARAMS); result is a single u32.
;; Memory + realloc are needed on the canon lift because list traversal
;; happens through linear memory even though nothing is realloc'd here.
(component
  (core module $m
    (memory (export "mem") 1)
    (func (export "cabi_realloc")
      (param i32 i32 i32 i32) (result i32)
      i32.const 0)
    (func (export "sum") (param i32 i32) (result i32)
      i32.const 0))
  (core instance $inst (instantiate $m))
  (func (export "sum") (param "xs" (list u32)) (result u32)
    (canon lift (core func $inst "sum")
      (memory $inst "mem")
      (realloc (func $inst "cabi_realloc")))))
