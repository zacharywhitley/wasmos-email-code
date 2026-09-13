# Deferred follow-ons

Optimization ideas that were considered and intentionally not
built, with the reason. Update this doc when the reasoning
changes — anything here is fair game to revisit.

## Cross-nested type promotion

**Idea.** For instance / component types that appear
structurally-identical in two or more of a component's nested
subcomponents but not in the outer scope, hoist a single copy
into the outer and rewrite each nested to reference it via an
outer alias — same mechanism `CrossComponentDedup` uses today
for hoisting nested-to-outer matches.

**Why it's not built.**

- The nested's instance-type body bytes carry
  `alias outer 1 <index>` refs whose targets are the *nested's*
  outer scope (i.e. the containing component). Copying the
  body into the containing component and interpreting its
  `count=1` at that new depth would resolve to *its* outer
  scope, one level too high — a scope that may not exist.
- Making the paste correct requires byte-level surgery on the
  copied body: decrement each outer-alias `count` by one AND
  rewrite each `index` to resolve to the outer's type-space
  slot for the same target. This is straightforward for
  self-contained bodies (no outer-alias decls) but those cases
  are already covered — an outer that has the same type gets
  matched by today's `CrossComponentDedup`.
- Empirical check on wasmos/dist + tests/e2e-fixtures
  (2026-09-12, survey binary in scratchpad): 137
  nested-only-plus-≥2-hits byte-fingerprints across the
  corpus, of which 37 pass a shallow self-contained heuristic
  (no top-level `alias outer` in the InstanceTypeDeclaration
  list). The largest contributor
  (`composed_stdfs_over_zerofs.wasm`) has 13 shallow-hoistable
  candidates; four other composed_* artifacts contribute
  2–7 each. The byte-hash comparison is lexical, not
  structural — the true hoistable set (a subset of what
  survives structural equivalence) is at most that size.
  Assuming each hoisted body averages ~60 bytes across two
  dup copies, corpus-wide savings are on the KB scale —
  consistent with the "few KB per artifact" estimate for the
  sibling body-decomposition item. That's 0.02–0.05% of the
  −9.59 MB / 13.5% that `-O 2 --core-opt` already achieves,
  so the delta doesn't justify the byte-level surgery risk on
  today's corpus.
- Risk profile: byte-level wasm rewrites that must produce a
  spec-legal binary. High risk of producing structurally-
  valid-but-semantically-wrong output (see the
  `wasmparser`-accepts-but-wrong pattern documented in
  `docs/invariants.md` §10).

**Prerequisite for landing.** Either (a) a corpus artifact
where the size delta would justify the byte-level rewrite
work, or (b) full structural instance-body decomposition
(below) which sidesteps the need for byte surgery entirely.

## Full structural InstanceType body decomposition — done 2026-09-12

**Idea.** Remove `InstanceType::body: Vec<u8>` and have the
writer build a `wasm_encoder::InstanceType` directly from
IR-level decls. Symmetric change for `NestedComponentType`.
Both fields removed 2026-09-12 after the writer-stats
corpus sweep confirmed the raw-body fallback was
unreachable.

