# wasmos-component-opt: invariants

The crate's central invariants — what every pass author must
uphold, and what the reader/writer/verifier guarantee in return.
Skim this before adding a new pass; a new match arm on
`ComponentType`; a change to the section-order layout; or a
tweak to how binary indices are computed.

## Scope

wasmos-component-opt reads a WebAssembly component, transforms
its **structure** (types, imports, exports, aliases, canonical
functions, nested-component embedding) in a mutable
`ir::Component`, and re-emits it. It does not read or write core
wasm instructions.

## Layers

```
       binary in
           │
           ▼
        reader ─────── ir::Component
                       ├── typed arenas (component_types, imports, exports, …)
                       ├── section_order  (per-item source order)
                       └── custom_sections
           │
           ▼
        passes  (Pipeline::run over &mut Component)
           │
           ▼
        verify_ir  (arena-level dangling-ref checks)
           │
           ▼
        writer  (drives wasm_encoder::ComponentBuilder)
           │
           ▼
       binary out
           │
           ▼
     validate_binary  (wasmparser::Validator)
```

The invariants below fall into three groups: **structural**
(what the IR shape means), **operational** (what passes must
uphold when mutating), and **verification** (what the harness
enforces before/after any transformation).

---

## 1 · Typed IDs, not binary indices

Every semantically addressable entity lands in a typed arena
(`Arena<I, T>`) with a stable `ArenaId`. Binary indices exist
only inside the reader (during translation) and the writer
(during emission). **A pass never sees a binary index.**

If you find yourself wanting a `u32` inside a pass — stop. The
correct call is almost always `id.index()` for logging only, or
the shared helper below for binary-index correlation.

## 2 · `section_order` is the source of truth for emission order

The reader populates `Component::section_order` with one entry
per source-binary section item, in source-binary order. The
writer walks this list to reproduce the exact interleaving of
type / import / alias / canonical / component-instance /
export / custom sections that the source had.

Because the component-model spec treats *all* type-producing
sections as feeding a single flat type-index space (types +
alias-produced-type-slots + type-imports + type-exports), the
order matters — a canonical function that lifts a type at
binary index N must be emitted **after** whatever section item
produced index N.

**A pass that mutates the IR MUST keep `section_order` coherent.**
That usually means:

- Adding a new entry (a new alias, a new type) → also push a
  matching `SectionItem` at the appropriate position.
- Rewriting an entry in place (e.g., swapping a
  `ComponentType::Instance` for a `ComponentType::AliasSlot` +
  a new `Alias::Outer` entry) → replace `SectionItem::ComponentType(id)`
  with `SectionItem::Alias(new_alias_id)` at the same position
  so the binary type-space slot lands at the exact same index.
- Removing an entry → the writer skips dangling section-order
  refs on its own (via `arena.get(id).is_some()` guards), so
  passes generally don't have to walk section_order for
  deletions.

## 3 · `ComponentType` variants — what each means

The `component_types` arena carries seven variants. Some are
first-class types; others are index-space placeholders that
correspond to entries emitted by a different arena.

| Variant             | Emitted by | Notes |
|---------------------|------------|-------|
| `Func(ComponentFuncType)`      | writer's type section | Fully structural. Safe under arena compaction. |
| `Defined(DefinedType)`         | writer's type section | Fully structural sum type (Record/Variant/…/Own/Borrow/…). Safe under arena compaction. |
| `Instance(InstanceType)`       | writer's type section | Carries structural `decls` (fingerprintable) plus raw `body: Vec<u8>` for round-trip. **Opaque under arena compaction** because body bytes carry binary refs. |
| `Resource(ResourceType)`       | writer's type section | Nominal identity. **Never merged.** |
| `PassThrough(PassThroughType)` | writer's type section (via reencoder) | For `ComponentType::Component` and any other construct we haven't decomposed yet. Body bytes with baked binary refs. **Opaque under arena compaction.** |
| `AliasSlot(AliasId)`           | writer's aliases arena | Placeholder — the actual entry is emitted via the matching `Alias` section item. **Opaque under arena compaction** (identity is positional). |
| `ImportSlot(ImportId)`         | writer's imports arena | Placeholder for Type-kind imports. **Opaque.** |
| `ExportSlot(ExportId)`         | writer's exports arena | Placeholder for Type-kind exports (they project new nominal-identity slots). **Opaque.** |

