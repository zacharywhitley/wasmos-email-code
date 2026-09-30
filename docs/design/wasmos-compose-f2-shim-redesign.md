# F2 v2-shim redesign — options for downstream-import satisfaction

**Status:** Option A **LANDED via redeclare mode** 2026-09-30 (commit
range `d74d89211..HEAD`). The shim design gap is closed; remaining
work is a pass-4 outer-import-lift extension (documented in §Remaining
below). This document is retained as the design context; per-step
progress is annotated inline.

**Companion documents:**
- [wasmos-compose-friction-ledger.md](wasmos-compose-friction-ledger.md)
  §F2 — the finding + landed detection/warning/strict/equivalence/synth work.
- [wasmos-compose-f1-fix-plan.md](wasmos-compose-f1-fix-plan.md) — F1 arc
  where F2 was originally surfaced.

## The gap

`synthesize_cross_version_adapter_blob` in
`crates/wasmos-compose/src/adapter_synth_runtime.rs` emits a valid
bridge component (a component whose outer world imports v1 and
exports v2 of the same base-named interface). The bridge validates
under `wasmparser::Validator` and decodes correctly.

**But** the bridge cannot yet be USED as a v2 provider in a compose
plan. When a downstream consumer's world imports v2 and gets built
via `wit_component::dummy_module + ComponentEncoder`, the encoder
fails with:

```
import interface `test:io-xv/streams@0.2.8` is missing function
`[method]input-stream.read` that is required by the module
```

## Root cause

The v2 shim uses `use v1/iface@v1.{resource}` to alias v1's
resource types. In WIT semantics, `use` establishes type identity
across scope boundaries — the aliased `input-stream` in v2 IS the
same resource as v1's, from the type system's perspective.

But `use` does NOT re-export the resource's method interface at the
aliased scope. The methods live on v1's declaration; v2's aliased
view is a bare reference to the type. When wit-component's encoder
walks v2's world imports to determine what core-module imports the
downstream consumer needs, it sees an aliased resource with no
declared methods — so it can't resolve `[method]input-stream.read`.

## Three options

### A. Re-declare + wasm-encoder-level type identity link

Change the v2 shim from `use v1.T` aliases to full re-declarations
of resources + methods, mirroring v1's shape byte-for-byte. Then
inject a wasm-encoder-level alias node into the emitted component
that tells wasmparser the v1 and v2 resource types are identical.

**Pros:** v2's interface is fully self-contained; wit-component's
encoder sees a complete method set at v2's scope; downstream
consumer imports resolve normally.

