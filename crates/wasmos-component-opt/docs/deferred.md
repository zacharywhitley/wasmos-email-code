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
- Empirical check on cognition/dist: no instance type is
  self-contained enough to be hoistable without body-byte
  rewrites *and* appears in ≥2 nesteds *and* is absent from
  the outer. The interesting shape doesn't exist in the
  corpus today.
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
`body_hash` values on inner Type / CoreType decls are now
real (FNV-1a over wasmparser's Debug output), and
fingerprinting works. But the writer still emits via
`RoundtripReencoder` on `body: Vec<u8>` — the actual bytes
never re-encode from decls.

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

## Cognition-side integration

Wiring `wasmos-component-opt optimize --level 2 --core-opt`
into the cognition build pipeline so shipped artifacts land
pre-optimized. Not wasmos work — belongs in cognition's
`Makefile` or dist-build script.

## Upstream

- `wasm-encoder::ComponentBuilder::instantiate_exports` for
  component-level `ComponentInstance::FromExports`. See
  `upstream-needs.md`.
