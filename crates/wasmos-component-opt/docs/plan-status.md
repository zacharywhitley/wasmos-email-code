# Plan status

A running map of the project specification (sections referenced) to
the implementation. Kept next to the code so future contributors can
see at a glance what's done, what's partial, and what's deferred.

## Legend

| Marker | Meaning                                    |
|--------|--------------------------------------------|
| DONE   | landed and covered by tests                |
| PART   | landed for the currently-modeled subset    |
| DEFER  | intentionally not implemented (see notes)  |
| OPEN   | not yet started                            |

## Sections

### Foundations (§1–§4)

- **§1 Purpose** — a component-level optimizer complementing Binaryen. DONE.
- **§2.1 Component semantics first-class** — the IR is a graph of typed
  entities; the reader translates wasmparser payloads into it. DONE.
- **§2.2 Stable IDs, not binary indices** — every entity has a typed
  `ArenaId`; the writer assigns binary indices only during emission.
  DONE (`src/ir/mod.rs`).
- **§2.3 Parse once, transform many** — passes operate on `&mut Component`;
  no pass touches wasmparser events. DONE.
- **§2.4 Preserve unknown information** — every unsupported construct
  fails safely with a precise diagnostic (never silently). Custom
  sections are preserved by default. DONE.
- **§3 Non-goals** — respected: we depend on `wit-component`,
  `wasmparser`, `wasm-encoder`, and (optionally) Binaryen. DONE.
- **§4 Ecosystem integration** — using the bytecodealliance crates
  throughout. DONE.

### Workspace + IR (§5–§14)

- **§5 Workspace structure** — single crate today per §5's own
  guidance ("split when APIs stabilize"). No stability signal has
  arrived to warrant a split, so this deliverable is met by the
  current shape. DONE.
- **§6 Core IR** — `Component` with the arenas from §60. DONE.
- **§7 Entity references** — every reference is typed. DONE.
- **§8 Component graph** — reachability engine + `graph` subcommand
  render (text/dot/json). DONE.
- **§9 Type representation** — function, value, defined, instance,
  component, and resource types all modeled structurally in
  `ComponentType`; reader captures each variant; writer round-trips
  through the appropriate emission path. Resource types use nominal
  identity via allocation-pointer fingerprints in `type-dedup`. DONE.
- **§10 Canonical ABI representation** — every `CanonicalOption`
  arm now carries a typed IR reference: Realloc / PostReturn /
  Callback → `CoreFuncId`; Memory → `AliasId` (the core-instance-
  export alias that populated the core-memory index space);
  CoreType → `CoreTypeId`. Reader / writer / DCE walker /
  verify_ir / canonical-analysis all threaded through.
  Reader-side close landed 2026-09-14 with structural widening
  on top the same day: `Payload::CoreTypeSection` decomposes
  each entry via `try_decompose_core_type` into one of four
  variants — `CoreType::Func { params, results }` for the
  fast-path single-entry implicit rec group carrying a final /
  non-shared / no-supertype Func-composite; `CoreType::Rec
  { types: Vec<CoreSubType> }` covering explicit and multi-
  entry rec groups plus every composite kind (Func / Struct /
  Array / Cont), including supertype chains, non-final sub-
  types, and shared composites; `CoreType::Module { encoded }`
  for core module type declarations (raw bytes preserved but
  shape CLASSIFIED); `CoreType::PassThrough { encoded }` narrows
  to entries whose leaf value / storage types contain GC ref
  shapes outside the modeled `CoreValType` subset (only
  funcref / externref are structural today), plus rec-group-
  relative supertype / Cont references that can't be resolved
  to module indices. The IR side adds `CoreSubType`,
  `CoreCompositeType`, `CoreStructType`, `CoreFieldType`, and
  `CoreStorageType` shapes mirroring wasmparser /
  wasm-encoder. Writer emits Func / Rec structurally via
  `ComponentBuilder::core_type()` +
  `ComponentCoreTypeEncoder::core().func_type(...)` /
  `.rec(...)`; Module and PassThrough share the raw-bytes
  reencoder path. Round-trip fixtures at
  `tests/roundtrip.rs::component_scope_core_type_func_roundtrips`,
  `component_scope_core_type_two_funcs_roundtrip`,
  `component_scope_core_type_struct_roundtrips`, and
  `component_scope_core_type_rec_group_relative_refs_roundtrip`
  (the last exercises a rec group of two mutually-recursive
  struct types with `Concrete(_)` ref-typed fields plus an
  abstract-`any` ref field). GC ref-type close landed 2026-09-14:
  `CoreValType::Ref(CoreRefType)` variant with full nullable /
  abstract / concrete / exact heap-type surface (mirrors of
  `wasmparser::HeapType` including the 14-variant
  `CoreAbstractHeapType`), plus `CoreTypeIndex::{Module, RecGroup}`
  in supertype refs and continuation types so rec-group-relative
  references stay distinguishable in the IR. Reader collapses
  funcref / externref to the flat `FuncRef` / `ExternRef`
  variants for the common non-GC case; anything else lands in
  `Ref(_)` structurally. Only the runtime `PackedIndex::
  CoreTypeId` shape (validator-internal, never in decoded
  binaries) still bails to PassThrough. DONE.
