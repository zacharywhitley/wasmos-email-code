Summary:

Wrote the `wasmcm-parser` decoder on top of the existing `ParseError` scaffolding. Public entry point `parse(bytes: &[u8]) -> ParseResult<wasmcm_ir::Component>` in `src/lib.rs`.

Section decoders (one file each, per task):
- `types.rs` — component type section: DefValType, FuncType, ComponentTypeBody, InstanceTypeBody, DefinedResource. Marks Async/Stream/Future/MapType/FixedLengthList/ErrorContext on encounter.
- `imports_exports.rs` — sections 10 & 11 with attributed ExternName (implements/versionsuffix/external-id) plus SortIdx helpers for both component and core kinds.
- `canon.rs` — section 8; 5 executable forms produce IR, all ~40 Preview-3 opcodes fold into `Canon::Deferred` with the correct `Feature` tag.
- `aliases.rs` — section 6, all three variants; Outer stays symbolic per critique #2.
- `instances.rs` — sections 2 & 5.
- `core_modules.rs` — section 1 (raw bytes via `unchecked_range`) and section 3 (core-type index bookkeeping).
- `decoder.rs` — driver state machine using `Parser::parse_all` + `Validator::payload` in lockstep. Handles nested components via a `ComponentBuilder` stack (produces `Arc<Component>`), nested core modules via a `module_depth` counter, populates all per-sort resolution tables with `Origin::{Import,Alias,Canon,Definition}`, and mints scope ids via `ScopeAllocator`.
- `features.rs` / `wp_err.rs` — shared helpers.

Tests (3/3 passing) in `src/lib.rs`: empty component, truncated preamble → `BadPreamble`, and a hand-encoded `(record (field "x" u32) (field "y" u32))` verifying `DefValType::Record` with two U32 fields and interned "x"/"y" labels.

Verified: `cargo check -p wasmcm-parser`, `cargo clippy -p wasmcm-parser --all-targets -- -D warnings`, `cargo test -p wasmcm-parser`, and `cargo check --workspace` all clean.

Deferred / worked around:
- **Enabled `features` cargo feature on wasmparser** in `crates/wasmcm-parser/Cargo.toml` because the design snippet requires `WasmFeatures::COMPONENT_MODEL | CM_NESTED_NAMES` and `Parser::set_features`, both compile-gated on that feature.
- **Preview-3 wasmparser flags kept ON** (cm_async, cm_error_context, streams/futures/map/values, etc.) so wasmparser will structurally decode them; task item 7 requires not-fail-hard, which conflicts with the design's "leave OFF" comment. Task item 8 (Validator bubbles up) still works — wasmparser Validator continues to enforce type-index bounds.
- **`raw: Box::from([])` on DeferredCanon** — wasmparser doesn't hand back the raw immediate bytes for a `CanonicalFunction`; byte-exact deferred round-trip needs a wire-capture pass (M2).
- **`ComponentTypeDecl::CoreType`/`Type` inside componenttype bodies use `CoreTypeIdx(0)`/`TypeIdx(0)` sentinels** — the IR variant carries an index, but component-type bodies use positional (declaration-order) indexing rather than emitting fresh typeidxs on the wire; the runtime does not consume these in v0.1.
- **Core `RefType` → `CoreValType` collapses to FuncRef/ExternRef** — a resource with a GC-ref rep is not modelled; validator layer catches misuse.

Files: `/Users/zacharywhitley/git/wasm-cm/crates/wasmcm-parser/src/{lib.rs,decoder.rs,types.rs,canon.rs,aliases.rs,imports_exports.rs,core_modules.rs,instances.rs,features.rs,wp_err.rs}` and `/Users/zacharywhitley/git/wasm-cm/crates/wasmcm-parser/Cargo.toml`.