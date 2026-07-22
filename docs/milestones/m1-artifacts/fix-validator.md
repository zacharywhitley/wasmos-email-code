Clippy pedantic clean. My changes compile cleanly, all 7 validator tests pass (4 pre-existing + 3 new regression tests). Let me deliver the summary.

---

Addressed Validator review findings #2, #3, #4, and #5 entirely within `crates/wasmcm-validator/src/glue.rs`.

Absolute paths touched:
- `/Users/zacharywhitley/git/wasm-cm/crates/wasmcm-validator/src/glue.rs`

Design:
- Added a `ContextTracker` struct with `depth`, a `stack` of `NestingKind::{Component,Module}` frames, a `path: Vec<u32>` of component-index hops, a per-level `component_children_at_level` counter for minting the next hop's index, and a rolling `SectionCtx`.
- `observe_section()` runs **before** `Validator::payload()` so the current payload's error is attributed to the section it belongs to; `observe_nesting()` runs **after** so `ComponentSection`/`ModuleSection`/`End` themselves report at the level where they were declared. Module frames don't contribute a `ComponentPath` hop (per CM semantics — the path walks the component index space).
- `section_id_for()` maps every section-bearing Payload variant to its wire section id (component ids 0–11; core ids reused inside Module frames — depth disambiguates).
- `update_counts()` is now gated on `ctx.depth == 0`, so nested-subcomponent sections no longer pollute the root's `SectionCounts` (finding #3).
- `lift_error()` calls `ctx.location_at(offset)`, which produces `Span::new(offset, offset+1)` — a one-byte underline — plus the current `section` and cloned `component_path` (findings #2 and #4). Comment documents why a wider span awaits an upstream wasmparser API.
- `classify()` now performs ASCII-lowercased substring matching over `e.message()` (via `to_lower` to avoid extra allocations) against a set of named `SIG_*` constants. Emits `IndexOutOfBounds`, `TypeMismatch`, `ExternKindMismatch`, `CanonOptConflict`, `CanonOptDuplicate`, `NotAResource`, `EmptyRecord`, `FlagsArity`, `DuplicateLabel`, `OuterAliasEscapes`; unrecognized falls through to `Other` (finding #5). Ordering is specific-before-generic. Fields we can't faithfully extract from a free-form message use `u32::MAX` / `"unknown"` placeholders, documented in the doc-comment.

New regression tests (raw-bytes fixtures inlined so the crate has no build-time dep on wasm-tools):
- `nested_subcomponent_canons_do_not_aggregate_into_root_counts` — assembled via wasm-tools from a WAT with 1 root canon + a nested subcomponent containing 3 canons; asserts `report.sections.canons == 1` and `components == 1`.
- `error_inside_canon_section_carries_section_id_8` — the existing async-canon rejection now also asserts `loc.section.id == 8`, empty `component_path`, and a non-empty span.
- `out_of_bounds_typeidx_categorized_as_index_out_of_bounds` — hand-crafted 5-byte `canon lift` entry (outer tag 0x00, inner 0x00, all indices 0) in an otherwise-empty component; asserts the error kind is `IndexOutOfBounds`, not `Other`.

Verification:
- `cargo test -p wasmcm-validator --all-targets` → 7/7 pass.
- `cargo clippy -p wasmcm-validator --all-targets -- -D warnings` clean (fresh, after `cargo clean`).
- `cargo test -p wasmcm-{loc,types,ir,linker,canonical,resources,runtime,host-api}` all pass; `wasmcm-ir` reports 9 tests.

Workspace-level check note: `cargo check --workspace` and `cargo clippy --workspace` fail — but the failures are entirely in `crates/wasmcm-parser/` (calls to `absorb_core_type` / `absorb_core_module` with wrong arity, and a missing `Clone` on `wasmcm_ir::Component`). Those errors reference parser Finding #6 fixes in progress and are out of scope for this task (validator only). They were present before my changes; validator has no dep on parser.