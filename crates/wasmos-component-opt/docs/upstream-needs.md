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

---

## Wasmtime: re-export of an imported function is not implemented

**Status**: not yet filed. Reproducer + expected behavior below;
ready to file at `bytecodealliance/wasmtime` when we prioritize.

### Summary

Wasmtime's component-model runtime rejects any component whose
exported function's underlying identity roots at an imported
function — even when the export chain flows through a
`FromExports` component-instance wrap. The instantiation fails
at parse time with:

```
failed to parse WebAssembly module
component export `<name>` is a reexport of an imported function
which is not implemented
```

The rejection follows the alias chain through any intermediate
wrap, so shape variants that bury the identity behind a
`FromExports` bundle still trip the check.

### Why this matters for wasmos-component-opt

The Canonical Boundary Elision pass (`§30`, `PassSafety::Safe`
at `-O2` since 2026-09-13) rewrites `lift(lower(F))` identity
sandwiches to route straight through `F`. When `F` is an
imported host function, the post-elision export is a "re-export
of an imported function" — Wasmtime's parse guard trips before
the binary can instantiate.

Our runtime differential coverage (design §36) works around it
via a two-instance nested-component fixture where `F` is
aliased out of a nested component that lifts a core function to
a component-func — the post-elision export becomes
`ComponentFunc::Alias` into a nested instance, which Wasmtime
accepts. But the natural / simpler differential shape — same-
component `lift(lower(F))` with an imported `F` — remains
blocked. See
`tests/canonical_elision_differential.rs::import_sandwich_before_and_after_match_in_wasmtime`
and `fromexports_wrapped_sandwich_before_and_after_match_in_wasmtime`
for recorded diagnostics of both attempts.

### Minimal reproducer

`crates/wasmos-component-opt/tests/canonical_elision_differential.rs::import_lift_lower_sandwich`
already builds the exact shape via `wasm_encoder::ComponentBuilder`:

```rust
let mut c = ComponentBuilder::default();
let (ty_idx, mut ty_enc) = c.type_function(None);
ty_enc.params::<[(&str, ComponentValType); 0]>([])
      .result(Some(ComponentValType::Primitive(PrimitiveValType::U32)));
let f0 = c.import("src", ComponentTypeRef::Func(ty_idx));
c.export("src_direct", ComponentExportKind::Func, f0, None);
c.finish()
```

The exported `src_direct` targets `f0`, which is a direct
component-import. Wasmtime instantiation fails with the
re-export message above.

### Expected behavior

Wasmtime should either:

1. Accept the re-export by treating the exported func as an
   alias to the imported func at instantiation time, forwarding
   calls through the host-provided implementation; OR
2. Reject it at COMPILE / LINK time with a clearer error
   pointing at the offending export by name — the current
   `not implemented` message reads as "you hit a code path
   nobody finished," which prompts callers to look for a
   workaround where the right answer might be "the spec permits
   this and we just haven't implemented it."

### Unblocks

- Simpler CBE runtime differential fixtures (no need for the
  two-instance nested-component workaround).
- Downstream consumers who build components that legitimately
  re-export imported functions (e.g. minimal proxy components,
  interface-forwarding shells).
- Any pass in this crate that redirects an export to an
  imported func — CBE is the current one; canonical fusion,
  identity elision, and other rewrites might do the same.

### Not blocking

We ship around this today via the two-instance nested-
component shape. The upstream fix would let us delete some
workaround code but doesn't gate any current functionality.

## wasm-encoder: public `ComponentBuilder::start`

**Status**: patched locally on the same fork branch as
`instantiate_exports` (2026-09-14). Not filed upstream yet.

- Local patch commit: `6e10ce44` on `tegmentum/wasm-tools`
  branch `wasmos/component-instantiate-exports-0.253` —
  second helper on that branch, deliberate small addition
  so a single upstream PR can bundle both.
- Wasmos consumers (writer's `SectionItem::ComponentStart`
  arm) now call `b.start(func_index, args, results)`; the
  method returns the first produced value-index so the
  writer can register produced value_idx slots for
  downstream consumers.

`ComponentBuilder` has no public method to append a
`ComponentStartSection`. Every other section shape gets a
builder helper (`import`, `export`, `alias`, `lift_func`,
`lower_func`, `core_module`, `core_module_raw`,
`component_raw`, `instantiate`, `instantiate_exports`,
`raw_custom_section`, ...), but component start is missing.

### What we need

```rust
impl ComponentBuilder {
    pub fn start<A>(
        &mut self,
        function_index: u32,
        args: A,
        results: u32,
    ) -> u32
    where
        A: IntoIterator<Item = u32>,
        A::IntoIter: ExactSizeIterator,
    {
        self.component.section(&ComponentStartSection {
            function_index,
            args,
            results,
        });
        // Bump `self.values` by `results` and return the first
        // produced value index (the caller's `results` slots
        // occupy contiguous indices from the return value).
    }
}
```

### Why now

§60 value-kind substrate landed a `ComponentValue::Start`
producer variant plus a `component_starts: Arena<ComponentStartId,
ComponentStart>` on `Component` (see `src/ir/mod.rs`). The reader
unbails on `Payload::ComponentStartSection` and structurally
captures the entry; DCE seeds every start as a reachability
root (starts have observable side effects at instantiation).

But the writer's `SectionItem::ComponentStart` arm currently
`bail!`s because there's no public API on `ComponentBuilder` to
emit the section back out. Every downstream analysis (canonical-
boundary elision, DCE, capabilities, cost model) sees the
correct shape; only encoding a start-carrying component is
gated on this upstream helper.

### Unblocks

- End-to-end round-trip for components that use start sections
  (rare in WAC-composed real-world artifacts, but part of the
  spec — embedders that call `resource.new` at instantiation
  emit them).
- The `value_substrate_roundtrips_from_starts` fixture that
  otherwise mirrors `value_substrate_roundtrips_from_exports`.

### Not blocking

Real-world WAC-composed components don't emit start sections
today, so this gate rarely fires in practice. The `bail!` is
honest — no silent data loss.