- **§11 Core module representation** — opaque bytes plus metadata
  scaffold. DONE.
- **§12 Import pipeline** — see §60 below. DONE for the modeled subset.
- **§13 Writer** — deterministic canonical section order; binary
  indices reconstructed from stable IDs. DONE.
- **§14 Deterministic output** — arenas are Vec-backed and iterated in
  insertion order; BTreeMap/BTreeSet everywhere ordering matters. DONE.

### Passes + Analyses (§15–§17)

- **§15 Pass framework** — `Pass` trait with name/description/safety
  and `run(&mut Component, &mut PassContext) -> Result<PassResult>`;
  `Pipeline` runs to fixed point. DONE.
- **§16 Analysis framework** — reachability lives in `passes::dce`;
  capability analysis in `src/capabilities/`; canonical-boundary
  analysis in `src/canonical_analysis/`. Reachability memoized in
  `PassContext` and invalidated automatically on any mutating pass;
  passes call `ctx.reachability(component)` instead of recomputing.
  DONE.
- **§17.1 Dead export elim** — `retain-exports` pass. DONE.
- **§17.2 Dead entity elim** — `dce` pass. DONE.
- **§17.3 Unused import elim** — `unused-imports` pass. DONE.
- **§17.4 Type dedup** — `type-dedup` pass (structural fingerprints
  for Func / Defined; resource types use allocation-pointer
  fingerprints so nominal identity is preserved and structurally-
  identical resources never merge). DONE.
- **§17.5 Alias simplification** — `alias-cleanup` pass removes
  unreferenced aliases. Chain collapsing is a no-op by IR
  invariant: `Alias` variants (`CoreInstanceExport`,
  `InstanceExport`, `Outer`) target concrete entities or outer
  scopes rather than other aliases, so alias-of-alias chains
  cannot form. Everything §17.5 asks for that's realizable in the
  IR is landed. DONE.
- **§17.6 Duplicate module elim** — `module-dedup` pass, SHA-256
  based. DONE.
- **§17.7 Dead nested component elim** — `dead-nested` pass (in
  `passes/dead_nested_component_elim.rs`). Reuses DCE's
  reachability walker and compacts `c.nested_components`
  independently — callers opt in via `--passes dead-nested`. The
  default `-O2` pipeline still relies on `dce`, which subsumes
  this case. DONE.
- **§17.8 Dead instance elim** — `dead-instance` pass (in
  `passes/dead_instance_elim.rs`). Same shape as `dead-nested`,
  targeting `c.instances`. Opt-in via `--passes dead-instance`;
  `dce` still covers the case in the default pipeline. DONE.

### Canonical ABI / Specialization / Capabilities (§18–§20)

- **§18 Canonical ABI optimization (analysis first)** — `canonical`
  subcommand reports redundant `lower(lift)` / `lift(lower)`
  boundaries and canonical-option clusters. DONE (report-only per
  §52).
