# Milestone 1 — Parser, Validator, IR

**Goal:** WasmCM can parse and validate representative real-world components
without executing them.

**CLI acceptance:** `wasmcm inspect foo.component.wasm` produces a stable,
human-readable summary; `wasmcm validate` reports semantic errors.

Synthesized from the design workflow output in
[`m1-artifacts/`](m1-artifacts/) (3 research reports + 2 competing IR
proposals + adversarial critiques of each + error-model and CLI designs).

---

## Decisions

1. **Parser backend:** `wasmparser` 0.254+, feature-gated to
   `default-features = false, features = ["validate", "component-model", "hash-collections"]`.
   6 pure-Rust transitive deps, all `wasm32-unknown-unknown` clean.
2. **IR bias:** **own-types.** The IR is fully independent Rust; wasmparser
   lives entirely inside `wasmcm-parser` (and `wasmcm-validator`).
   `wasmcm-ir` has zero wasmparser dependency. No `'a` lifetime
   propagates past the decoder function; no wasmparser type appears in a
   public IR field.
3. **Validation:** wasmparser's `Validator` runs in lockstep with the
   parser via `Validator::payload(&payload)`. We do not reimplement
   Component Model validation. The IR stores only what the validator
   accepted.
4. **Error handling:** `thiserror` in library crates, two-layer
   (`ParseError` + `ValidationError`), spans everywhere, `Diagnostics`
   sink with pluggable `BailSink`/`AccumulateSink`. `miette` in the CLI
   only. Error codes `WCM<section><n>` are stable; message text is not.
5. **Validator artifacts stay out of the runtime IR.** A sibling
   `ValidationReport` holds ascribed export subtypes, index-space audit
   trail, and per-section entry counts. `Component` (the IR) holds only
   what the runtime executes.
6. **12 seed fixtures** cover plan §26 items 00-13, hand-authored in
   `.wat` (source of truth), regenerated to `.wasm` via a pinned
   `wasm-tools` under `just regenerate-fixtures`.

---

## Parser + IR: the shape

Crate: [`wasmcm-ir`](../../crates/wasmcm-ir/) — `no_std + alloc`.

The own-types design in [`m1-artifacts/design-ir-own-types.md`](m1-artifacts/design-ir-own-types.md)
is the baseline. It commits to fully-owned data, typed per-sort indices,
`Arc<[u8]>` only for embedded core-module bodies, and `Box<[..]>` for
variable-length children. The critique in
[`m1-artifacts/critique-ir-own-types.md`](m1-artifacts/critique-ir-own-types.md)
identified real defects; the following adjustments to the baseline
resolve them:

### Adjustments to the baseline design

