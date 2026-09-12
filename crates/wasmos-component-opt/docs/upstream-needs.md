# Upstream needs

## wasm-encoder: public `ComponentBuilder::instantiate_exports`

**Status**: filed upstream, patched locally.

- Upstream PR: bytecodealliance/wasm-tools#2655 (against `main`,
  wasm-encoder 0.259.0).
- Local patch: wasmos's root `Cargo.toml` has a `[patch.crates-io]`
  block redirecting `wasm-encoder` (and `wasmparser`, which
  wasm-encoder's `wasmparser` feature pulls from the same
  workspace) to the tegmentum/wasm-tools fork on branch
  `wasmos/component-instantiate-exports-0.253` — v1.253.0 tag
  with the one-method addition cherry-picked on top.
- Once the upstream PR lands and ships in a wasm-encoder release
  we consume, drop the `[patch.crates-io]` block and remove the
  fork branch.

`ComponentBuilder` has `instantiate(component_index, args)` for
the `Instantiate` variant of a component-instance-section entry
but had no public analogue for `FromExports` — the variant that
bundles a set of existing items into a new component instance.
The underlying `ComponentInstanceSection::export_items` was
public; it just wasn't exposed through the builder facade.

`ComponentBuilder::core_instantiate_exports` already existed for
the core-level analogue — wasmos-component-opt uses it to
round-trip core-level `Instance::FromExports` — so the shape was
already precedented. The new method duplicates it at the
component level.

**Signature** (follows the section-level
`ComponentInstanceSection::export_items`, generalized over
`Into<ComponentExternName<'a>>` so pass-through preserves the rich
name form — `implements` / `version_suffix` / `external_id` — an item
can carry):
```rust
pub fn instantiate_exports<'a, E, N>(
    &mut self,
    debug_name: Option<&str>,
    exports: E,
) -> u32
where
    E: IntoIterator<Item = (N, ComponentExportKind, u32)>,
    E::IntoIter: ExactSizeIterator,
    N: Into<ComponentExternName<'a>>,
```

`&'a str` satisfies the bound (via the existing
`From<&'a str> for ComponentExternName<'a>`), so plain-name callers
write the same call as with `core_instantiate_exports`.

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

Nothing at the reader level: every canonical variant now
lands structurally (see `CoreFunc::Canonical(CanonicalOp)`).

At the writer level, both paths — the pass-through reencoder
(`emit_pass_through_instance`) and the structural emitter
(`emit_component_instance`) — now emit `Instantiate` and
`FromExports` component-instance entries via
`ComponentBuilder`. The structural emitter resolves typed IR
targets (`ComponentInstanceItemRef::{Func,Module,Type,
Component,Instance}`) to binary indices via the writer's
per-kind index maps; the two `encode` paths (per-arena and
`section_order`-driven) share the same helper.

## Filing

Filed as bytecodealliance/wasm-tools#2655, targeting `main` (the
wasm-encoder crate at 0.259.0). While upstream reviews, wasmos
pulls the addition via `[patch.crates-io]` off the tegmentum fork
branch cut from v1.253.0 (matching wasmos's declared pin). Once
the change lands in a released tag we bump the pin here and drop
the patch.
