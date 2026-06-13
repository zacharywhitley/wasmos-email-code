;; B2 refinement fixture: a SIR-style core-module actor that exercises the
;; per-store `ResourceLimiter` (§13.2). It imports the standard SIR shared
;; region (so it works through `Runtime::spawn_sir`) AND declares a private
;; growable memory whose growth is what the limiter polices.
;;
;; ABI (extended from S1): handle(_off: i64, pages: i64) -> i64
;;   Attempt to grow the private memory by `pages`. If the host's
;;   ResourceLimiter denies the growth (`Budgets::max_linear_memory_bytes`
;;   exceeded → `memory_growing` returns Ok(false) and sets
;;   `mem_tripped=true`), `memory.grow` returns -1 and we trap with
;;   `unreachable`. The supervisor then classifies the trap as
;;   `ResourceExhausted("linear memory budget")` rather than a plain
;;   `Trap` — proving the §8.4 path that B2 left as a refinement.
;;
;; The imported region is unused by `handle` (the test isn't about the
;; shared dataset); keeping the import preserves the S1 ABI surface so the
;; same `spawn_sir` path drives it.
(module
  (import "girder:sir" "region" (memory $region 1 65536 shared))
  (memory $private 1)

  (func (export "handle") (param $off i64) (param $pages i64) (result i64)
    (local $r i32)
    (local.set $r (memory.grow $private (i32.wrap_i64 (local.get $pages))))
    ;; memory.grow returns -1 on failure (limiter denied). Convert that into
    ;; a fatal trap so the supervisor sees a `wasmtime::Error` to classify;
    ;; with `mem_tripped=true` it becomes `ResourceExhausted`.
    (if (i32.eq (local.get $r) (i32.const -1)) (then unreachable))
    ;; Success path (when the request fits the budget): return the new size
    ;; in pages so callers can verify the grow actually happened.
    (i64.extend_i32_u (local.get $r))
  )
)
