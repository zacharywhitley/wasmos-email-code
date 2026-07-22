All green. Workspace builds clean, clippy passes with `-D warnings`, 4 tests pass.

---

**Summary**

Added `crates/wasmcm-validator/src/glue.rs` (~280 lines) with the wasmparser-driven validator entry point and lifted the two existing `ValidationError` / `ValidationErrorKind` types to `Clone` so we can both report to the sink and return the same error as `Err`.

**Public API added** (re-exported from `lib.rs`):
- `pub fn validate(bytes: &[u8], sink: &mut dyn Sink) -> ValidateResult<ValidationReport>`
- `pub struct ValidationReport { pub sections: SectionCounts }`
- `pub struct SectionCounts { types, core_types, imports, exports, canons, aliases, core_instances, instances, modules, components, start, custom }` — all `u32`, saturating-add on accumulation.

`validate` configures `WasmFeatures::default()` + `COMPONENT_MODEL` + `CM_NESTED_NAMES`, explicitly clearing every Preview‑3 CM feature (`CM_ASYNC`, `CM_ASYNC_STACKFUL`, `CM_MORE_ASYNC_BUILTINS`, `CM_THREADING`, `CM_ERROR_CONTEXT`, `CM_VALUES`, `CM_MAP`, `CM_FIXED_LENGTH_LISTS`, `CM_GC`, `SHARED_EVERYTHING_THREADS`) plus core `THREADS`, then drives `Validator::payload` in lockstep with `Parser::parse_all`.

**Feature-gate detection**: `wasmparser::Error::missing_wasm_feature()` returns the `WasmFeatures` bit attached to feature-rejection errors; `map_feature_gate` intersects that bit against known Preview‑3 flags in a specific priority order (async ⇒ shared-threads ⇒ threads ⇒ error-context ⇒ value ⇒ map ⇒ fixed-length-list) and returns the narrower `FeatureGate`. Everything else falls through to `ValidationErrorKind::Other(msg)` — pattern-matching wasmparser's message text for `IndexOutOfBounds` / `TypeMismatch` / etc. is fragile against wasmparser bumps and offers little over the raw text, so it's deliberately skipped in v0.1.

**Cargo.toml change**: added `features = ["features"]` to the crate's `wasmparser` dep (workspace pin has `default-features = false`; without `features` the `WasmFeatures` type is a ZST with no constants and no `intersects` method).

**Tests** (all pass, 4/4): empty 8-byte component preamble validates with zero counts; 3-byte truncated input errors through both `AccumulateSink` and `BailSink`; hand-crafted component with a `ComponentCanonicalSection` containing one `BackpressureInc` (tag `0x24`, not `0x08` as the task brief said — verified against `wasmparser::readers::component::canonicals`) fires `FeatureGate::Async`.

**Notes on the wasmparser API**: `wasmparser::types::Types` (returned by `ValidPayload::End`) is currently discarded — the M1 doc defers "how to expose Types to the runtime" to Milestone 3; exposing it now would either leak wasmparser types into the report or require a stand-in wrapper with no consumers. Path added is `/Users/zacharywhitley/git/wasm-cm/crates/wasmcm-validator/src/glue.rs`; edits at `/Users/zacharywhitley/git/wasm-cm/crates/wasmcm-validator/src/lib.rs` and `/Users/zacharywhitley/git/wasm-cm/crates/wasmcm-validator/Cargo.toml`.