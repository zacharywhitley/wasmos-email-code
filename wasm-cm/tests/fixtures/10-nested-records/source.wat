;; 10-nested-records — record → record → list<record>.
;; Exercises: type composition across three levels (inner record,
;; outer record embedding inner, list of outer). Both named record
;; types are exported at the component boundary because they appear
;; (transitively) in an exported function's signature.
;;
;; The core func takes a single (ptr, len) pair — 2 flat i32s for the
;; list argument, no results.
(component
  (type $inner (record (field "a" u32) (field "b" u32)))
  (export $inner-out "inner" (type $inner))
  (type $outer (record (field "id" u32) (field "payload" $inner-out)))
  (export $outer-out "outer" (type $outer))
  (core module $m
    (memory (export "mem") 1)
    (func (export "cabi_realloc")
      (param i32 i32 i32 i32) (result i32)
      i32.const 0)
    (func (export "process") (param i32 i32)
      nop))
  (core instance $inst (instantiate $m))
  (func $process-lift (param "items" (list $outer-out))
    (canon lift (core func $inst "process")
      (memory $inst "mem")
      (realloc (func $inst "cabi_realloc"))))
  (export "process" (func $process-lift)))
