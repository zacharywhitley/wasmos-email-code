All the pre-existing checks pass; 248 tests green and the only failure is the intentional adversarial-report sweep.

## Summary

Extended `tests/differential/` to cover M4 aggregates end-to-end while preserving scalar coverage.

**Oracle rewrite (`tests/differential/src/oracle.rs`).** Renamed `ScalarValue -> WitValue`, adding `Str`, `List`, `Record`, `Tuple`, `Flags`, `Enum`, `Variant`, `Option`, `Result`. Renamed `execute_scalar_export -> execute_export`; recursive `wit_to_val` / `val_to_wit` mirror `wasmtime::component::Val` across every M4 arm. `is_supported_result_type` explicitly rejects resources, futures, streams, maps and error-context (M6/M7/deferred).

**Harness (`tests/differential/src/lib.rs`).** `execute_parity` now takes `&[oracle::WitValue]`. The wasmcm-side call was renamed `run_wasmcm -> run_wasmcm_call` (clash with the existing parse/validate `run_wasmcm`). `wit_value_to_component_value` is total across every M4 arm (aggregate arms fall back to `case_index = 0` since wasmtime's `Val` is string-keyed — dead code today, flagged in doc for future type-directed pass). `component_value_to_wit_value` returns `Result` on unrecognised arms (M5 extensibility) instead of panicking. `wit_eq` + `wit_lists_equal` + `wit_opt_eq` recurse structurally through aggregates while preserving the NaN-bit-pattern policy at float leaves.

**`M4_EXECUTION_FIXTURES`** (13 entries; per-fixture args/expected are `fn() -> Vec<WitValue>` closures because aggregates allocate). Scalar coverage gains: `01-scalar::add(u32::MAX, 1) -> 0` (wraparound / signed -1+1=0), `01-scalar::add((-5).cast_unsigned(), 3) -> (-2).cast_unsigned()` (signed-representation), `11-two-modules::compute() -> 42`, `11-two-modules::increment(7) -> 8` (per-module scalar dispatch). Aggregate entries: 03 log/hello, 04 hello, 05 sum, 06 translate, 07 swap, 08 process, 09 set-perm/set-color, 10 process. `00-empty` skipped (no callable exports).

**Sweep test renamed** `scalar_fixtures_execute_identically_to_oracle -> fixtures_execute_identically_to_oracle`. Per the "adversarial finding-report" directive it prints the full `ParityVerdict` for every Disagreed and fails. Current run: 4 scalar entries agree (add ×3, sum9, compute, increment); 9 aggregate entries Disagree — oracle succeeds, `call_scalar_export` bails with `Unsupported`/instantiate error (`canon lift's ty index does not point at a func type` on lifts whose ty resolves to a `TypeDef::Value`-shaped entry). These 9 disagreements are the exact runtime gaps a review agent must close (P0 #7 / P1 #2 / P1 #11 from the M3 review).

**Coverage skipped:** F32 NaN-payload bit-preservation — no scalar-signatured float fixture exists (06-record uses f32 fields but that's aggregate); requires a new fixture, out of scope for `tests/differential/`.

**Verify:** `cargo check --workspace` OK, `cargo clippy --workspace --all-targets -- -D warnings` OK, `cargo test --workspace` 248 pass / 1 fail (the sweep, by design).