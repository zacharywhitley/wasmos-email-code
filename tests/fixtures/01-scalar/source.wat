;; 01-scalar — add: func(u32, u32) -> u32
;; Exercises: scalar param/result canon lift, no memory/realloc needed
;; (u32 flat-lowers to i32; 2 flat params <= MAX_FLAT_PARAMS; 1 flat result <= MAX_FLAT_RESULTS).
(component
  (core module $m
    (func (export "add") (param i32 i32) (result i32)
      local.get 0
      local.get 1
      i32.add))
  (core instance $inst (instantiate $m))
  (func (export "add") (param "a" u32) (param "b" u32) (result u32)
    (canon lift (core func $inst "add"))))
