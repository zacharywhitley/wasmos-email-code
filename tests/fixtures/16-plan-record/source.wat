;; 16-plan-record — fatter plan-friendly aggregate for M10 R3 benching.
;;
;; Five-field all-scalar record `{ a: u32, b: s32, c: u64, d: s64,
;; e: u32 }`. Flat form: [i32, i32, i64, i64, i32] — five slots that
;; exercise both i32 and i64 leaves. The R3 plan precomputes this
;; leaf sequence at bind time; the interpreter re-derives it via
;; recursive `flatten_vt` + per-field label alloc on every call. The
;; delta between the two is what the aggregate-fat bench measures.
;;
;; Core func returns `a + c + d + e as u64` so results stay in one
;; flat i64 slot — MAX_FLAT_RESULTS = 1 satisfied, no memory spill.
(component
  (type $fat (record
    (field "a" u32)
    (field "b" s32)
    (field "c" u64)
    (field "d" s64)
    (field "e" u32)))
  (export $fat-out "fat" (type $fat))
  (core module $m
    ;; sum-fat: (i32 a, i32 b, i64 c, i64 d, i32 e) -> i64
    (func (export "sum-fat") (param i32 i32 i64 i64 i32) (result i64)
      local.get 0
      i64.extend_i32_u
      local.get 2
      i64.add
      local.get 3
      i64.add
      local.get 4
      i64.extend_i32_u
      i64.add))
  (core instance $inst (instantiate $m))
  (func $sum-fat-lift (param "r" $fat-out) (result u64)
    (canon lift (core func $inst "sum-fat")))
  (export "sum-fat" (func $sum-fat-lift)))