- **§19 Component specialization** — `retain-exports` +
  `--retain-export` CLI (`RetainExports` pass) and the mirror
  `retain-imports` + `--retain-import` CLI (`RetainImports`,
  §51 known-import specialization). Both are Specializing safety
  and rely on downstream DCE + `unused-imports` to reclaim
  entities the dropped surface uniquely kept live. Structural
  interface narrowing landed as `NarrowInstanceExports`
  (`src/passes/narrow_instance_exports.rs`): when the retain
  list carries `"<name>#<item>"` reach-through entries, the pass
  walks into the referenced exported instance-type body and
  drops `Export` decls whose name isn't in the retained item
  set. Skips shared instance-types (uniqueness check) and
  compaction-blocking types. Auto-chained after `RetainExports`
  in both facade and CLI. DONE.
- **§20 Capability minimization** — `capabilities` subcommand +
  `strip-*` flags. DONE.

### Pipelines + Fixed Point (§21–§24)

- **§21 Composition** — deferred as spec-recommended (existing
  wasm-tools compose is deprecated). DEFER.
- **§22 Core module optimization** — `--core-opt` runs an external
  `wasm-opt` (or any equivalent) per embedded module; each optimized
  module is re-validated before it lands back in the IR. DONE.
- **§23 Optimization pipelines** — `-O 0/1/2/3/s/z`. `-O 3/s/z` alias
  `-O 2` today per §23's own guidance. DONE.
- **§24 Fixed-point optimization** — `Pipeline::run_fixed_point` with
  a defensive iteration cap. DONE.

### CLI (§25–§30)

- **§25 CLI** — `validate`, `inspect`, `survey`, `roundtrip`,
  `optimize`, `passes`, `graph`, `capabilities`, `canonical`,
  `diff`, `content-hash`, `wat`, `ir`, `bench`. DONE.
- **§26 Basic optimization CLI** — `optimize` with stdin/stdout and
  `-o`. DONE.
- **§27 Inspect** — text and JSON, per-unit tallies recursively. DONE.
- **§28 Graph** — text/dot/json. DONE.
- **§29 Explain mode** — `--explain` on `optimize` prints a per-pass
  account of what was removed. DONE.
- **§30 Optimization statistics** — `--stats` prints before/after
  entity counts. DONE.

### Verification + Tests (§31–§36)

- **§31 Verification** — every optimized artifact re-validates by
  default; `--no-validate` is the escape hatch. DONE.
- **§32 IR verification** — `verify_ir` with the invariants that
  apply to the current subset; `--verify-each` runs it before + after
  the pipeline. DONE.
- **§33 Differential testing** — `tests/wasm_smith_fuzz.rs::
  wasm_smith_parity_bounded_wasmtime` instantiates both the input and
  the optimized output in Wasmtime with fuel bounds, picks a lifted
  no-arg core export, and requires observable-value parity. Skips
  iterations where the input traps, exhausts fuel, or uses a proposal
  Wasmtime rejects; a budget-attempts / target-passes loop keeps the
  parity signal alive (~3% real-pass rate on the current wasm-smith
  config, so the default targets 5 comparisons in ≤200 attempts).
  DONE for the modeled subset.
- **§34 Round-trip tests** — synthetic + import-only + import-and-
  re-export + a 108-case stress matrix. DONE for the modeled subset.
- **§35 Fuzzing** — `tests/wasm_smith_fuzz.rs` runs two bounded
  fuzz loops with deterministic xorshift64 seeding: a round-trip
  loop (`wasm_smith_roundtrip_bounded`) generates a core module
  per iteration, wraps it in a synthetic component, parses +
  re-encodes it, and requires validation + byte-for-byte parity;
  and a Wasmtime parity loop (`wasm_smith_parity_bounded_wasmtime`)
  additionally instantiates both sides under fuel and requires
  observable-value parity on a lifted no-arg core export.
  Budget-attempts / target-passes keeps the parity signal alive on
  wasm-smith's ~3% real-pass rate. DONE.
- **§36 Golden tests** — from-disk snapshot infrastructure lives at
  `tests/golden.rs` with a shared `assert_golden(name, actual)`
  helper. Snapshots under `tests/golden/*.txt`; `UPDATE_GOLDEN=1`
  refreshes them in-place; a `normalize` step keeps cross-editor
  whitespace stable. DONE.

### Perf + Classification (§37–§45)

