(component
  ;; Inline-defined resource with dtor. Exercises Phase 2f
  ;; DefinedInline + ResourceNew/Rep/Drop path.

  (core module $lib
    (func (export "rep") (result i32) i32.const 42)
    (func (export "dtor") (param i32) local.get 0 drop)
    (memory (export "memory") 1))
  (core instance $l (instantiate $lib))

  (alias core export $l "dtor" (core func $dtor))
  (alias core export $l "rep" (core func $core_rep))
  (type $t (resource (rep i32) (dtor (func $dtor))))
  (core func $new (canon resource.new $t))
  (core func $rep_intr (canon resource.rep $t))
  (core func $drop (canon resource.drop $t))

  (core module $drv
    (import "env" "make" (func $make (result i32)))
    (import "env" "new" (func $new (param i32) (result i32)))
    (import "env" "rep" (func $rep (param i32) (result i32)))
    (import "env" "drop" (func $drop (param i32)))
    (func (export "run") (result i32)
      (local $h i32)
      call $make
      call $new
      local.set $h
      local.get $h
      call $rep
      local.get $h
      call $drop)
    (memory (export "memory") 1))
  (core instance $d (instantiate $drv
    (with "env" (instance
      (export "make" (func $core_rep))
      (export "new" (func $new))
      (export "rep" (func $rep_intr))
      (export "drop" (func $drop))))))

  (alias core export $d "run" (core func $run))
  (func $run_lifted (result u32) (canon lift (core func $run)))
  (export "run" (func $run_lifted))
)
