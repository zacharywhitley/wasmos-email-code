;; 06-record — record { x: f32, y: f32 } round-trip.
;; Exercises: user-defined record type on both param and result.
;; Record flattens to its fields' flats: 2 f32 params + 2 f32 results.
;; 2 flat results > MAX_FLAT_RESULTS(1), so results spill: the core
;; func returns a single i32 pointer to memory holding both fields.
;;
;; Note on structure: wasmparser rejects component-level exports whose
;; signatures reference an internal named type. The record must first
;; be exported at the component boundary, and the lifted func refers
;; to that exported alias.
(component
  (type $point (record (field "x" f32) (field "y" f32)))
  (export $point-out "point" (type $point))
  (core module $m
    (memory (export "mem") 1)
    (func (export "cabi_realloc")
      (param i32 i32 i32 i32) (result i32)
      i32.const 0)
    (func (export "translate") (param f32 f32) (result i32)
      i32.const 0))
  (core instance $inst (instantiate $m))
  (func $translate-lift (param "p" $point-out) (result $point-out)
    (canon lift (core func $inst "translate")
      (memory $inst "mem")
      (realloc (func $inst "cabi_realloc"))))
  (export "translate" (func $translate-lift)))