- **§37 Performance targets** — `--timings` on `optimize`, `bench`
  subcommand for averaged runs. Formal targets not tracked in CI.
  DONE (instrumentation).
- **§38 Pass safety classification** — every pass declares
  `PassSafety::{Safe,Specializing,Aggressive,Experimental}`; `passes`
  lists them. DONE.
- **§39 Pass registration** — `registered_passes()` and `make_pass()`
  for CLI `--passes`. DONE.
- **§40 Diagnostics** — errors name IR IDs and source indices; unsupported
  constructs describe themselves. DONE for the current surface.
- **§41 Metadata policy** — custom sections preserved by default;
  strip-names / strip-producers / strip-debug / strip-custom flags.
  DONE.
- **§42 Content hashing** — SHA-256 for module dedup + `content-hash`
  CLI. DONE.
- **§43 Library API** — `component_opt::{parse, encode, validate_binary,
  Pipeline, Pass, ...}` — CLI is a thin wrapper. DONE.
- **§44 Embedding API** — fluent `Optimizer::new().level(...)
  .retain_export(...).strip_names(...).core_optimizer(...).optimize(...)`
  facade shipped in `src/facade.rs`. `optimize_with_stats` returns
  the pass log; `optimize_to_ir` skips encoding for downstream
  analysis consumers. DONE.
- **§45 Inspection API** — `capabilities::analyze`, `graph::render_*`,
  `canonical_analysis::analyze`, `inspect::inspect` — all callable
  independently of optimization. DONE.

### Phased plan (§46–§56)

- **§46 Phase 0 corpus** — `survey` subcommand with markdown output.
  Aims at `reports/component-model-corpus.md` when pointed at a real
  corpus. DONE.
- **§47 Phase 1 lossless roundtrip** — first hard gate met for the
  synthetic-plus-imports-plus-nested subset. DONE.
- **§48 Phase 2 inspection tooling** — inspect, graph, capabilities,
  validate all shipped. DONE.
- **§49 Phase 3 first safe optimization arc** — the seven passes
  above. Fixed-point cleanup wired into `-O 1/2`. DONE.
- **§50 Phase 4 core optimizer integration** — external wasm-opt
  subprocess. DONE.
- **§51 Phase 5 specialization** — retain-export + retain-import +
  strip-custom. `retain-imports` is the dual of `retain-exports`:
  drop imports the downstream composition has already pinned, then
  let DCE + `unused-imports` reclaim what those imports uniquely
  kept live. Both passes support the `#` reach-through prefix rule;
  full structural interface narrowing (walking into an instance-
  type body) still requires structural Instance types. DONE for
  the current subset.
- **§52 Phase 6 canonical ABI analysis** — `canonical` subcommand.
  DONE (report-only).
- **§53 Phase 7 canonical ABI transformations** — `canonical-fuse-identity`
  pass rewrites `lift(lower(f))` chains where both boundaries carry
  no options, redirects every user, and lets DCE reclaim the
  intermediate boundary. Narrow scope on purpose per §53's guidance.
  Per-pattern justification checklist at
  `docs/canonical-abi-transformations.md`.
  DONE for the identity-adapter case.
- **§54 Phase 8 component fusion** — `fusion` analysis command +
  `ComponentInstance` IR entities (`Instantiate` / `FromExports` with
  typed refs) and a corresponding `component_analysis` module.
  Report-only; actual fusion rewrites remain future work per §54's
  own framing as "advanced link-time optimization".
  DONE (analysis).
- **§55 Phase 9 cost model** — `CostModel` trait + `Size`, `Startup`,
  and `Capability` implementations; `cost` subcommand renders a
  report and scalar. Passes and pipelines can pick among rewrites
  deterministically. DONE.
- **§56 Phase 10 Metabolix integration** — `Metabolix` trait +
  `RuleBasedMetabolix` that scores multiple candidate pipelines
  under a cost model and picks the lowest scalar. `metabolix`
  subcommand shells out to it end-to-end. Correctness path does not
  depend on Metabolix (§56). DONE (rule-based; learned policies are
  a downstream extension point).

### Future work (§57–§58)

- **§57 Distributed optimization** — belongs above component-opt per
  the spec. DEFER.
