;; 09-flags-enum — flags { read, write, exec } and enum { red, green, blue }.
;; Exercises: user-defined flags type (3 bits fit in a single i32 flat);
;; user-defined enum type (3 cases fit in a single i32 discriminant).
;; Both types must be exported at the component boundary before an
;; exported function's signature can reference them.
(component
  (type $perm (flags "read" "write" "exec"))
  (export $perm-out "perm" (type $perm))
  (type $color (enum "red" "green" "blue"))
  (export $color-out "color" (type $color))
  (core module $m
    (func (export "set-perm") (param i32)
      nop)
    (func (export "set-color") (param i32)
      nop))
  (core instance $inst (instantiate $m))
  (func $set-perm-lift (param "p" $perm-out)
    (canon lift (core func $inst "set-perm")))
  (export "set-perm" (func $set-perm-lift))
  (func $set-color-lift (param "c" $color-out)
    (canon lift (core func $inst "set-color")))
  (export "set-color" (func $set-color-lift)))
