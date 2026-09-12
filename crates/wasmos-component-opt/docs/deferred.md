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

## Full structural InstanceType body decomposition

**Idea.** Remove `InstanceType::body: Vec<u8>` and have the
writer build a `wasm_encoder::InstanceType` directly from
IR-level decls. Symmetric change for `NestedComponentType`.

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
`body: Vec<u8>` still lives on the IR entries as a safety
fallback — if any decl fails structural re-emit, the writer
falls back to whole-body reencoding. Test coverage:
`tests/roundtrip.rs::instance_type_structural_writer_uses_decls_only`
wipes `body` explicitly and asserts the structural path
alone re-emits a valid component.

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

The writer keeps using `raw` bytes for emission today;
`inner` is inspection-only substrate. Fully flipping the
writer to structural inner-decl emission requires
translating IR ComponentTypeIds BACK into local binary
indices at emit time — a separate slice.

**What still blocks type-dedup / cross-nested promotion.**
Even with structural per-decl emission the writer can't
survive arena compaction on Instance/Component types
because inner `raw` bytes still contain nested references
(a Type decl's own inner body can carry `alias outer N X`
that would shift under compaction). Full compaction-safe
support needs recursive structural decomposition of every
inner ComponentType case, not just the outer wrapper.

**Why it's not fully built.**

- The writer would need to build
  `wasm_encoder::InstanceType` (and the component-type
  variant) instance-decl by instance-decl. Each `Type` /
  `CoreType` decl requires structural knowledge of its inner
  type, which the reader currently captures as `body_hash: u64`
  only — a hash, not enough to re-emit.
- Doing it right means either (a) reading each inner decl's
  raw byte range from the parent binary and stashing it, then
  splicing through the reencoder per-decl, or (b) fully
  modeling every wasmparser `ComponentType` case recursively
  as an IR entity (a large sum type).
- Payoff is unclear: today's body-bytes round-trip is
  byte-identical on the whole corpus and fingerprints are
  precise enough. The main gain would be enabling arena
  compaction on Instance / Component types via
  `type-dedup`'s regular path, which the opaque guard
  currently blocks. That would unlock at most a few KB more
  per artifact (the `-O 2 --core-opt` delta today is
  -9.59 MB / 13.5%; component-level dedup contributes ~4 KB).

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