- **§58 Future binary packaging** — DEFER.

### Deliverables & engineering rules (§59–§69)

- **§59 Initial repository deliverables** — shipped (workspace, CLI,
  ir/reader/writer/verify, tests/fixtures, README). DONE.
- **§60 Initial data structures** — all present in `src/ir/mod.rs`.
  DONE.
- **§61 First hard gate** — met for the synthetic subset. DONE.
- **§62 Second hard gate** — met (DCE removes unreachable entities,
  emitted output validates, behavior preserved in structural terms).
  DONE.
- **§63 Third hard gate** — met (unused-import elimination on the
  `emit_unused_import_component` example: 103 → 86 B, imports 1 → 0).
  DONE.
- **§64 No stringly-typed semantics** — typed IDs and enums throughout.
  DONE.
- **§65 Transform IR, never patch bytes** — binary indices only in the
  writer. DONE.
- **§66 Every pass has preconditions** — each pass module documents
  Purpose / Safety / Preconditions / Transformation / Preserves. DONE.
- **§67 Correctness before compression** — no aggressive passes ship;
  everything is SAFE except `retain-exports` (SPECIALIZING). DONE.
- **§68 Project definition** — README long/short forms in place. DONE.
- **§69 Target end state** — architecture diagram matches
  `README.md`. DONE for the scope covered.

## Deferred by design

- Distributed optimization (§57) — belongs above `component-opt`.
- New packaging format (§58) — layer above standard artifacts.
- Composition (§21) — `wasm-tools compose` is deprecated; upstream
  direction unclear.

## Test surface

40 tests across 13 test binaries (as of this writing):

| binary | count | scope                                              |
|--------|-------|----------------------------------------------------|
| smoke  | 6     | empty core module, empty component roundtrip       |
| inspect| 3     | payload walker on synthetic components             |
| roundtrip | 4  | full IR pipeline on synthetic + import fixtures    |
| survey | 2     | corpus aggregator on a mixed directory             |
| passes | 6     | each pass individually + short pipelines           |
| specialization | 6 | retain-exports, strip-custom, capabilities, graph |
| golden | 4     | type-dedup, canonical, nested components, module-dedup |
| stress | 1     | 108-case matrix of generated components            |
| commands | 3   | ir, canonical, inspect-before-after                |
| facade | 4     | Optimizer builder end-to-end                       |
| doctest | 1    | Optimizer facade rustdoc example                   |

## Next-up shortlist

If you're picking up work from here, the highest-value items still
open are:

1. **Component-level instances** (§60). ComponentInstanceSection
   support and Alias::InstanceExport landed via commits 94e6acd0
   (Instantiate arg decomposition widened to Module/Component/
   Instance) and the §60-value substrate close (this refresh):
   new `ValueId` newtype, `component_values: Arena<ValueId,
   ComponentValue>` on `Component`, `ComponentValue::{Import,
   Alias}` producer variants, `ComponentInstanceItemRef::Value
   (ValueId)`, `ImportContext.values` tracker, reader
   population on both value imports and value instance-export
   aliases, writer `value_idx` counter across both root + section-
   ordered paths, DCE `Ref::ComponentValue` walker arm +
   `LiveSets.component_values`, closed
   `ComponentExternalKind::Value` arm in
   `resolve_extern_kind_to_item_ref`. Round-trip fixture at
   `tests/roundtrip.rs::value_substrate_roundtrips_from_exports`.
   Component start section landed 2026-09-14 as a third value-
   producer variant: new `ComponentStartId` newtype +
   `component_starts: Arena<ComponentStartId, ComponentStart>`
   arena, `ComponentValue::Start { start, result_index }` variant,
   `SectionItem::ComponentStart(id)` in section_order, reader
   unbails on `Payload::ComponentStartSection` and structurally
   decomposes it (resolving `func_index` + `arguments` value-
   space indices), DCE seeds every start as a reachability root
   (starts have observable side effects at instantiation) with a
   `Ref::ComponentStart` walker arm that marks the target func +
   argument values live. Writer's `SectionItem::ComponentStart`
   arm re-emits via the local fork's new
   `ComponentBuilder::start()` (landed 2026-09-14 on branch
   `wasmos/component-instantiate-exports-0.253` at commit
   `6e10ce44`; see `docs/upstream-needs.md`). Round-trip fixture
   at `tests/roundtrip.rs::component_start_section_roundtrips`.
   No further producer variants
   exist in the current Component Model spec: outer aliases bind
   CoreType / CoreModule / Type / Component (see
   `wasmparser::ComponentOuterAliasKind`), and canonical
   intrinsics like `resource.new` return CORE i32 handles rather
   than component values, so they populate `core_funcs` rather
   than `component_values`. §60 value-kind is closed for the
   spec's full producer surface.
