# Option E Phase 2e — nested-component wiring + wac-plug adapter boundary landed in wit-js-bindgen

**Date:** 2026-08-15
**Status:** Phase 2e (nested-component wiring + cross-scope alias
resolver + wac-plug adapter boundary pass-through) **landed** on
`wit-js-bindgen` feature branch
`feat/option-e-phase2e-nested-components` at
[`7635d82`](https://github.com/tegmentum/wit-js-bindgen/commit/7635d82)
(pushed to origin). Extends the Phase 2c orchestrator to descend
into every component scope of a composed component and resolve
cross-scope aliases produced by `wac plug`.
**Parent docs:**
[`wasmcm-interpreter-replacement-plan.md`](wasmcm-interpreter-replacement-plan.md)
§Option E,
[`wasmcm-interpreter-replacement-option-e-phase2c.md`](wasmcm-interpreter-replacement-option-e-phase2c.md)
§4 (Phase 2e boundary),
[`wasmcm-interpreter-replacement-option-e-phase2a.md`](wasmcm-interpreter-replacement-option-e-phase2a.md)
§1.3 (cross-module wiring — now extended cross-scope).
**Scope:** wit-js-bindgen additions only. No cognition source
changes; no wasm-cm changes.

---

## 0. TL;DR

Landed the Phase 2c handoff's headline items — nested-component
wiring + cross-scope alias resolution + non-func core-sort aliases
+ removal of the Phase 2c fail-loud gate. Both real cognition adopt
fixtures now walk past the Phase 2c hard-fail and reach
Phase 2f-specific gaps.

- **Per-scope wiring extractor.** `extract_wiring` walks every
  `ComponentSection` and produces one `ScopeWiring` per
  `component_path` (root == `[]`; nested descendants keyed by their
  ordinal stack). Each scope carries its own core-instance,
  canon-function, and provenance chains for every index space
  (core-{func,memory,table,global}, comp-{func,instance,type}).
- **Flat emission plan.** Core-instances across all scopes get
  globally-unique indices; one flat `_instances[]` array in the
  emitted JS. Module byte blobs and compile-map keys are prefixed by
  `component_path` so nested-scope modules do not collide on
  `_module_bytes_0`.
- **Cross-scope alias resolver.**
  `resolve_component_func_value` / `resolve_export_of_instance` /
  `resolve_instance_indirection` walk the transitive alias chain
  when a nested scope's canon-lower references a component-func
  imported from the outer scope's instantiate args. Covers the
  wac-plug wrapper pattern end-to-end.
- **`resource.drop` cross-scope walk.** `resolve_resource_type`
  handles `AliasedFromInstance`, `OuterAlias { count, index }`, and
  nested-scope `Import` type provenance — walks up the scope stack
  and back down through the outer instantiate's Type arg until it
  reaches a namespace/name pair.
- **Non-func from-exports sorts.** `resolve_core_memory_ref` /
  `_table_ref` / `_global_ref` handle `core:from-exports` entries
  with `"memory"` / `"table"` / `"global"` sorts.
- **Phase 2c fail-loud gate removed.** The "0 top-level core
  instances but core modules present" reject is replaced with a
  broader silent-correctness gate that fires only when the wiring
  extractor reached zero total core-instances across all scopes.

**Test totals:** 94 → 98 (+4 in `tests/transpile.rs`: 2 shape + 2
Node-round-trip). Full `cargo test -p wit-js-bindgen` green. No
regressions on the 9 pre-existing Phase 2c transpile tests.

## 1. What landed

### 1.1 Per-scope `Wiring` in `src/emit/transpile.rs`

Replaced Phase 2c's flat `Wiring` with a `HashMap<Vec<u32>,
ScopeWiring>` keyed by `component_path`, plus a flat
`emission_order` list of `(scope_path, local_ci_idx)` tuples for the
emitter to walk. Every provenance chain kept from Phase 2c is now
scoped to a specific component in the tree.

Wire-form extractor no longer skips nested components; it descends
through every `ComponentSection` and populates each scope's own
provenance tables. The walker (Phase 2b) already collected the
concrete artefacts with `component_path`; Phase 2e just consumes
what the walker surfaces.

### 1.2 Cross-scope alias resolver

New machinery to resolve component-func / component-instance /
component-type slots that ultimately reach values in other scopes
(the wac-plug pattern):

- **`resolve_component_func_value`** — given a scope + comp-func
  index, walks `CompFuncProv::Import` chains up through the outer
  instantiate's args until a canon-lift's core-func-alias is
  reached. Emits a direct `_instances[G][name]` reference.
- **`resolve_export_of_instance`** — given a scope + comp-instance
  index + export name, walks `Import` / `Instantiate` /
  `FromExports` / `AliasedFromInstance` chains until the export's
  concrete backer is reached. Handles the transitive
  root-aliases-plug-instance-of-shim → shim's exported func path.
- **`resolve_instance_indirection`** — resolves an
  `alias export <src_inst> <name> (instance)` to the concrete
  (scope, comp-instance-idx) the alias names — used when the aliased
  instance itself is then walked for a member export.

### 1.3 Scalar-only pass-through at wac-plug adapter boundaries

When a nested socket-scope canon-lowers a func imported from the
outer scope, the resolver traces the chain to a plug-scope core-func
export and emits a direct wasm→wasm reference:

```javascript
// scope [1] core-instance (from-exports) -> _instances[1]
{
    const _bag = {};
    _bag["do-add"] = _instances[0]["local:sock/iface-a#do-add"];
    _instances[1] = _bag;
}
```

This is a **value-preserving pass-through** for scalar signatures —
the canonical-ABI lift-then-lower on a scalar is the identity
bitcast, so wasm→wasm direct-call yields the same core-func
contract on both sides. For non-scalar signatures (strings, lists,
records, resource handles) memory-scope translation is required —
Phase 2f will emit a JS-mediated trampoline in that case.

### 1.4 `resource.drop` cross-scope walk

Phase 2c handled `resource.drop` on `AliasedFromInstance` at root
scope only; nested scopes rejected inline / outer-aliased types.
Phase 2e adds:

- `CompTypeProv::OuterAlias { count, index }` — populated by
  `ComponentAlias::Outer { kind: Type, .. }`; the resolver walks
  `count` levels outward and recurses on the outer's type
  provenance.
- `CompTypeProv::Import { import_name, import_index }` — populated
  by `ComponentImportSection` entries of `Type` kind at any scope;
  for a nested scope the resolver walks the outer instantiate's
  matching arg and recurses.
- `resolve_resource_type` — the recursive resolver that terminates
  at a `(ns, wit_name)` pair naming the imported resource.

### 1.5 Non-func `core:from-exports` sorts

Phase 2c rejected `core:from-exports` entries whose sort was not
`func`. Phase 2e handles all three sorts real components use:

- `memory` — `resolve_core_memory_ref` walks
  `CoreMemoryProv::Alias` to `_instances[G][name]`.
- `table` — `resolve_core_table_ref` (symmetric).
- `global` — `resolve_core_global_ref` (symmetric).

## 2. New fixtures

Two hand-authored fixtures under `tests/fixtures/wasm/9x-*.wasm`:

- **`90-nested-simple.wasm`** (337 bytes) — root component with one
  nested component holding a single core module. Root instantiates
  the nested and aliases its exported `add-one` back to root's
  exports. Simplest possible nested-component shape; exercises the
  descent + alias-back path in isolation.
- **`91-wac-plug.wasm`** (1663 bytes) — real `wac plug` output from
  a plug + socket pair. Socket imports `local:sock/iface-a`; plug
  exports it. `wac plug` composes them into a self-contained
  component (0 top-level imports). Exercises the cross-scope
  alias resolver on the full wac-plug wrapper pattern.

Both fixtures Node-driver round-trip through the emitted `.mjs` and
produce the expected computed value.

## 3. What Phase 2e intentionally does NOT do

Per the P2e.1-P2e.6 scope framing on the handoff:

- **P2e.3 exported resource classes** — `[resource-new]` /
  `[resource-rep]` intrinsic wiring at export boundaries. The
  transpile emitter still hard-fails at emit time when the WIT
  world declares an exported resource. Phase 2f.
- **Adapter-boundary handle-scope translation for non-scalar
  signatures** — the packed `_makeResourceTable`'s cross-scope
  handle translation goes live only when a non-scalar signature
  crosses a wac-plug boundary. Every scope-translation site
  currently emits a typed error rather than a silent misroute.
  Phase 2f.
- **Instance-typed export walk** — real wac-plug adopts route
  through nested `[method]X.Y` exports on interface-typed instances
  the simple func/instance walker does not yet drill into (surfaces
  as `nested scope [...] has no exported "[method]X.Y"` on the
  `wasi-nn-ort-smoke.runtime.wasm` transpile).
- **Defined-inline resource types in nested scopes** — real
  adopts have `resource type N at scope [...] has unknown
  provenance (defined-inline / other)` cases the current resolver
  cannot synthesize. Phase 2f.
- **JSPI wrapping** (`--async-imports`) — deferred.

## 4. Stretch verdict — real adopt fixtures

Neither `wasi-nn-ort-smoke.runtime.wasm` nor `inflect.runtime.wasm`
transpile end-to-end this pass. Both walked substantially further
than Phase 2c:

- **Phase 2c:** both fixtures hard-failed at the "0 top-level core
  instances but core modules present" gate — the emitter refused to
  descend into a single nested component.
- **Phase 2e:** both fixtures walk through every nested component,
  every alias chain, every canon-lift/lower, every resource-drop
  outer-alias. They fail on **Phase 2f-specific gaps** — either an
  instance-typed export walk our resolver does not drill into, or a
  defined-inline resource type at nested depth ≥ 2 whose provenance
  the current wiring does not synthesize.

Every failure surfaces as a typed emit-time error with the
scope path + type / method name; no silent misroute reached the
`.mjs` output.

## 5. Commit provenance

- **wit-js-bindgen branch:** `feat/option-e-phase2e-nested-components`
  (branched from `feat/option-e-phase2c-orchestrator`).
- **wit-js-bindgen commits:**
  - `53d9c19` — feat(transpile): Option E Phase 2e — nested-component
    wiring + wac-plug adapter boundary
  - `7635d82` — feat(transpile): Phase 2e follow-up — outer-alias
    type resolution for resource.drop
  - Both pushed to origin 2026-08-15. Not merged to main.
- **Cognition commit:** this doc (local only per standing directive
  that cognition is local-only for the Option E arc).
- **wasm-cm changes:** none.

## 6. Phase 2f handoff — what comes next

Sequenced to close the remaining gap to real-adopt transpile:

1. **Instance-typed export walk** (~150 LOC) — extend
   `resolve_export_of_instance` to handle a nested-scope's
   `component_exports` entry of kind `Instance`. Walk into the
   inner instance's own `component_exports` for the resource-method
   `[method]X.Y` name, then recurse. Unblocks the
   `wasi-nn-ort-smoke.runtime.wasm` walk.
2. **Defined-inline resource types in nested scopes** (~100 LOC) —
   real adopts define resource types in-scope (via
   `ComponentTypeSection` sub-resource) rather than importing them.
   Phase 2e currently records these as `CompTypeProv::Other`. Extend
   the extractor to recognise sub-resource type definitions and the
   resolver to resolve their `resource.drop` back to a synthesised
   scope-local handle-table. Unblocks the `inflect.runtime.wasm` walk.
3. **Exported resource classes (P2e.3 deferral)** (~150-200 LOC) —
   the guest declares the resource; the transpiled JS side needs
   `[resource-new]` / `[resource-rep]` / `[resource-drop]`
   intrinsic wiring at export boundaries. Requires a per-exported-
   resource-type `_makeResourceTable` call at module scope and dtor
   wiring.
4. **Non-scalar adapter-boundary trampolines** (~200 LOC) — when a
   wac-plug boundary carries a string/list/record/handle signature,
   emit a JS-mediated `lift-then-lower` trampoline that walks
   through per-scope `_memory` / `_realloc` bindings. Requires
   memory to be per-scope rather than the single-primary global the
   emitter uses today.
5. **JSPI wrapping** — pick up the deferred `--async-imports`
   support once the transpile lane's baseline shape is proven on
   real adopts.

Estimated ~600-700 LOC total for the full Phase 2f pass. Landing 1
+ 2 alone should get both smoke fixtures through the transpile
emitter; landing 3-5 closes to production-adopt.

## 7. Cross-refs

**Cognition:**
- [`wasmcm-interpreter-replacement-plan.md`](wasmcm-interpreter-replacement-plan.md)
  §Option E — design frame.
- [`wasmcm-interpreter-replacement-option-e-phase2a.md`](wasmcm-interpreter-replacement-option-e-phase2a.md)
  §1.3 (cross-module wiring — now extended cross-scope), §1.4
  (handle-table coordination — Phase 2d + this landing's
  registration story).
- [`wasmcm-interpreter-replacement-option-e-phase2b.md`](wasmcm-interpreter-replacement-option-e-phase2b.md)
  — walker (prerequisite; nested-component structure already
  collected).
- [`wasmcm-interpreter-replacement-option-e-phase2c.md`](wasmcm-interpreter-replacement-option-e-phase2c.md)
  §4-5 — Phase 2e handoff (this landing's charter).
- [`wasmcm-interpreter-replacement-option-e-phase2d.md`](wasmcm-interpreter-replacement-option-e-phase2d.md)
  — packed resource-table primitive (Phase 2f's non-scalar
  adapter-boundary work will consume the scope-registration
  discipline).

**wit-js-bindgen** (feature branch
`feat/option-e-phase2e-nested-components`):
- `src/emit/transpile.rs` — the per-scope wiring + cross-scope
  alias resolver + non-func sorts (this landing's primary artefact).
- `tests/transpile.rs` — 4 new integration tests.
- `tests/fixtures/wasm/90-nested-simple.wasm` — hand-authored
  nested-component fixture.
- `tests/fixtures/wasm/91-wac-plug.wasm` — real wac-plug output.
- `tests/fixtures/wat/README.md` — regeneration recipes for both.