1. **Per-sort resolution tables (critique #1).** In addition to the
   producer-keyed vectors (`imports`, `aliases`, `canon`), `Component`
   carries resolved index tables — `funcs: Vec<FuncRef>`,
   `values: Vec<ValueRef>`, etc. — one per component-level and core-level
   index space, computed once during decoding. Downstream code
   dereferences `FuncIdx(5)` through the table, never by re-scanning
   producer vectors. The IR is still validated once and immutable after
   parse.
2. **Home for imported abstract resource types (critique #3).** Add a
   distinct `TypeDef` variant for imported abstract types — the
   `(import "foo" (type (sub resource)))` case — carrying its
   `TypeBound`. `own<T>` / `borrow<T>` validation accepts either a
   defined resource or an abstract-resource-typed import.
3. **`ResourceType::dtor` is a `CoreFuncIdx`, matching the wire
   (critique #5, corrected during implementation).** The CM spec
   defines `resourcetype = valtype core:funcidx?` — the destructor
   lives in the local core module's func space, not the component's.
   An earlier version of this adjustment specified `FuncIdx`; that was
   a spec misreading. Corrected in `wasmcm-ir::DefinedResource` after
   the parser review flagged the wire/IR mismatch.
4. **`FuncType` / `CanonOpts` leave room for Preview 3 fields
   (critique #4).** `CanonOpts` is a struct with explicit `async: bool`,
   `callback: Option<CoreFuncIdx>`, `always_task_return: bool` fields
   (defaulted to sync); `FuncType` reserves `is_async: bool`. All
   default to false in v0.1 and are validator-rejected when true.
   Preview 3 activation flips defaults, not shape.
5. **`ResourceId` carries scope (critique #12).** `ResourceId` is
   `(component-scope-id: u32, resource-slot: u32)`; the component scope
   is minted at decode time for every parsed `Component` and inherited
   into any `Arc<Component>` share. Cross-composition equality is
   well-defined.
6. **Nested-component `Arc` sharing kept, aliases stay symbolic
   (critique #2 for own-types).** `Alias::Outer` retains the raw
   `(count, target)` pair; resolution against the enclosing scope stack
   happens at instantiation time, not at parse time. This lets the same
   `Arc<Component>` appear at multiple sites without their outer
   aliases meaning different things.
7. **Explicit `schema_version: u32` on `Component` (critique #6).**
   Bumped on any layout change. Serialization uses `postcard` with an
   outer envelope carrying the version; loading a lower-numbered file
   is a supported operation, higher is a hard error.
8. **String interning for label vocabulary (critique #7).** `wasmcm-ir`
   owns a `StringTable`; record field names, variant case names, flags
   labels, enum labels, and interface names use `StringId` internally.
   `Box<str>` still appears in externally-facing places (import/export
   `ExternName`) where semver / attribute structure is more important
   than dedup.
9. **Validator-only state lives in `ValidationReport` (critique #8).**
   `Export.ascribed_subtype`, per-section audit counts, and any
   `IndexSpaces`-shaped summary move to a sibling struct. `Component`
   is what the runtime consumes; `ValidationReport` is what
   `wasmcm validate --verbose` prints.
10. **`Alias` enum is defined explicitly (critique #9).** Three
    variants — `InstanceExport`, `CoreInstanceExport`, `Outer` — each
    with named fields; `count` is `u32`, `target` is a typed sort
    reference. No bare `u32` fields on the surface anywhere.
11. **`Arc` requires atomics — flagged in the crate `no_std` docs
    (critique #10).** `wasmcm-ir` compiles on `wasm32-unknown-unknown`
    (which has atomics) out of the box; targets without atomics need
    a `portable-atomic` feature gate documented up front.
12. **`PartialEq` on `TypeDef` is deliberately *not* derived
    (critique #11).** Two `resource_eq(...)` and `structural_eq(...)`
    helpers make the distinction explicit at every call site. Derived
    equality would silently do the wrong thing on resource types.

### The critiqued thin-wrapper design is retained as a rejected
### alternative

See [`m1-artifacts/design-ir-thin-wrapper.md`](m1-artifacts/design-ir-thin-wrapper.md)
and its critique. Two structural issues rejected it, not tunable
defects:

- Re-exporting `wasmparser::PrimitiveValType`, `ComponentExternalKind`,
  `CoreValType`, etc. from `wasmcm-ir` makes wasmparser part of the
  public API. Any wasmparser semver bump — and wasmparser bumps often
  — becomes a breaking change for every downstream. Violates ADR-006.
- `Arc<Component>` sharing plus per-instantiation `ResourceId`
  freshening requires interior mutability inside the IR. "IR is stable
  data after parse" cannot hold.

---

## Validator

Runs alongside the parser in a single pass. Per `wasmcm-validator`:

```rust
let mut features = wasmparser::WasmFeatures::default()
    | wasmparser::WasmFeatures::COMPONENT_MODEL
    | wasmparser::WasmFeatures::COMPONENT_MODEL_NESTED_NAMES;
// Preview 3 features (COMPONENT_MODEL_ASYNC, THREADS) are LEFT OFF.
let mut validator = wasmparser::Validator::new_with_features(features);

for payload in wasmparser::Parser::new(0).parse_all(&bytes) {
    let payload = payload?;
    validator.payload(&payload)?;   // fatal on invalid
    ir_builder.absorb(&payload)?;   // populates wasmcm-ir
}
let types = validator.types(0).expect("root component types resolved");
ir_builder.finish(types)?;
```

Deferred features are recognized structurally by wasmparser
(so byte counts are correct) but wasmparser's validator rejects them
because we didn't enable the feature flag. WasmCM's validator layer
translates the wasmparser rejection into `ValidationError::UnsupportedFeature(FeatureGate::Async)`
with a location — useful for the "reject cleanly" behavior specified
in ADR-002.

Multi-error mode is a WasmCM-side concern (`AccumulateSink`) — for
constructs where WasmCM's own rules run *on top* of wasmparser's, such
as canon-opt combination or resource-lifecycle closure.

---

## Error model

Per [`m1-artifacts/design-error-model.md`](m1-artifacts/design-error-model.md),
adopted as-is:

- Shared `wasmcm-loc` crate defines `Span`, `ComponentPath`, `SectionCtx`,
  `Location`, and a reserved `SourceRef` for future DWARF / source-map work.
- `ParseError`: variant enum, always fatal (LEB overflow, bad preamble,
  unknown discriminant, UTF-8 error, trailing garbage). Locations are
  attached at throw time.
- `ValidationError`: variant enum, carries `Location` and optionally a
  `ConstructRef` handle back into the parsed IR (`Type(u32)`,
  `Canon(u32)`, etc.).
- `Diagnostics` accumulator implements the `Sink` trait; validator is
  written once, parameterized on `&mut dyn Sink`.
- CLI-side `WasmcmError` unifies both plus `Many(Diagnostics)` plus
  `Io`. Never leaks into libraries.
- Stable error codes `WCM<section><n>`; message text is not stable.

---

## CLI + fixtures

Per [`m1-artifacts/design-cli-fixtures.md`](m1-artifacts/design-cli-fixtures.md),
adopted as-is:

- `wasmcm inspect` — default text tree; `--verbose` for structural
  detail; `--json` with `schemaVersion: "1"` for tooling.
- `wasmcm validate` — silent on success; errors as `inspect`.
- `wasmcm imports` / `wasmcm exports` — thin subset wrappers for pipe-
  friendly use.
- Exit codes: `0` success, `1` parse error, `2` validation error, `64`
  usage error.
- 12 seed fixtures under `tests/fixtures/NN-name/`, source-of-truth is
  `.wat` (+ `.wit` where used); `.wasm` and text/json goldens
  regenerated by `just regenerate-fixtures` against pinned `wasm-tools`.
- A 13th slot (`12-wasi-hello-adapter`) lives under
  `tests/conformance/large/` for the WIT-pipeline path — not in the
  fast lane; asserts "parses, validates, roundtrips" only.

---

## Open questions (deferred to implementation)

- **Concrete `TypeDef` variants for imports and abstract resources** —
  a single `TypeDef::Bound(TypeBound)` variant, or split
  `Import`/`AbstractResource`? Decide when writing the enum; both
  compile.
- **`Component::intern()` pass** — later optimization; can dedupe
  identical `DefValType` subtrees post-parse without touching the wire
  format.
- **`postcard` vs `bincode` for serialization** — cache format is
  post-M1 work; both are candidates. `postcard` is `no_std`-clean,
  which nudges toward it.
- **How to expose `wasmparser::types::Types` to the runtime** — if the
  runtime needs id-canonicalized subtype checks that wasmparser already
  computed, the option is `TypeUniverse::from_wasmparser_types(...)` in
  `ValidationReport`. If we can get by with structural equality plus
  `resource_eq`, we skip this and delete the coupling entirely. Decide
  in Milestone 3.

---

## Milestone 1 exit criterion

Restated from plan §4:

> WasmCM can parse and validate representative real-world components
> without executing them.

Concretely:

- All 12 seed fixtures parse and validate.
- `wasmcm inspect` produces stable text and JSON output that matches
  goldens under `tests/fixtures/NN-name/inspect.{txt,json}`.
- `wasmcm validate` accepts every fixture and rejects a small
  hand-crafted "invalid" corpus (bad LEB128, out-of-range typeidx,
  mistyped externdesc, Preview 3 canon in a v0.1 build).
- The `12-wasi-hello-adapter` large fixture parses, validates, and
  roundtrips.
- The `wasmcm-ir` crate compiles clean for `wasm32-unknown-unknown`
  with no wasmparser dependency in its transitive graph (i.e., the IR
  consumer path — the runtime — is engine-free by construction, not by
  feature gating).
- **Parity with Wasmtime on parse+validate.** For every component in
  Wasmtime's Component Model test corpus (`crates/wit-component/tests/components/`,
  `tests/misc_testsuite/component-model/`) plus wasm-tools'
  `tests/cli/component-model/`, `wasmcm validate` accepts iff
  Wasmtime accepts. Disagreements are hard failures until either the
  spec ambiguity is upstreamed or WasmCM is fixed. This is the M1
  slice of the broader Wasmtime differential-testing strategy that
  runs across every milestone (see [`../../tests/README.md`](../../tests/README.md)
  and plan §23).

## M1 implementation status

Core M1 code is landed and green: all 12 fixtures parse + validate,
`wasmcm inspect` prints the expected summary, the differential harness
sweeps every fixture and gets agreement with the wasmparser oracle,
`cargo test --workspace` is **34 passing / 0 failing** (17 parser +
9 IR + 7 validator + 1 differential), and
`cargo clippy --workspace --all-targets -- -D warnings` is clean.

### All originally-critical findings fixed

- **[fixed] Validator: core function bodies were never validated.**
  `ValidPayload::Func`'s `FuncToValidate` was dropped. Now runs
  `FuncValidator::validate(body)` per code-section entry.
- **[fixed] Validator: over-restricted core features.** Was disabling
  core `THREADS` alongside the CM Preview-3 flags, which would have
  rejected valid Endive-runnable components. Now only CM-level
  Preview-3 flags are gated; core proposals inherit wasmparser defaults.
- **[fixed] Validator: missing `FeatureGate::Gc`.** `CM_GC` was
  disabled but fell to `Other`. Added the variant and mapping arm.
- **[fixed] IR / parser: `dtor` index-space mismatch.** See adjustment
  #3 above.

### All 10 deferred review findings now fixed

Addressed by a second workflow round; artifacts in
[`m1-artifacts/fix-{ir,parser,validator}.md`](m1-artifacts/).

- **[fixed] Parser #1** — inner `ComponentTypeDecl::Type` / `CoreType`
  and `InstanceTypeDecl` bodies now carry `Box<TypeDef>` / `Box<CoreType>`
  instead of sentinel `TypeIdx(0)`. WIT worlds decode faithfully.
- **[fixed] Parser #3** — new `wp_err::categorise()` matches
  wasmparser message text into `ParseErrorKind::{UnexpectedEof,
  BadLeb128 { Truncated/Overflow/Overlong }, BadUtf8, TrailingGarbage,
  UnknownSectionId, UnknownDiscriminant, …}`. `Other` reserved for
  genuinely unrecognized cases.
- **[fixed] Parser #4** — new `helpers::u32_index(...)` returns
  `ParseResult<u32>` instead of `unwrap_or(u32::MAX)` clamping. Every
  ordinal site in `decoder.rs`, `canon.rs`, `core_modules.rs`,
  `imports_exports.rs` now goes through it.
- **[fixed] Parser #6** — new `Component::core_types: Vec<CoreType>`;
  top-level `Payload::CoreTypeSection` bodies land there (and the IR
  `CoreType` is shared with the inline-body Parser #1 fix).
- **[fixed] Parser #7** — `CanonicalOption::CoreType` / `Gc` now
  detected and downgraded to `Canon::Deferred` with the appropriate
  `Feature` mark; silent acceptance eliminated.
- **[fixed] Parser #8** — new `DeferredStart` carrier preserves
  `ComponentStartFunction` payload; new `parse_full` entry point
  returns `ParseArtifacts { component, deferred_starts }` so future
  Preview-3 promotion doesn't need a re-parse.
- **[fixed] Parser #11** — new `helpers::internal_error(...)`; nested
  `End` pops on `current_path` / `pending_nested_component_idx` are
  now checked and return an internal error on invariant violation.
- **[fixed] Validator #2** — new `ContextTracker` threads section id
  and component-path depth through the driver loop; every
  `ValidationError`'s `Location` carries the section it arose from
  and the nested-component path.
- **[fixed] Validator #3** — `update_counts` now gated on
  `ctx.depth == 0`; nested-subcomponent sections no longer pollute
  the root's `SectionCounts`.
- **[fixed] Validator #4** — `lift_error` produces `Span::new(offset,
  offset + 1)` (one-byte underline) instead of zero-length points.
  Wider spans await an upstream wasmparser API.
- **[fixed] Validator #5** — new `classify()` performs case-insensitive
  substring matching over wasmparser error messages, emitting the full
  structured taxonomy (`IndexOutOfBounds`, `TypeMismatch`,
  `ExternKindMismatch`, `CanonOptConflict`, `CanonOptDuplicate`,
  `NotAResource`, `EmptyRecord`, `FlagsArity`, `DuplicateLabel`,
  `OuterAliasEscapes`). `Other` reserved for genuinely unrecognized.

### Remaining known limitations (not yet addressed)

- **Module-type bodies** — `CoreType::Other` currently swallows the
  full `core:moduletype` shape; parseable but not walkable. Extend
  when a corpus actually needs it (M8 Endive integration likely).
- **`ComponentTypeExtern` structural equality** — still uses derived
  `==` on `TypeIdx` instead of following into the enclosing type
  space. Spec-heavy work; deferred.
- **Nested-component `Start` payloads** — captured on the child
  builder but dropped at finish; full nesting-aware surfacing needs
  an IR-shape change beyond this round's scope.

The exit criterion is now met for the seed fixture set AND the
findings that would have blocked broader corpora. Ready for the
Wasmtime CM corpus parity sweep next.

### Corpus parity sweep

Ran — see [`m1-corpus-sweep.md`](m1-corpus-sweep.md).

**525 corpus files** (from `bytecodealliance/wasm-tools`'s
`tests/cli/component-model/` extracted via `wasm-tools json-from-wast`),
comprising 169 positive and 356 negative fixtures. Post-fixes result:

- **100 accepts, 71 incidental rejects, 354 expected rejects, 0 false
  negatives, 0 false positives, 0 I/O errors.**
- Sweep is driven by `just fetch-corpus` (populates `tests/corpus/`,
  gitignored) + `cargo test -p wasmcm-differential tests::external_corpus_agrees`.
- Oracle now uses `wasmcm_validator::v01_features()` for parity with
  WasmCM's own advertised feature set.

Sweep surfaced one P0 wasmcm bug (parser was silently dropping core
`WasmFeatures::THREADS`, contradicting the validator's policy) and
three lower-priority issues (oracle-side feature drift; corpus
staleness on nested-names — resolved as a side effect of the oracle
alignment). All fixed.

The `tests/corpus/wasmtime/` slot is empty — Wasmtime's
`crates/wit-component/tests/components/` path no longer exists at
current HEAD. Populating it needs either a pinned older SHA or a
re-point at the crate's new home; tracked as follow-up.

## Follow-on ADR

The IR shape decisions above are captured durably in
[ADR-003 — Component IR](../decisions/ADR-003-component-ir.md).