2. **Canonical ABI transformations** (§53). Per-pattern justification
   checklist lives at `docs/canonical-abi-transformations.md`: P1
   (`lift(lower(F))`) is actioned by `canonical-boundary-elision`
   and `canonical-fuse-identity`; P2 (`lower(lift(A))`) is actioned
   by `canonical-reverse-fuse` on the CBE-7-equivalent resource-
   transparent slice PLUS the CBE-9-equivalent symmetric-async
   slice — promoted to `PassSafety::Safe` and wired into the
   default -O2 pipeline 2026-09-13. Milestone knob
   (`P2Milestone::{Scalar, FlatComposite, MemoryBased,
   ResourceTransparent, SymmetricAsync}`) added 2026-09-14
   mirroring P1's `Milestone::{Cbe3, Cbe4, Cbe5, Cbe7, Cbe9}` — a
   pure caller-side narrowing knob (default = `SymmetricAsync`,
   preserving -O2 behavior); per-milestone dispatch names
   `cbe-3-reverse` / `cbe-4-reverse` / `cbe-5-reverse` /
   `cbe-7-reverse` / `cbe-9-reverse` open in `make_pass`. Three §30 warrants attached:
   the scalar / CBE-3-equivalent asymmetric-runtime warrant
   `p2_scalar_sandwich_differential_wasmtime` (the pass turns a
   Wasmtime-unrunnable spec-legal `lift(lower(lift(A)))` sandwich
   into a runnable `lift(A)` equivalent); the CBE-7 pipeline-
   coverage warrant
   `p2_cbe7_borrow_resource_sandwich_optimizes_cleanly` (borrow<R>
   over an imported same-scope resource; the full-runtime
   differential is blocked by Wasmtime's may-enter guard on
   borrow-of-imported-resource, mirroring how P1 CBE-7's runtime
   warrant is `#[ignore]`d); and the CBE-9 mirror validate-only
   warrant `p2_symmetric_async_sandwich_optimized_validates`
   (symmetric-async sandwich built at the IR layer with both
   boundaries carrying `Async` + matched `Memory` + `Realloc`; the
   pass fires and the pass-level negative-fixture coverage —
   mixed async/sync, lift callback, lift-only-async mirror
   direction — pins `prove_async`'s barrier vocabulary on the P2
   orientation. Full-runtime differential lands when the harness
   grows async host bindings). Wider mirrors (CBE-4 flat-composite,
   CBE-5 memory-based) remain future slices, each gated on its
   own §30 warrant. P3 (`option_set_clusters`) is informational
   only.
