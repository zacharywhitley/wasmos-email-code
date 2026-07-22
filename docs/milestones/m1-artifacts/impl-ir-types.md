All three commands succeed: `cargo check -p wasmcm-ir`, `cargo clippy -p wasmcm-ir --all-targets -- -D warnings`, `cargo test -p wasmcm-ir` (7/7 passing), and the whole workspace still builds clean. No new dependencies were added.

## Summary

Created 10 module files under `/Users/zacharywhitley/git/wasm-cm/crates/wasmcm-ir/src/`: `lib.rs`, `index.rs`, `resource.rs`, `string_table.rs`, `deferred.rs`, `types.rs`, `alias.rs`, `canon.rs`, `imports.rs`, `instances.rs`, `eq.rs`.

Key structural decisions where the design left room:
- **ResourceType** kept as a single enum with `Defined(DefinedResource)` and `Imported(TypeBound)` variants (rather than splitting into two `TypeDef` variants) — keeps `TypeDef::Resource` as a single arm and lets pattern-matches on "any resource" stay one line.
- **Component/Instance type body equality** in `structural_eq` uses derived `PartialEq` on the decl slices for M1; a full spec-conformant subtype check is validator work and lives outside the IR.
- **Per-sort resolution tables** modeled as `Vec<ResolvedRef>` where `ResolvedRef.origin: Origin` tags the producer (`Import`/`Alias`/`Canon`/`Definition`/`Instance`/`CoreInstance`) — enough for O(1) deref, extension-friendly.
- **`ScopeAllocator`** in `resource.rs` — monotonic minter so the parser can hand a fresh `component_scope: u32` to the root plus every nested `Arc<Component>`.
- **DeferredCanonKind** enumerates all ~42 Preview-3 opcodes from `research-cm-binary.md` explicitly (marked `#[non_exhaustive]`) so promotion is a match-arm addition, not a byte-tag lookup.
- **DefValType** contains all deferred value-type variants (`Stream`, `Future`, `Map`, `FixedLengthList`, `ErrorContext`) so the decoder never structurally faults.

Unit tests (7 total): identical records structurally-eq; records differing by label not eq; two resources with same rep/dtor but different `ResourceId`s NOT `resource_eq`; same-id resources are `resource_eq`; scope allocator monotonic; string table interns/deduplicates; feature set mark/has round-trips.

Narrowly-scoped `#[allow(clippy::struct_excessive_bools)]` on `FeatureSet` (justified: orthogonal feature flags, not a state machine). No deviations from the design.