;; 08-variant-option-result — combined coverage.
;; Exercises: a named variant with mixed payload / no-payload cases,
;; option<T> as a structural variant, result<T, E> as a structural
;; variant. Variant discriminant flat = i32 (smallest i-type fitting
;; all case counts); payload flats join with max-cardinality rule.
;;
;; Params: status flat = [i32 disc, i32 payload_max=2 for string] = [i32,i32,i32],
;;         option<u32> flat = [i32 disc, i32 payload] = [i32,i32].
;;         Total params flat = 5, <= MAX_FLAT_PARAMS.
;; Result: result<string, u32> flat = [i32 disc, max(string=2, u32=1)] = [i32,i32,i32],
;;         3 > MAX_FLAT_RESULTS(1), so spill via i32 ptr return.
(component
  (type $status (variant (case "ok") (case "error" string)))
  (export $status-out "status" (type $status))
  (core module $m
    (memory (export "mem") 1)
    (func (export "cabi_realloc")
      (param i32 i32 i32 i32) (result i32)
      i32.const 0)
    ;; status(3) + option<u32>(2) = 5 flat params, single i32 spilled result.
    (func (export "process")
      (param i32 i32 i32 i32 i32)
      (result i32)
      i32.const 0))
  (core instance $inst (instantiate $m))
  (func $process-lift
    (param "s" $status-out)
    (param "hint" (option u32))
    (result (result string (error u32)))
    (canon lift (core func $inst "process")
      (memory $inst "mem")
      (realloc (func $inst "cabi_realloc"))))
  (export "process" (func $process-lift)))
