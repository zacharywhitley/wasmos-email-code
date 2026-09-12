# Upstream needs

## wasm-encoder: public `ComponentBuilder::instantiate_exports`

**Status**: still needed for full component-level
`ComponentInstance::FromExports` round-trip.

`ComponentBuilder` has `instantiate(component_index, args)` for
the `Instantiate` variant of a component-instance-section entry
but has no public analogue for `FromExports` — the variant that
bundles a set of existing items into a new component instance.
The underlying `ComponentInstanceSection::export_items` exists;
it's just not exposed through the builder facade.

`ComponentBuilder::core_instantiate_exports` DOES exist for the
core-level analogue — wasmos-component-opt already uses it to
round-trip core-level `Instance::FromExports` — so the shape is
already precedented. Duplicate it at the component level.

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

## Resolved locally

The following gaps used to belong to this doc and have since been
addressed inside wasmos-component-opt itself:

- **Core `Instance::FromExports`.** Now round-tripped structurally
  via `ComponentBuilder::core_instantiate_exports`.
- **`ResourceNew` / `ResourceDrop` / `ResourceRep` canonicals.**
  Now round-tripped via the corresponding public
  `ComponentBuilder::resource_{new,drop,rep}` methods, which
  wasm-encoder 0.253 already exposes.
- **Indexed `ComponentValType` refs.** Now translated to structural
  `ComponentValType::Ref(ComponentTypeId)` in the reader.
- **Instance-export aliases of kind Func.** Now produce a
  `ComponentFunc::Alias` entry so subsequent canonicals resolve.
- **Alias-produced type slots.** The writer now wires each alias's
  produced binary type index into `component_type_idx` so
  resource canonicals and imports pointing at alias-produced
  types round-trip.

## Not yet handled

The remaining canonical variants still bail at the reader —
`Stream*` / `Future*` / `Task*` / `Thread*` / `Waitable*` /
`Subtask*` / `ContextGet-Set` / `ErrorContext*` / `Barrier`.
Cognition's corpus doesn't use them today, so this is
lower-priority than the above; each lands with its own
structural IR shape when a corpus artifact starts using it.

## Filing

The remaining upstream PR goes to `bytecodealliance/wasm-tools`,
targeting the `main` branch of the `wasm-encoder` crate. wasmos
pins 0.253; once the change lands in a released tag we bump the
pin here.
