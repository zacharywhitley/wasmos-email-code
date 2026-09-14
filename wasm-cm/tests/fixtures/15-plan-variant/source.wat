;; 15-plan-variant — plan-friendly variant / option / result shapes.
;;
;; The three lifted funcs each exercise one join-of-payloads arm the
;; M10 R3.1 marshal plan covers:
;;
;;   tag-of(kind)              — variant `{ small(u32), large(s64) }`
;;                               joined flat = [i32 disc, i64 payload].
;;                               Small case coerces u32 -> i32 -> zero-extend to i64
;;                               on the wire; large case passes s64 through.
;;   pick-hint(option<u32>)    — despecialises to variant { none, some(u32) };
;;                               joined flat = [i32 disc, i32 payload].
;;   flip(result<u32, s32>)    — despecialises to variant { ok(u32), err(s32) };
;;                               joined flat = [i32 disc, i32 payload].
;;
;; Each mock core func returns a single scalar so the result never
;; spills to memory (would defer generator eligibility).
(component
  (type $kind (variant (case "small" u32) (case "large" s64)))
  (export $kind-out "kind" (type $kind))
  (core module $m
    ;; tag-of: (i32 disc, i64 payload) -> i32
    (func (export "tag-of") (param i32 i64) (result i32)
      local.get 0)
    ;; pick-hint: (i32 disc, i32 payload) -> i32
    (func (export "pick-hint") (param i32 i32) (result i32)
      local.get 1)
    ;; flip: (i32 disc, i32 payload) -> i64
    (func (export "flip") (param i32 i32) (result i64)
      local.get 1
      i64.extend_i32_s))
  (core instance $inst (instantiate $m))
  (func $tag-of-lift (param "k" $kind-out) (result u32)
    (canon lift (core func $inst "tag-of")))
  (export "tag-of" (func $tag-of-lift))
  (func $pick-hint-lift (param "hint" (option u32)) (result u32)
    (canon lift (core func $inst "pick-hint")))
  (export "pick-hint" (func $pick-hint-lift))
  (func $flip-lift (param "r" (result u32 (error s32))) (result s64)
    (canon lift (core func $inst "flip")))
  (export "flip" (func $flip-lift)))