**Why it's partly-done.** The `decls` field is populated,
`body_hash` values on inner Type / CoreType decls are real
(FNV-1a over wasmparser's Debug output), and fingerprinting
works. As of 2026-09-12 the reader stashes each
`InstanceDecl::{CoreType,Type}` (and matching
`ComponentTypeDecl` variants) with a `raw: Vec<u8>` byte
range from the containing body, and as of the same date the
writer flip landed too: `try_emit_instance_type_from_decls`
and `try_emit_component_type_from_decls` walk `decls`,
drive `wasm_encoder::InstanceType` / `ComponentType`
decl-by-decl, and re-encode `CoreType` / `Type` sub-decls
by feeding the captured `raw` through
`RoundtripReencoder::parse_component_{core,}_type`. Other
decl variants (OuterAlias / InstanceExportAlias / Export /
Import) emit structurally from their fields.
`body: Vec<u8>` was removed 2026-09-12 after the corpus
sweep (`writer_stats_corpus_survey`) confirmed the raw-body
fallback was unreachable across 25 wasm files (fixtures +
wasmos/dist + cognition/dist): 398 instance-structural emits
with 0 raw fallbacks. The writer now takes the structural
per-decl path as its only path; structural error propagates
as an explicit failure rather than a silent byte-copy. Test
`instance_type_structural_writer_uses_decls_only` remains as
a decl-driven roundtrip pin.

**Outer-alias tracking landed 2026-09-12** as the next
substrate slice on this axis. `InstanceType` and
`NestedComponentType` gained a
`has_outer_alias_refs: bool` field that the reader
populates by recursively walking every wasmparser
`ComponentType` / `InstanceTypeDeclaration` /
`ComponentTypeDeclaration` variant looking for
`Alias::Outer` decls. `type_dedup`'s opaque guard refined
from "any Instance/Component type blocks dedup" to "only
Instance/Component types whose body carries at least one
outer alias block dedup". Real-world artifacts that use
Instance types WITHOUT outer aliases (self-contained
interfaces) can now participate in dedup.

**Structural inner-type substrate landed 2026-09-12** in
three progressive slices:

- Slice 1 (initial): `InstanceDecl::Type` and
  `ComponentTypeDecl::Type` gained an optional
  `inner: Option<Box<InnerComponentType>>` field
  (serde-defaults to `None`). The reader's
  `try_decompose_inner_component_type` populates
  `Resource` structurally (dtor refs live in the outer's
  core-func space, so they're ref-safe). `Func` /
  `Defined` / `Instance` / `Component` variants land as
  `RecursiveOpaque`.

- Slice 2 (pure-primitive): `Func` / `Defined` inner
  variants populate structurally when the inner shape has
  NO typed refs (only primitives). Predicate helpers
  `val_type_has_typed_ref`, `func_type_has_typed_refs`,
  `defined_type_has_typed_refs` gate the safe path;
  fast-path `translate_primitive_val_type` handles the
  translation.

- Slice 3 (local-type-map): `Func` / `Defined` with typed
  refs now populate structurally when EVERY ref resolves
  through the enclosing body's local-type map to an outer
  IR ComponentTypeId. `build_instance_local_type_map` and
  `build_component_local_type_map` walk each body's decl
  stream and record, per local component-type-space slot,
  the outer IR ID (for `alias outer 1 <N>`) or `None`
  (locally-defined types, cross-scope aliases we can't
  route). New inner translators
  `translate_inner_val_type` and
  `translate_inner_defined_type` resolve refs through the
  map. When any ref hits `None`, the decl falls back to
  `RecursiveOpaque`.

**Writer flip for `Func` / `Defined` inner types — landed
2026-09-13** (`try_emit_inner_func_structural` /
`try_emit_inner_defined_structural` in `writer/mod.rs`).
Both take an `outer_ir_to_local: &HashMap<ComponentTypeId, u32>`
built as the writer walks the enclosing body's outer-alias
decls in order, tracking the local component-type-space
counter. Each inner ref (via `translate_ir_val_to_local`)
maps `Ref(outer_id)` → local binary slot when the outer id is
in the map, `LocalRef(n)` → same-position sibling. When either
translation fails the caller falls back to the previously-
captured `raw` bytes (defensive; the corpus survey shows the
fallback is unreachable today).

The earlier "requires translating IR ComponentTypeIds BACK
into local binary indices" note in the substrate-planning
history above is superseded by this flip.

**Consumers of the `InnerComponentType` substrate landed
2026-09-12** — the substrate has four real users:

- `passes/type_dedup.rs::fingerprint_instance_decls` prefers
  the structural `inner` fingerprint (via a new
  `fingerprint_inner_defined` walker) when present, falling
  back to `body_hash` for `RecursiveOpaque` / `None`. More
  precise cross-wasmparser-version fingerprints; kind tags
  (Func / Defined / Resource) prevent accidental collisions.

- `passes/type_dedup_by_alias.rs` mirrors the same
  fingerprint refinement.

- `verify_ir` walks `InstanceDecl::Type::inner` and
  `ComponentTypeDecl::Type::inner` payloads, catching stale
  ComponentTypeId refs at verify time rather than at emit
  time. Test: `ir_verify_catches_stale_inner_component_type_ref`.

- `ir/pretty.rs` reports per-InstanceType and
  per-NestedComponentType inner-decomposition coverage
  (`inner=[decomposed=N, opaque=M, unset=K]; outer_alias_refs=…`)
  in the `wasmos-component-opt ir <file>` output — developer
  diagnostic for reasoning about which optimizations apply.

**Writer flip landed for Resource inner types**
(`try_emit_instance_type_from_decls`) — inner Resource
decls emit via `wasm_encoder::ComponentTypeEncoder::resource`
directly rather than round-tripping `raw` bytes. Note:
`InnerComponentType::Resource` is unreachable from valid
input because wasmparser rejects `type (resource …)` inside
instance-type bodies — the flip is defensive infrastructure
for synthetic IR mutations; see the comment near
`ir_verify_catches_stale_inner_component_type_ref` in
`tests/roundtrip.rs`.

**Writer-stats diagnostic landed.**
The writer now records structural-vs-raw-fallback events for
Instance-type and NestedComponent-type emits in a thread-local
counter. Public API: `wasmos_component_opt::{WriterStats,
reset_writer_stats, writer_stats, take_writer_stats}`. Test
`writer_stats_records_structural_emit_of_instance_type` pins
the counter behavior on a synthetic Instance type; the ignored
`writer_stats_corpus_survey` (run with `--ignored --nocapture`)
walks `tests/e2e-fixtures/*.wasm` and reports per-fixture and
total counts. Baseline on the 8-fixture corpus (2026-09-12):
133 instance-structural emits, 0 raw fallbacks; 0 nested-
component-structural emits (the corpus doesn't stress that
side). So the `body: Vec<u8>` safety fallback is unreachable
on today's corpus — a candidate for removal once we've swept
downstream artifacts too.

**Multi-scope outer aliases landed.**
`build_instance_local_type_map` /
`build_component_local_type_map` now take an
`enclosing_maps: &[&LocalTypeMap]` scope-stack parameter
(outermost → immediate-enclosing; empty at top level).
`resolve_outer_alias_type` walks the stack: `count == C`
picks `enclosing_maps[len - C]` for `C <= depth`, and
`count == depth + 1` reaches the outer component's
`ctx.component_types`. `try_decompose_inner_component_type`
threads the stack through and pushes the current body's
local_map onto it when recursing into nested Instance /
Component bodies. Fixed a latent bug: pre-slice, nested
bodies incorrectly resolved `count == 1` against the
outermost component's arena regardless of nesting depth,
producing wrong outer_ids for `Some(...)` slots. Regression
pin: `nested_instance_inner_resolves_alias_outer_count_2`
builds a doubly-nested `alias outer 2 0` case and asserts
the inner `Borrow` resolves to a real outer arena
ComponentTypeId (plus sibling refs still land as
`LocalRef`).

**Nested Instance / Component sub-variants landed.**
`InnerComponentType` gained two more variants:
`Instance(Box<InstanceType>)` and
`Component(Box<NestedComponentType>)`. When a Type decl inside
an outer InstanceType / NestedComponentType body contains a
`type $x = (instance …)` or `type $x = (component …)`, the
reader now recursively materializes the nested body via
`build_nested_instance_type_from_wp_decls` /
`build_nested_component_type_from_wp_decls` — full decl
stream, exports, imports (Component only), and
`has_outer_alias_refs` — instead of collapsing to
`RecursiveOpaque`. The nested body is inspection substrate:
per-decl `raw` and top-level `body` are left empty; the
enclosing decl's `raw` remains the emission source through
the writer's existing `_ => {}` fall-through. Verify recurses
into the nested decl stream. Fingerprints tag Instance/Component
inner decls with `decls={N}:oar={0,1}:{body_hash}` plus (for
Component) `imports={M}` so nested-shape differences don't
collide with body_hash-only opaque tiers.

**`LocalRef` `ComponentValType` variant landed.**
`ComponentValType` grew a third variant, `LocalRef(u32)`, that
represents "refer to sibling decl at position N of this body's
local component-type space". The reader emits it in place of
the old `None` bail-out inside `translate_inner_val_type` when
a slot maps to `None` (locally-defined types, or refs we can't
route through the outer arena). The writer's
`translate_ir_val_to_local` re-emits at the same binary slot,
so decl-stream 1:1 alignment carries the reference across the
roundtrip. Outer arena walkers (`translate_val_type`,
`translate_val_type_via_map`, canonical `walk_val`) treat
LocalRef as `unreachable!()` — by construction it appears only
inside `InnerComponentType::{Func,Defined}` payloads.
`ir/pretty.rs` renders it as `local<N>`; fingerprint helpers
in `type_dedup` / `type_dedup_by_alias` hash it as
position-stable `local{N}` / `l:{N}` tags. Test:
`instance_type_inner_func_resolves_borrow_through_local_type_map`
now asserts the sibling-ref path structurally (borrow at slot
1, func param → `LocalRef(1)`) with a full encode-parse-encode
roundtrip.

**Writer flip landed symmetrically for `NestedComponentType`
Func/Defined inner decls** (`try_emit_component_type_from_decls`).
The Instance-side and Component-side structural writers now
share the same `try_emit_inner_func_structural` /
`try_emit_inner_defined_structural` helpers, which take a
`wasm_encoder::ComponentTypeEncoder<'_>` instead of a
particular container type. Each side builds its own
`outer_ir_to_local` map by walking `alias outer 1 <bin>`
decls at emit time and inverts the outer's
`component_type_idx` — Func/Defined ComponentTypeId refs
that route through the map emit structurally; any that
don't fall back to the captured `raw` bytes on that decl,
and structural error on the whole body falls back to raw
body reencoding.

**Regression pins added 2026-09-12** covering the new paths:
- `type_dedup_merges_instance_types_without_outer_alias_refs`
  (passes.rs): same-scope Instance-type dedup via the
  main `TypeDeduplication` pass on the refined guard.
- `instance_type_inner_func_resolves_borrow_through_local_type_map`
  (roundtrip.rs): end-to-end proof of the local-type-map
  resolving `borrow<T>` through an outer alias.
- `instance_type_decls_populate_inner_component_type`
  (roundtrip.rs): pure-primitive Func inner decomposes
  structurally.

**What still blocks type-dedup / cross-nested promotion.**
Compaction-safe support on Instance/Component types is now
gated by `has_outer_alias_refs` — DCE / AliasCleanup /
UnusedImports run on components whose Instance/Component
type bodies are self-contained (no `alias outer` decls
anywhere inside, walked recursively at reader time). Bodies
that DO carry outer-alias refs still block compaction because
their `raw` bytes contain outer-arena indices that would
shift under renumbering. Regression pin
`dce_runs_with_self_contained_instance_type_in_the_arena`
(passes.rs) proves DCE fires on a component whose only
Instance type is self-contained.

**Async-decorated Funcs landed 2026-09-12** —
`ComponentFuncType.async_: bool` (serde-defaults false) plus
reader/writer/canonical wiring: reader no longer bails on
`async` at the top-level Func nor drops async inner Funcs to
`RecursiveOpaque`; writer calls
`ComponentFuncTypeEncoder::async_(bool)` before params/result
at all three emit sites; `canonical::requirements::compute`
flags `uses_async_values = true` for async funcs so CBE's
existing `!uses_async_values` gate stays honored (CBE-9
positive elision still gated on the pass side). Regression pin
`async_component_func_type_roundtrips`; real-artifact impact:
`dist/adapter-wasm-cm.component.wasm` (previously blocked)
now parses + optimizes + validates.

**What's still not built** (updated 2026-09-12 after
multi-slice landing):

- CBE-9 positive elision — treats async as a whole
  subsystem (task lifecycle, callbacks, streams/futures,
  borrowing, concurrency). Substrate is present (`async_`
  reaches the proof rows via `uses_async_values`); the
  elision pass itself must model the async ABI.
- Non-Type-kind outer alias resolution. `resolved_type_id`
  covers Type-kind only; CoreType/CoreModule/Component
  aliases still block compaction on their bodies. Mirror
  slice — per-kind `resolved_*_id` fields — with bounded
  payoff on today's WIT-generated corpus.

**Deep outer-alias renumbering landed 2026-09-12.**
Nested `InnerComponentType::Instance` / `Component` variants
now emit structurally via `try_emit_inner_instance_structural`
/ `try_emit_inner_component_structural`, driven off
`build_encoded_instance_type` / `build_encoded_component_type`
extracted from the top-level writers. The Type sub-decl
dispatch in both structural writers picks the nested-body
helper when `inner` is `Instance/Component`. `blocks_compaction()`
recurses through those materialized inner bodies, and the
`OuterAlias` local-slot tracking in the writer no longer
requires `count == 1` when `resolved_type_id` is set — so
count > 1 (deep) aliases wire up too. DCE and type_dedup
remap the nested `resolved_type_id` back-refs recursively
via `remap_instance_type_ct` / `remap_instance_type_refs`.

Corpus payoff: 10 cognition dist artifacts (t5, clip, vit,
llama, whisper-mock, etc.) each shrink 30–34% at -O2
--core-opt where they previously round-tripped byte-identical
(the coarse gate blocked compaction on deep-alias bodies).
Example: `text-generation.t5.wasm` 139664 → 96735 (−30.7%).
Regression pin: existing
`nested_instance_inner_resolves_alias_outer_count_2` still
passes; wide-corpus roundtrip confirmed clean on every
non-pre-existing-fail artifact.

- Payoff on the remaining slices is bounded. Today's body-
  bytes round-trip is byte-identical on the whole corpus.
  The main win from full recursion would be enabling arena
  compaction under Instance/Component types when their
  inner refs can be renumbered — a few KB more per artifact
  vs. the -9.59 MB / 13.5% `-O 2 --core-opt` currently
  delivers.

**Prerequisite for landing.** A concrete corpus artifact whose
same-scope Instance dedup opportunities would justify the
refactor. wit-generated composed artifacts don't currently hit
this pattern — every WIT interface produces a structurally
distinct Instance type.

The 2026-09-12 survey (see cross-nested item above) is
consistent with this: the byte-level fingerprint counts
lexical dups across nesteds, not same-scope structural dups
inside the outer's type space. No outer table in the current
corpus has same-scope Instance-type dups.

## CrossComponentDedup post-encode validation gate

`CrossComponentDedup` hoists an inner Instance-type into an
outer alias inside each matching nested. The
`safe_for_cross_hoist` check screens the common resource-
carrying types, but resolution chains through ImportSlot /
ExportSlot / cross-scope AliasSlot are impossible to prove
safe from the IR alone — the outer-alias target can
transitively reference a resource not defined in the current
component, which wasmparser rejects with
`cannot alias outer type which transitively refers to
resources not defined in the current component` (§17.4).

Landed 2026-09-12: apply nested-body rewrites tentatively,
snapshot originals, encode the whole outer, run
`validate_binary` — on failure restore every original nested
body and return `PassResult::unchanged`. Note the validation
must be on the whole outer, NOT on the nested bytes in
isolation: a legitimate `alias outer 1 X` in a nested body is
invalid AS A TOP-LEVEL component (there's no enclosing scope)
but valid AS AN EMBEDDED component.

Corpus payoff: 11 artifacts that previously failed with the
§17.4 error now optimize + validate cleanly at
`-O 2 --core-opt`:
- composed_stdfs_over_zerofs 6.5 MB → 4.2 MB (−36.1%)
- composed_nested_cm_portable −24.7%, composed_nested_cm_u32 −24.1%
- whisper-ort 15 MB → 12.6 MB (−17.2%)
- composed_nested_cm{,_async} −17.9%
- piper.static-table 9.4 MB → 8 MB (−15.7%)
- encode-audio.ffmpeg 21.6 MB → 19 MB (−12.1%)
- ocr.tesseract 14.6 MB → 12.9 MB (−11.5%)
- text-generation.t5.composed{,.past-kv} ~−9.0%

## Cognition-side integration

Wiring `wasmos-component-opt optimize --level 2 --core-opt`
into the cognition build pipeline so shipped artifacts land
pre-optimized. Not wasmos work — belongs in cognition's
`Makefile` or dist-build script. Landed 2026-09-12 in
`cognition/scripts/compose.sh` +
`cognition/scripts/lib/component-opt.sh` (post-compose shrink
pass, opts in `--core-opt` when Binaryen's `wasm-opt` is on
PATH).

## Canonical Boundary Elision

A new pass — `lift(lower(F)) => F` — with its own proof
system, milestone plan, and CLI surface. Own design doc at
`docs/canonical-boundary-elision.md`. Not started; the ten
milestones there land the pass one semantic-domain category
at a time (scalar-only first; strings/lists/resources/async
each gated behind their own proofs).

## Upstream

- `wasm-encoder::ComponentBuilder::instantiate_exports` —
  filed as bytecodealliance/wasm-tools#2655, patched locally
  in the meantime. See `upstream-needs.md`.
