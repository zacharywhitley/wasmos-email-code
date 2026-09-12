# Upstream needs

## wasm-encoder: public `ComponentBuilder::instantiate_exports`

**Status**: needed for full `ComponentInstance::FromExports` round-trip.

`ComponentBuilder` has `instantiate(component_index, args)` for the
`Instantiate` variant of a component-instance-section entry but has
no public analogue for `FromExports` — the variant that bundles a
set of existing items into a new component instance. The
underlying `ComponentInstanceSection::export_items` exists; it's
just not exposed through the builder facade.

`ComponentBuilder::core_instantiate_exports` DOES exist for the
core-level analogue, so the shape is already precedented — just
duplicate it for the component-level accessor pair.

**Suggested signature** (mirrors `core_instantiate_exports`):
```rust
pub fn instantiate_exports<'a, E>(
    &mut self,
    debug_name: Option<&str>,
    exports: E,
) -> u32
where
    E: IntoIterator<Item = (&'a str, ComponentExportKind, u32)>,
    E::IntoIter: ExactSizeIterator,
```

## wasm-encoder: public raw-canonical section append

**Status**: needed for round-tripping `ResourceNew`/`ResourceDrop`/
`ResourceRep`/`Stream*`/`Future*`/`Task*`/`Thread*`/`Waitable*`/
`Subtask*`/`ContextGet-Set`/`ErrorContext*`/`Barrier` canonicals.

The section-accessors macro at `component/builder.rs:816` generates
`fn canonical_functions(&mut self) -> &mut CanonicalFunctionSection`
as a private helper. Making it public — or exposing per-canonical-
variant methods on ComponentBuilder that mirror
`CanonicalFunctionSection`'s existing API — would let us splice a
pass-through canonical entry into the current section without
having to re-decode + re-emit through undecided public APIs.

Without either, we bail at the reader for these variants and
nested-component recursion falls through gracefully on any WIT-
heavy artifact.

## Local workaround status

Both of the above are queued as follow-ons rather than blocking:

- Cognition composed artifacts at the outer level don't hit these
  gaps today (they use only `Instantiate` and only Lift/Lower
  canonicals at the outer scope).
- Nested-component subcomponents DO use them; the recursion
  helper in `Optimizer` and the CLI catches the reader bail and
  keeps the original nested bytes.
- As each upstream lands, the reader/writer arms below the current
  bail sites get filled in and the recursion begins delivering
  real size deltas across cognition's ~10 composed artifacts.

## Filing

Both PRs go to `bytecodealliance/wasm-tools`, targeting the
`main` branch of the `wasm-encoder` crate. Version-wise wasmos
pins 0.253; once the changes land in a released tag we bump
the pin here.
