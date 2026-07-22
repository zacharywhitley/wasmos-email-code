All tests pass — 12 in the differential crate (previously 8 + 4 new). Full workspace test count previously was 91; I added 4 tests (`scalar_fixtures_execute_identically_to_oracle`, `parity_missing_export_is_agreed_error`, `format_parity_disagreement_names_all_fields`, `scalar_eq_treats_nan_bitpatterns_as_distinct`), so the workspace is now at 95 passing, 0 failing.

Also verified clippy pedantic clean with `-D warnings` and `cargo check --workspace` clean.

## Summary

Extended `tests/differential/` with M3 execution-parity plumbing that keeps M1 parse/validate parity untouched.

**File touched**: `/Users/zacharywhitley/git/wasm-cm/tests/differential/src/lib.rs` (added new module code beneath the M1 harness, plus 4 tests inside the existing `tests` module) and `/Users/zacharywhitley/git/wasm-cm/tests/differential/Cargo.toml` (added `wasmcm-runtime`, `wasmcm-canonical`, `wasmcm-adapter-wasmtime-core` deps).

**New public API**:
- `pub enum ParityVerdict { AgreedResults, AgreedError, Disagreed }` — three-arm execution outcome (does not touch `Verdict`/`CorpusVerdict`).
- `pub fn execute_parity(component_bytes, func_name, args) -> ParityVerdict` — runs the oracle and the wasmcm stack side-by-side.
- `pub struct ScalarFixture` + `pub const M3_SCALAR_EXECUTION_FIXTURES: &[ScalarFixture]` — one-line-add const table.
- `pub fn format_parity_disagreement(...)` — human-readable diff for triage.

Local helpers include `run_wasmcm_scalar`, `scalar_value_to_component_value`, the requested `scalar_component_value_to_scalar_value`, plus `scalar_lists_equal`/`scalar_eq` (bit-exact float comparison, since `ScalarValue` intentionally does not derive `PartialEq`). The `ComponentValue` → `ScalarValue` helper panics on any non-scalar arm — an aggregate lifted at M3 would itself be a runtime bug and must not be silently coerced.

**Fixtures swept**: `01-scalar::add(U32(2), U32(3)) -> U32(5)` and `02-multi-param::sum9(1..=9) -> U32(45)`. No aggregate fixtures included (M4+).

**Parity disagreements found**: none. All entries in the sweep produced `AgreedResults` with the expected values; the aggregate/string fixtures were intentionally excluded from the const list, not skipped at runtime.

**Verification**: `cargo check --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace` all pass; all pre-existing 91 tests still pass alongside the 4 new ones.