**Cons:** requires generating substantial WIT source at compose
time (all resource declarations + method signatures + variant
bodies + type aliases from v1 duplicated onto v2's scope).
`emit_wit_type_ref` + `emit_wit_free_function` provide the type
serialization primitives; needs a new `emit_wit_interface_body`
that walks v1's interface end-to-end. Also needs research into
wasm-encoder's `alias` syntax to see if it supports the resource-
identity link — component-model spec §types.

**Effort:** 3-5 days.

### B. Compose-time name canonicalization

Before calling wit-component's encoder on the downstream consumer,
rewrite its component-model binary to canonicalize version-string
imports. If the consumer imports `wasi:io/streams@0.2.8` and the
plan has a bundled or synthesized adapter satisfying `wasi:io/
streams@0.2.6`, rewrite the consumer's import name to reference
0.2.6 instead. The bridge is then trivial.

**Pros:** no new WIT emission; leans on the fact that WASI 0.2.x
patch versions are supposed to be interface-compatible; sidesteps
the shim design gap entirely.

**Cons:** binary-level rewrite is invasive and error-prone.
Multiple versions of the same interface would need coherent
canonicalization. Non-WASI base names would need explicit
compatibility declarations from the operator (this version is
byte-compatible with that version).

**Effort:** 2-4 days for a resource-only implementation; longer
for full coverage.

### C. Upstream wit-component enhancement

File a bug/RFC with wit-component to make `use v1.T` propagate
method interfaces to the aliased scope. Currently `use` is type-
identity-only; extending it to also re-export methods would let
option A's shim design work without any re-declaration.

**Pros:** correct at the specification level; benefits everyone
using wit-component beyond just wasmos-compose.

**Cons:** out-of-tree; timeline dependent on upstream review.
Would need a workaround for existing wit-component versions.

**Effort:** unknown; requires upstream engagement.

## Recommendation

**Start with A.** It's fully within wasmos-compose's boundary and
gives the cleanest architectural result. Option B is a fallback if
A's wasm-encoder alias mechanism turns out unavailable; Option C is
a parallel upstream conversation, valuable regardless of which
option lands in wasmos-compose.

## Concrete steps for Option A — LANDED 2026-09-30

1. ~~Extend `emit_wit_type_ref` further if needed~~ — DONE (already
   broad; container shapes Map/FixedLengthList/Future/Stream landed
   in `0a0c9a2fc`).
2. ~~Add per-type-kind emitters (record/variant/flags/enum body)~~
   — DONE. Consolidated into `emit_wit_type_decl` (single
   dispatch-on-kind function that handles Record, Variant, Enum,
   Flags, Resource, Type alias, plus container aliases).
3. ~~Add `emit_wit_resource_body`~~ — DONE. `emit_wit_type_decl`'s
   Resource branch walks `iface.functions` for methods matching the
   resource's TypeId, emits WIT method lines using the shared
   `emit_wit_function_signature` helper.
4. ~~Rewrite the shim template~~ — DONE. Added
   `WASMOS_COMPOSE_XVERSION_SHIM_MODE=redeclare` opt-in mode that
   emits v2 as a full mirror of v1's interface body. Default remains
   `use`-based (backwards compatible; standalone bridge emission
   works there too, just not usable as a v2 provider). Round-trip
   verified in `emit_wit_type_decl_round_trips_common_shapes` for
   record/variant/enum/flags/resource/type-alias/list shapes.
5. **Investigate wasm-encoder's type-alias primitives** — TURNED
   OUT UNNECESSARY. Testing showed that with the redeclare shim,
   wit-component's encoder handles resource-identity linking
   internally when the bridge's outer world declares `import v1;
   export v2;` — the resource identity flows through wit-component's
   own type-graph management. No hand-crafted wasm-encoder alias
   needed.
6. ~~Update existing tests~~ — the passing
   `cross_version_synth_bridges_resource_only_interface` and
   `cross_version_synth_bridges_interface_with_free_functions`
   tests still pass under the default `use` mode. New test
   `cross_version_synth_redeclare_mode_emits_full_v2_body` verifies
   the redeclare-mode bridge decodes with `input-stream` + `read`
   method visible at v2's scope.
7. ~~Re-add the e2e integration test~~ — DONE at
   `crates/wasmos-compose/tests/f2_redeclare_e2e.rs`. It
   asserts EITHER compose succeeds outright (F2 fully closed) OR
   fails with the specific pass-4 outer-import-lift limitation
   ("cannot lift these outer imports on the current pass-4
   eligibility path (slice 2b)"). Currently hits the latter,
   confirming the shim design is sound and the remaining scope
   is a pass-4 wrapper extension — see §Remaining below.

## Remaining after Option A

The redeclare shim closes the shim-design gap: the bridge's v2 export
now has full resource-method declarations at v2's scope, so
downstream v2-importing consumers can build their own dummy_module +
encoder cleanly. But composing two version-skewed consumers through
a bridge in one plan still hits pass-4's outer-import-lift
eligibility check — the plan has consumers importing v1 AND a
bridge that also imports v1, but the wrapper's outer world doesn't
yet lift those v1 imports.

The exact failure signature (captured in the e2e test):

```text
native composer cannot lift these outer imports on the current
pass-4 eligibility path (slice 2b). Unsatisfied imports:
  * "cv1" imports "test:io-xv-e2e/streams@0.2.6"
  * "bridge" imports "test:io-xv-e2e/streams@0.2.6"
```

This is a documented slice-2b eligibility limitation in
`crates/wasmos-compose/src/native.rs` — pass-4 handles specific
plan shapes (bindings-and-plugs), but a bridge with an unsatisfied
v1 outer import lifted to the wrapper's outer world is a new shape.
Extending pass-4 to cover this shape is a **separate wrapper-
emission arc**, distinct from the shim redesign that just landed.

## Open questions to answer before Option A

- **Does wasm-encoder expose the necessary type-alias primitives?**
  Component-model spec has them; whether wasm-encoder 0.253's Rust
  API surfaces them is unknown without inspection.
- **What's the correct WIT stability annotation** for the emitted
  bridge's re-declared resources? `use` naturally propagates
  stability; explicit re-declaration needs `@since` and `@unstable`
  attributes carried over.
- **How to handle interfaces with transitive `use` chains** (e.g.,
  wasi:io/streams itself does `use error.{error}` and
  `use poll.{pollable}` — the shim's re-declared resource methods
  reference those aliases). Option A's re-declaration approach must
  either walk the whole `use` graph or accept that transitive
  bridges chain (bridge for wasi:io/streams pairs with a bridge for
  wasi:io/error and one for wasi:io/poll).

## References

- `crates/wasmos-compose/src/adapter_synth_runtime.rs::synthesize_cross_version_adapter_blob`
  — current implementation (produces valid bridge, unusable as v2
  provider).
- `emit_wit_type_ref`, `emit_wit_free_function` — the type
  serialization primitives that Option A would build on.
- `cross_version_synth_bridges_resource_only_interface`,
  `cross_version_synth_bridges_interface_with_free_functions` —
  the two passing unit tests that lock the current shape.
- Component-model spec §types for wasm-encoder's alias primitives.
