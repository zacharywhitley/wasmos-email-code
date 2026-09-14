;; 02-multi-param — 9-arg function.
;; Exercises: many-flat-param path. 9 u32 params -> 9 flat i32s.
;; Standard MAX_FLAT_PARAMS is 16, so this stays flat, but hand-authored
;; downstream ABI code (once we write it) uses this fixture to verify
;; the flat-lift loop copes with more than a handful of params, and
;; to make the spill threshold easy to trip by editing the WAT.
(component
  (core module $m
    (func (export "sum9")
      (param i32 i32 i32 i32 i32 i32 i32 i32 i32)
      (result i32)
      local.get 0
      local.get 1 i32.add
      local.get 2 i32.add
      local.get 3 i32.add
      local.get 4 i32.add
      local.get 5 i32.add
      local.get 6 i32.add
      local.get 7 i32.add
      local.get 8 i32.add))
  (core instance $inst (instantiate $m))
  (func (export "sum9")
    (param "a" u32) (param "b" u32) (param "c" u32)
    (param "d" u32) (param "e" u32) (param "f" u32)
    (param "g" u32) (param "h" u32) (param "i" u32)
    (result u32)
    (canon lift (core func $inst "sum9"))))
