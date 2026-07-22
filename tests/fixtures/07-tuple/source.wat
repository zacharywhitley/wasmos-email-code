;; 07-tuple — swap: func(tuple<u32, string>) -> tuple<string, u32>
;; Exercises: tuple type on both sides. Tuples are structural (they
;; despecialize to numeric-field records), so they can appear inline
;; in an exported func signature without a separate type export.
;;
;; Flats: params = [i32, i32, i32] (u32 + string ptr + string len);
;; results = [i32, i32, i32]. Params stay flat (3 <= MAX_FLAT_PARAMS);
;; results spill (3 > MAX_FLAT_RESULTS=1), so the core func returns
;; a single i32 pointer to memory.
(component
  (core module $m
    (memory (export "mem") 1)
    (func (export "cabi_realloc")
      (param i32 i32 i32 i32) (result i32)
      i32.const 0)
    (func (export "swap") (param i32 i32 i32) (result i32)
      i32.const 0))
  (core instance $inst (instantiate $m))
  (func (export "swap")
    (param "t" (tuple u32 string))
    (result (tuple string u32))
    (canon lift (core func $inst "swap")
      (memory $inst "mem")
      (realloc (func $inst "cabi_realloc")))))