## 4 · Opaque entries and the compaction guard

Every pass that **compacts the `component_types` arena** — i.e.,
calls `arena.retain_remap` and renumbers surviving entries —
must first check `dce::has_opaque_entries(&c)` and bail if it
returns `true`. Otherwise:

- `Instance` body bytes reference other types by **binary
  index**. Compaction renumbers those indices without touching
  the bytes → dangling references.
- `PassThrough(Component)` body bytes have the same problem.
- `AliasSlot` / `ImportSlot` / `ExportSlot` identities are
  positional; renumbering them silently swaps what they point at.
- `Resource` types have nominal identity per §17.4/§9 —
  compacting one away drops it silently.

Non-compacting passes (e.g., `type-dedup-by-alias`, which
rewrites entries in place but preserves arena positions) can
operate freely.

## 5 · Binary type-space walk — the shared helper

The correct rule for computing the binary type-index that
corresponds to an IR entity is: **use `ir::walk_type_space_slots`.**
Two passes historically miscounted this walk (see the two
`_survives_type_imports` regression tests in `tests/passes.rs`),
so the counting rule now lives in one place:

```rust
for slot in ir::walk_type_space_slots(&c) {
    // slot.binary_index — the wasm binary type-space index
    // slot.source       — TypeSpaceSource::{ComponentType, Alias,
    //                     Import, Export}(id) — the section item
    //                     that produced this slot
}
```

Every section item that produces a component-type-space slot is
covered: `SectionItem::ComponentType` (a directly-emitted type),
`SectionItem::Alias` (of Type kind), `SectionItem::Import` (of
Type kind), `SectionItem::Export` (of Type kind).

Consumers that just need "for each Instance type, what's its
binary index" should filter on `TypeSpaceSource::ComponentType(id)`
and look the id up in `c.component_types`. Consumers that need
the reverse ("outer type at binary index N is which IR id?")
should walk once into a `Vec<ComponentTypeId>` — see
`CrossComponentDedup::outer_type_slots` for the pattern.

## 6 · Passes must preserve the outermost public interface

The optimizer is transparent to consumers only if the outermost
public shape — the ordered set of `(import name, kind)` and
`(export name, kind)` tuples — is byte-for-byte identical
before and after. Any pass that drops, renames, retypes, or
adds a public-interface item is a **correctness bug**.

`examples/corpus_bench` runs this check on every artifact and
prints `SHAPE CHANGED` with a diff whenever the invariant
breaks. A pass author should:

- Never remove entries from `c.imports` or `c.exports`.
- Never rename or retype existing entries.
- If a pass needs to *add* imports/exports (few current passes
  do), it must do so intentionally, and the pass's safety class
  in `passes::mod.rs` must reflect the change.

## 7 · Cross-component boundaries and resource nominal identity

Per Component Model §17.4, a resource type has **nominal
identity per component**. An outer alias cannot resolve to a
type that transitively references a resource defined in another
component — wasmparser rejects such artifacts with:

```
cannot alias outer type which transitively refers to resources
not defined in the current component
```

`CrossComponentDedup` enforces this via a structural walk:
`safe_for_cross_hoist` follows every Type-kind export in the
instance body through local decls and the outer's type-space
slots, only allowing the hoist when the chain lands on a
non-Resource type. New cross-scope passes must apply an
equivalent check.

## 8 · Round-trip byte-identity

For any component the reader accepts, the writer's output MUST
be byte-identical to the input when no pass has mutated the IR.
This is checked opportunistically in `tests/stress.rs::roundtrip_matrix`
and (informally) whenever the corpus bench's `-O 0` mode is
exercised.

Structural changes to IR that break this invariant are a
regression — reader and writer are inverses.

## 9 · Custom sections

`Component::custom_sections` is preserved verbatim by default.
The `StripCustom` pass is the only one authorized to remove
them, and it does so through a name-pattern filter (§41).

