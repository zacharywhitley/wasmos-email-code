All fixes done. Final verification pass complete:
- `cargo check --workspace` — clean
- `cargo clippy --workspace --all-targets -- -D warnings` — clean  
- `cargo test --workspace` — 34 passing, 0 failing (baseline was 19; the 15 pre-existing plus 4 that landed in Phase 1)

Files changed (all in `/Users/zacharywhitley/git/wasm-cm/crates/wasmcm-parser/src/`):
- `wp_err.rs` — rewritten
- `helpers.rs` — new file (u32_index, internal_error, DeferredStart)
- `lib.rs` — added `parse_full` + `ParseArtifacts` + 3 regression tests
- `decoder.rs` — u32_index / internal_error / DeferredStart wiring
- `canon.rs` — u32_index + Canon::Deferred downgrade for CoreType/Gc opts
- `core_modules.rs` — u32_index + ParseResult return types
- `imports_exports.rs` — u32_index + ParseResult return

---

**Finding #3 (wp_err.rs):** Replaced blanket `ParseErrorKind::Other` fallback with `categorise()`, a case-insensitive substring matcher over wasmparser message text. Recognises leb128/varint/integer families (Truncated / Overflow / Overlong per keyword), "unexpected end", "invalid utf-8", "trailing bytes", "unknown section", "unknown/invalid <hex>" (extracts the hex byte into `UnknownDiscriminant`), and preamble/magic. 9 unit tests + 1 end-to-end wire test cover the categorization.

**Finding #4:** Added `helpers::u32_index(n, kind, &loc) -> ParseResult<u32>` returning a categorised error instead of clamping to `u32::MAX`. Every ordinal site in `decoder.rs`, `canon.rs`, `core_modules.rs`, `imports_exports.rs` now goes through it; `absorb_import`, `translate_canon`, `absorb_core_module`, `absorb_core_type` gained `ParseResult` returns and a `&Location` context. The only remaining `unwrap_or` is the preamble error-span cast where the input `take` is bounded to ≤8, and a bounded loop in `rebuild_string_table`.

**Finding #7 (canon.rs):** New `canon_has_deferred_only_opt()` detects `CanonicalOption::CoreType(_) | Gc`. When present on a Lift/Lower, the entire canon is emitted as `Canon::Deferred` via `deferred_from_opts()` instead of silently dropping the option. `Feature::Async` is marked as the closest existing FeatureSet field (with a TODO comment noting a real GC bit belongs in an IR-shape review, which is out of scope per the task).

**Finding #8 (helpers.rs + lib.rs + decoder.rs):** Added `pub struct DeferredStart { func_index, arguments, results }` and new public `parse_full(bytes) -> ParseResult<ParseArtifacts>` returning `{ component, deferred_starts }`. `Payload::ComponentStartSection { start, .. }` now copies the full `ComponentStartFunction` payload into the builder; the root's list is surfaced via `ParseArtifacts`. Nested-component starts stay on the child builder and are dropped at finish with a documented TODO — full nesting-aware surfacing requires an IR-shape change.

**Finding #11 (decoder.rs):** Added `helpers::internal_error(what, &loc)`. The nested-`End` handler now checks `current_path.0.pop()` and `pending_nested_component_idx.pop()`; either returning `None` produces an internal-invariant `ParseError` instead of silently corrupting state.

**Regression tests added:** `truncated_leb_in_type_section_maps_to_bad_leb128_truncated`, `invalid_utf8_in_import_name_maps_to_bad_utf8`, `component_start_section_payload_is_captured` (uses `parse_full` to assert `deferred_starts[0]` matches the constructed wire), plus 9 categorization unit tests in `wp_err::tests`.