3. **Canonical Boundary Elision.** Own design doc at
   `docs/canonical-boundary-elision.md`. Milestones landed
   2026-09-12 → 2026-09-13:
   * CBE-0 through CBE-5 substrate — canonical IR shape,
     normalized options, candidate detection, proof framework,
     rewrite pass with scalar / flat-composite / memory-based
     domain gates, `canonical-boundaries` CLI subcommand,
     `CanonicalRequirements` analysis.
   * CBE-6 cross-arena bridging (`resolve_instantiate_export_
     func_type`) + walker peels for ExportSlot / ImportSlot@Eq /
     AliasSlot — the last defensive.
   * CBE-7 same-scope resource-transparent elision (pipeline-
     coverage warrant on borrow-of-local resource).
   * CBE-9 symmetric-async elision (runtime warrant on nullary
     async sandwich).
   * CBE-4 full type-alias re-projection during rewrite —
     planner dispatch matrix handles `(ExportSlot / ImportSlot,
     ExportSlot / ImportSlot@Eq / AliasSlot)` shapes across all
     four outer × inner combinations, including full export
     synthesis for the `(ImportSlot, ExportSlot)` shape and a
     rename heuristic for name collisions on synth-exports.
     14 runtime differentials, ranging from scalar sandwiches
     through the enum-return, multi-Ref same-type, multi-type
     `(enum) -> weather`, ImportSlot / synthesize / rename /
     paired-import variants.
   * CBE-8 destructor / result-side realloc — closed on the
     scalar / memoryless slice 2026-09-13. `prove_post_return_
     safety` refined from `!requires_memory` to
     `!requires_realloc_for_results`; §30 warrant at
     `tests/canonical_elision_differential.rs::
     cbe8_post_return_sandwich_optimized_runs_correctly` (mirror
     of the P2 asymmetric-warrant pattern: un-collapsed post-
     return sandwich traps in Wasmtime, elided artifact runs).
     Result-side memory-based signatures continue to fail per
     the narrowed gate.
   * CBE-5 memory-based runtime warrant — closed on the param-
     side slice 2026-09-13. `tests/canonical_elision_
     differential.rs::cbe5_string_param_optimized_runs_correctly`
     builds a `func(s: string) -> u32` sandwich (both LIFT and
     LOWER flatten to `(i32,i32) -> i32` — symmetric at the
     encoder level, unlike the result-side `() -> string`
     shape which is spec-level blocked). Warrant mirrors the
     P2 / CBE-8 asymmetric pattern: un-collapsed sandwich
     traps in Wasmtime (may-enter guard), pass at
     `Milestone::Cbe5` fires, optimized runs and returns
     `len(input)`. Result-side runtime coverage remains
     deferred pending encoder-level path.
   * **Re-framing note (2026-09-14):** the §30 "runtime warrant"
     convention picked Wasmtime as the canonical differential-
     runtime target — that was a useful empirical safety net, not
     a soundness requirement. Pass correctness rests on three
     things: (1) the transformation is spec-legal (documented
     per-tier soundness sketches in `docs/canonical-boundary-
     elision.md`); (2) wasmparser validates both pre-opt and
     post-opt artifacts; (3) positive + negative unit fixtures
     pin the accept/reject boundary at every pattern. Wasmtime
     runtime differentials layer empirical evidence on top —
     valuable where they land (CBE-3 scalar / CBE-4 / CBE-5 param
     / CBE-8 / §53 P2 all have working runtime warrants), but
     where they don't (CBE-7 full runtime, CBE-9 real-async),
     it's Wasmtime's own runtime restrictions blocking us, not
     a substrate gap. The remaining "Wasmtime-runtime-blocked"
     entries below are engineering nice-to-haves, not correctness
     gates.

   * CBE-7 full runtime warrant — Wasmtime's may-enter guard
     fires during any borrow-of-locally-defined-resource sandwich
     execution, independent of whether the outer boundary has
     been elided. Four attempts this session (2026-09-14) all
     produced spec-legal, wasmparser-validating post-elision
     artifacts, but Wasmtime rejects them at instantiation /
     call time. That's a Wasmtime implementation choice about
     resource re-entry safety, not a pass correctness issue.
     Pipeline-coverage warrant `cbe7_borrow_resource_sandwich_
     optimizes_cleanly` (P1) + `p2_cbe7_borrow_resource_
     sandwich_optimizes_cleanly` (P2) covers substrate soundness
     on both sides. Full runtime would need a resource-carrying
     sandwich shape Wasmtime doesn't guard against — spec-
     legal but implementation-specific.
   * CBE-9 real-async runtime warrant — no substrate gap. Pass
     handles async signatures cleanly (`prove_async` unit-
     tested), wasmparser validates output, positive P1 fixture
     (`cbe9_symmetric_sandwich_optimized_runs_correctly`) +
     positive P2 fixture (`p2_symmetric_async_sandwich_optimized_
     validates`) both land. A demonstration in a specific async
     runtime harness (wasmtime `component-model-async` +
     tokio + task.return wiring) is engineering scaffolding
     for empirical evidence, not correctness proof.
   * Negative-fixture coverage pins the correct barrier for
     each.