## 10 · Failure modes and their meaning

| Symptom | Likely cause |
|---|---|
| `verify_ir` fails after a pass | The pass left a dangling `ArenaId` — a reference to a removed entry, or an id from another arena passed where a typed id was expected. |
| `wasmparser::Validator` fails on the output but `verify_ir` passes | The pass corrupted a binary-index-carrying artifact — usually `section_order` drift or an opaque-body-bytes entry surviving a compacting pass. |
| Output validates but `corpus_bench` reports `SHAPE CHANGED` | A pass silently modified the public interface. |
| Output validates and shape is preserved but a downstream consumer breaks | A semantic bug in an optimizing pass — check that the pass's structural-equivalence claim holds. IR-level structural assertions in the pass's regression test are the right hook. |

## 11 · Adding a new pass

Checklist:

1. Implement `Pass::run(&mut self, &mut Component, &mut PassContext) -> Result<PassResult>`.
2. Declare `safety()` — `Safe`, `Specializing`, `Aggressive`,
   or `Experimental`. Passes that compact the type arena must
   respect `dce::has_opaque_entries` and return `unchanged()`
   when opaque entries are present.
3. Add to `registered_passes()` and `make_pass()` in
   `passes::mod.rs`. If it belongs in a preset, add to
   `pipeline_for` AND `main::pipeline_boxes_for_level` (they
   are duplicates — keeping them in lockstep is manual).
4. Cover every `ComponentType` variant in any new match — a
   non-exhaustive match here will silently drop opaque entries.
5. Add a regression test that asserts on IR structure (not just
   `validate_binary`) — for optimizer bugs in this space,
   wasmparser validation is not discriminating enough (see
   `tests/passes.rs` for the pattern).

## 12 · Adding a new `ComponentType` variant

Every variant lands here and must be covered:

- `ir/mod.rs` — the enum arm itself.
- `ir/pretty.rs` — text rendering.
- `reader/mod.rs` — translation from wasmparser.
- `writer/mod.rs` — emission through wasm-encoder (both the
  per-arena and `section_order`-driven writer paths).
- `verify/mod.rs` — dangling-ref checks for any inner IR refs.
- `passes/dce.rs` — reachability walk + opaque guard +
  compaction remap.
- `passes/type_dedup.rs` — fingerprint arm.
- `passes/type_dedup_by_alias.rs` — fingerprint arm (or skip).
- `passes/cross_component_dedup.rs` — treat as opaque or add
  a safety check.
- `ir::walk_type_space_slots` — usually unaffected (the walk
  is over `section_order` and doesn't look inside variants),
  but verify.

A missing arm in the reader is a silent bail; a missing arm in
the writer or verifier is a hard error at build time (Rust
enforces exhaustiveness).

## 13 · Deterministic emission

Under `Component::default()` iteration order, the writer's
output is deterministic. Two invocations with the same input
produce byte-identical bytes. Passes should never introduce
non-determinism (e.g., hashing pointer values, iterating over
`HashMap` without a sort) into any output the writer consumes.
Fingerprint helpers may use `HashMap<String, _>` internally,
but the resulting mutation applied to the IR must be
order-independent.

## 14 · Nested subcomponents

`Component::nested_components` holds raw byte slices, opaque to
the outer IR. `CrossComponentDedup` and the facade's recursive
optimizer both re-parse those bytes into their own inner IRs,
optimize them, and re-emit — updating `nested.bytes` in place.
Nested subcomponents may contain outer aliases that reach out
into their embedding parent — they will legitimately fail
`wasmparser::Validator` in isolation. Only the top-level
component is validated end-to-end.

## Related reading

- `docs/plan-status.md` — spec-section → implementation status map.
- `docs/upstream-needs.md` — pending upstream wasm-tools asks.
- `tests/passes.rs::type_dedup_by_alias_survives_type_imports_and_exports`
  and `cross_component_dedup_binary_index_survives_type_imports` —
  worked examples of the "assert on IR structure, not just
  `validate_binary`" methodology.
