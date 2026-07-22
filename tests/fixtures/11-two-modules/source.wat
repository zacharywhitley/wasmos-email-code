;; 11-two-modules — component with two distinct core modules.
;; Exercises: multiple core modules in a single component; separate
;; core instances; core-export aliasing from each; per-instance
;; index-space bookkeeping. Only the first module's export is lifted
;; to a component-level export here — the second is present and
;; instantiated to prove the parser handles multiple module bodies
;; and the two instance index-spaces do not collide.
(component
  (core module $a
    (func (export "compute") (result i32)
      i32.const 42))
  (core module $b
    (func (export "increment") (param i32) (result i32)
      local.get 0
      i32.const 1
      i32.add))
  (core instance $ia (instantiate $a))
  (core instance $ib (instantiate $b))
  (func (export "compute") (result u32)
    (canon lift (core func $ia "compute")))
  (func (export "increment") (param "n" u32) (result u32)
    (canon lift (core func $ib "increment"))))
