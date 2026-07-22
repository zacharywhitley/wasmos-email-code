All 15 previous tests pass, and 4 new tests were added (2 IR, 2 parser). The differential harness (`all_fixtures_agree`) still passes, confirming no fixture regressions.

Let me double-check by counting: 9 (IR, was 7 → +2) + 5 (parser, was 3 → +2) + 4 (validator, unchanged) + 1 (differential, unchanged) = 19 tests total, all passing.

Files changed:
- `crates/wasmcm-ir/src/types.rs` — added `CoreType` enum (Func/Other); changed `ComponentTypeDecl::CoreType`/`Type` and `InstanceTypeDecl::CoreType`/`Type` to carry `Box<CoreType>` / `Box<TypeDef>`; dropped derived `PartialEq`/`Eq`/`Hash` on those decls and on the body wrappers because `TypeDef` deliberately isn't `PartialEq`.
- `crates/wasmcm-ir/src/lib.rs` — added `Component::core_types: Vec<CoreType>`, updated `empty()`, re-exported `CoreType`, added two IR-level regression tests.
- `crates/wasmcm-ir/src/eq.rs` — walked `ComponentTypeDecl` / `InstanceTypeDecl` explicitly via `structural_eq` on inline `TypeDef` bodies; kept `ComponentTypeExtern` and `CoreType` on derived `==` (both correct since they only carry primitive data / opaque indices).
- `crates/wasmcm-parser/src/types.rs` — added `translate_core_type` (shared between finding #1 and #6); recursed inline `Type(...)` / `CoreType(...)` decls into the real bodies; refactored the decl translators to take the full builder so they can mint resource ids.
- `crates/wasmcm-parser/src/core_modules.rs` — `absorb_core_type` now takes and pushes the decoded body onto `Component::core_types`.
- `crates/wasmcm-parser/src/decoder.rs` — added `core_types` field to `ComponentBuilder`; call site now translates the body before absorbing.
- `crates/wasmcm-parser/src/lib.rs` — added two hand-crafted-wire regression tests.

Summary:

Files changed: `crates/wasmcm-ir/src/{types.rs, lib.rs, eq.rs}` and `crates/wasmcm-parser/src/{types.rs, core_modules.rs, decoder.rs, lib.rs}`. Nothing outside `wasmcm-ir` / `wasmcm-parser` was touched.

Key structural decisions.
- One `CoreType` shape covers both findings. It lives in `wasmcm-ir::types` as an enum: `Func { params: Box<[CoreValType]>, results: Box<[CoreValType]> }` (the M1-specified minimal shape) plus a catch-all `Other` for module types and non-func rec-group entries so the parser never has to bail on a valid wire form whose body M1 doesn't need to model. Sharing one type between `Component::core_types` (finding #6) and the inline `ComponentTypeDecl::CoreType` / `InstanceTypeDecl::CoreType` bodies (finding #1) lets a future consumer compare inline coretypes against top-level ones.
- Inner Type decls use `Box<TypeDef>` per the task's hint (breaks the recursion).
- Because `TypeDef` deliberately doesn't derive `PartialEq` (adjustment #12), `ComponentTypeDecl`, `InstanceTypeDecl`, `ComponentTypeBody`, and `InstanceTypeBody` also had to drop those derives. `structural_eq` in `eq.rs` grew explicit walkers (`component_body_decls_eq`, `component_decl_eq`, etc.) that recurse into inline `TypeDef` bodies via `structural_eq` itself and defer opaque-index comparison (`ComponentTypeExtern`) to derived `==`.
- The parser's decl translator now takes `&mut ComponentBuilder` instead of just strings/features so it can recurse through `translate_component_type` (which may mint `ResourceId`s).

Tests added (4, beyond the 3 required, all passing):
- `wasmcm_ir::tests::structural_eq_identical_component_type_bodies` — the finding-#3 assertion.
- `wasmcm_ir::tests::structural_eq_component_bodies_differ_by_inline_type` — reversion guard proving the inline body actually participates in equality.
- `wasmcm_parser::tests::componenttype_body_preserves_inline_record` — hand-crafted component with a componenttype containing an inline `(record (field "n" u32))`; asserts the decl decodes to `Type(Box<TypeDef::Defined(Record{...})>)` rather than the old sentinel.
- `wasmcm_parser::tests::core_type_section_body_is_captured` — top-level `(core type (func (param i32) (result i32)))`; asserts it lands on `Component::core_types[0]` as `CoreType::Func` and that `core_types_by_idx` still tracks the index space.

Verification: `cargo check --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace` all green. All 15 pre-existing tests still pass; the differential harness (`all_fixtures_agree`) still agrees with `wasmparser::Validator` across all 12 fixtures.

Deferred: the `Import` half of the finding-#6 illustrative test (`(import "..." (core module ...))` referencing a top-level coretype) — a module-type body currently decodes to `CoreType::Other`, so a full import round-trip would need the module-type walker; that's explicitly deferred by the task's "extend later if module-type bodies become needed" clause. `ComponentTypeExtern` equality via `structural_eq` still uses derived `==` on typeidx values rather than following into the enclosing componenttype's type space — a spec-heavy follow-up that's out of scope for these two findings.