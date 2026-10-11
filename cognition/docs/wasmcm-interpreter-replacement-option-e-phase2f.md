# Option E Phase 2f — adopt-component transpile support landed in wit-js-bindgen

**Date:** 2026-08-15
**Status:** Phase 2f (adopt-component transpile support — inline
resources, instance-typed export walk, outer-aliased components,
export-binding slots) **landed** on `wit-js-bindgen` feature
branch `feat/option-e-phase2f-adopt-transpile` at
[`ba6d253`](https://github.com/tegmentum/wit-js-bindgen/commit/ba6d253)
(pushed to origin). Real cognition adopt fixtures
(`wasi-nn-ort-smoke.runtime.wasm`, `inflect.runtime.wasm`) now
transpile end-to-end without emit-time errors.
**Parent docs:**
[`wasmcm-interpreter-replacement-plan.md`](wasmcm-interpreter-replacement-plan.md)
§Option E,
[`wasmcm-interpreter-replacement-option-e-phase2e.md`](wasmcm-interpreter-replacement-option-e-phase2e.md)
§6 (Phase 2f handoff),
[`wasmcm-interpreter-replacement-option-e-phase2c.md`](wasmcm-interpreter-replacement-option-e-phase2c.md)
§1 (orchestrator + wiring resolver).
**Scope:** wit-js-bindgen additions only. No cognition source
changes; no wasm-cm changes.

---

## 0. TL;DR

Landed the four gaps Phase 2e's handoff called out as typed
emit-time errors on real adopt components. Both smoke fixtures
now walk through the transpile pipeline cleanly and emit
self-contained `.mjs` modules:

- **`wasi-nn-ort-smoke.runtime.wasm`** (15 MB `.wasm`, 27 core
  modules, 107 core-instances, 291 imports, 636 aliases) →
  transpiles to a **22 MB `.mjs`**.
- **`inflect.runtime.wasm`** (3.4 MB `.wasm`, 25 core modules,
  28 comp-instances) → transpiles to a **5 MB `.mjs`**.

Both walked to `Node.WebAssembly.compile` + a substantial number
of `WebAssembly.instantiate` calls before hitting the deferred
Phase 2g gaps at instantiation time (missing host-side bindings
and cross-scope non-scalar adapter LinkErrors).

**Test totals:** 86 → 90 (+4 in `tests/transpile.rs`:
1 shape + 1 Node round-trip + 2 adopt smoke). Full
`cargo test -p wit-js-bindgen` green. No regressions on the
13 pre-existing Phase 2c + Phase 2e transpile tests.

## 1. What landed

### 1.1 Sibling `next_child_at_depth` reset — extractor bug fix

Phase 2e's extractor `End` handler used a `+ 2` clamp that left
stale next-child counters when popping across depth. When the
walker moved from `[0, ...]` back to root and then descended into
`[1, ...]`, the depth-1 counter still held the value the [0]
subtree left it at, so nested components in [1]'s subtree got
fabricated paths that skipped past the real ordinals. On
`wasi-nn-ort-smoke.runtime.wasm` this fabricated `[1, 5, 0, 2]` as
the resolved nested-path for a comp-instance whose activating
Instantiate was really at `[1, 1, 0, 0]`.

Fix: trim `next_child_at_depth` to `path.len() + 1` on `End`
(matching the walker's `pop_counter` discipline). The pop
symmetry with the ComponentSection push at
`next_child_at_depth[depth]` guarantees a sibling ComponentSection
at the popped depth restarts its child-ordinal counter at 0.

### 1.2 Outer-aliased components — nested-component-paths accounting

`ComponentAlias::Outer { kind: Component, count, index }`
allocates a slot in THIS scope's component-index space alongside
inline nested components (the space `ComponentInstance::Instantiate`
references by `component_index`). Phase 2e only tracked inline
ComponentSection entries — outer-alias entries were silently
missed, causing every subsequent `Instantiate` in that scope to
resolve to a WRONG nested path (indices shifted by the outer-alias
count).

Fix: on `ComponentAlias::Outer { kind: Component, count, index }`,
resolve the outer scope's `nested_component_paths[index]` and
push that path onto THIS scope's `nested_component_paths`, keeping
the component-index space monotonically consistent with wire order.

### 1.3 Export-bindings allocate slots — extractor bug fix

wasmparser's validator (`add_entity` in
`crates/wasmparser/src/validator/component.rs`) pushes to `funcs`
/ `instances` / `types` for both imports AND exports — a
`ComponentExport` with `kind: Instance` allocates a new comp-inst
slot bound to the source. Phase 2e's extractor only pushed
provenance for imports; comp-inst indices in every scope with an
export section desynchronised from wasmparser's own view.

On `wasi-nn-ort-smoke.runtime.wasm`, scope `[1, 0, 0]` exports
`wasi:io/error@0.2.3` (target=1), `wasi:io/poll@0.2.3` (target=3),
`wasi:io/streams@0.2.3` (target=5) — the target indices refer to
comp-inst slots the exports ALSO allocate. Without shadow slots,
comp-inst-3 was misidentified as streams (its Instantiate ordinal)
rather than the poll export alias.

Fix: in `ComponentExportSection`, based on `entry.kind`:
- `Instance` → push new `CompInstanceProv::ExportBinding {
  source_comp_inst_index: entry.index }`
- `Func` → push `CompFuncProv::Other` (stub shadow)
- `Type` → push `CompTypeProv::Other` (stub shadow)

The `ExportBinding` variant is fully consumed downstream:
`resolve_export_of_instance`, `resolve_instance_indirection`,
`resolve_instance_indirection_wiring`, and
`resolve_typed_export_of_instance` all delegate through the
source slot on hit.

### 1.4 Instance-typed export walk — P2f.1

`resolve_export_of_instance`, on hitting
`CompInstanceProv::Instantiate(rec)`, first tries direct name
lookup in the nested's `component_exports`; on miss it falls
back to scanning every Instance-typed export in wire order and
recursively resolving `export_name` inside each. First success
wins. On failure, the error includes both the count of
attempted instance-candidates and a sample of the nested's own
exports so miswiring surfaces with a clear diagnostic.

Handles `[method]X.Y` / `[static]X.Y` / `[constructor]X` naming
without special-casing — the recursive resolver descends into
whatever comp-inst provenance the Instance-typed export ended up
with (import-chain, Instantiate, FromExports, aliased, or
ExportBinding).

### 1.5 Inline-defined resources — P2f.2

Phase 2e recorded `ComponentTypeSection` entries as
`CompTypeProv::Other` without discriminating the wasmparser
`ComponentType` variant. `resource.new`/`.rep`/`.drop` intrinsics
on inline-defined resources hit that catchall and surfaced as
`unknown provenance (defined-inline / other)`.

Additions:
- New enum variants — `CompTypeProv::DefinedInline {
  dtor_core_func_idx: Option<u32> }`,
  `CoreFuncProv::ResourceNew { resource_type_index }`,
  `CoreFuncProv::ResourceRep { resource_type_index }`.
- Extractor recognises `ComponentType::Resource { rep, dtor }`
  and both `CanonicalFunction::ResourceNew` / `ResourceRep`
  (previously silent-dropped into `_ => Other`, desynchronising
  the core-func space).
- `Wiring.inline_resource_ordinal: HashMap<(Vec<u32>, u32), u32>`
  — allocates a monotonic ordinal per (scope, type-index) pair
  in deterministic depth-sorted order at `plan_emission` time.
- New emit function `emit_inline_resource_tables_module_scope`
  emits one `const _rt_inline_<slug> = _makeResourceTable(<n>)`
  per inline resource, with `<n>` shifted past
  `imported_resources.len()` so it does not collide with the
  imported-resource `_rt_<slug>` allocation.
- `resolve_core_func_ref` for
  `ResourceDrop`/`ResourceNew`/`ResourceRep` dispatches on the
  new `ResolvedResource::{Imported, Inline}` discriminator.
  Inline drops emit `((h) => { const _e = _rscTableRemove(<t>,
  h); <dtor_call> })` — the destructor call resolves through the
  standard core-func-ref machinery when present and degrades to
  a comment when unresolvable (rather than failing transpile).

### 1.6 `ResolvedResource` discriminator + cross-scope Import walk

`resolve_resource_type` → `(ns, wit_name)` is replaced by
`resolve_resource_type_kind` → `ResolvedResource`:

```rust
enum ResolvedResource {
    Imported { ns: String, wit_name: String },
    Inline { origin_scope: Vec<u32>, origin_type_index: u32 },
}
```

Both the resource-type resolver and the instance-indirection
walker now walk out through activating-instantiate arg-source
chains transitively — so a nested-scope Import that terminates
at a `DefinedInline` resource in a sibling nested component
resolves to the correct `origin_scope + origin_type_index` (not
the intermediate Import's namespace). Critical for wac-plug'd
components where `wasi:io/streams`'s `input-stream`/`output-stream`
are DefinedInline inside the streams shim but IMPORTED at every
consumer scope.

## 2. New fixture

`tests/fixtures/wasm/92-inline-resource.wasm` (490 bytes) — a
hand-authored component that:

1. Instantiates a core module exporting `rep` (returns 42) and
   `dtor` (drops its i32 arg).
2. Defines `(type $t (resource (rep i32) (dtor (func $dtor))))`.
3. Canon-lowers all three resource intrinsics (`resource.new`,
   `resource.rep`, `resource.drop`) as core funcs.
4. Instantiates a driver core module that imports the three
   intrinsics + rep-generator, threads them through a `run`
   function (`make → new → rep → drop`), and exports the result.
5. Canon-lifts `run` and re-exports it at the component level.

Regeneration recipe added to `tests/fixtures/wat/README.md`.

## 3. Test coverage

Four new integration tests in `tests/transpile.rs`:

| Category | Test | Purpose |
|---|---|---|
| Shape | `shape_inline_resource_table_emitted` | Asserts `_rt_inline_root__t0 = _makeResourceTable(0)` + the three closure shapes (new / rep / drop with dtor invocation). Guardrails against emitting an imported-resource `[resource-drop]$root-resource` key by mistake. |
| Node round-trip | `round_trip_inline_resource_through_node` | Full compile + instantiate + `exp.run()` cycle. Asserts return value 42 (rep read-back after new + rep + drop). |
| Adopt smoke | `adopt_transpile_smoke_wasi_nn_ort` | Passing-transpile assertion on real `wasi-nn-ort-smoke.runtime.wasm`. Silently skips if the file is not present. |
| Adopt smoke | `adopt_transpile_smoke_inflect` | Passing-transpile assertion on real `inflect.runtime.wasm`, plus asserts at least one `_rt_inline_...` binding is emitted (exercises the DefinedInline path on the streams shim). Silently skips if the file is not present. |

## 4. Stretch verdict — real adopt fixtures

Both smoke fixtures transpile end-to-end this pass:

- **`wasi-nn-ort-smoke.runtime.wasm`**: transpiles to a 22 MB
  `.mjs`. Node instantiation reaches into the emitted setup and
  fails at `_wasmImports["wasi:io/error@0.2.6"]` being undefined
  — the composed component's inner scopes import `wasi:io/*` at
  `@0.2.6` but the top-level component only imports `browser:webgpu/*`
  and `wasip2:host/primitives`. Providing appropriate host bindings
  for the version-specific wasi interfaces is out of scope for the
  transpile phase; the emit shape is correct.
- **`inflect.runtime.wasm`**: transpiles to a 5 MB `.mjs`. Inline-
  resource wiring is exercised for the `input-stream`/`output-stream`
  resource types defined inside the `wasi:io/streams@0.2.3` shim
  (surfaces as `_rt_inline_s0_0__t5` / `_t6`). Node instantiation
  fails later at a `WebAssembly.instantiate` LinkError on a
  cross-scope core-func import #15 — P2f.4 territory (non-scalar
  adapter-boundary trampolines).

Both failures are **passing-transpile** results per the Phase 2f
charter: the pipeline no longer surfaces typed errors at emit
time, and the failures at runtime are attributable to either
missing JS host bindings (out-of-scope for transpile) or the
deferred adapter-trampoline work (Phase 2g P2f.4).

## 5. What Phase 2f intentionally does NOT do

Per the standing scope directive on the Phase 2f handoff:

- **P2f.3 exported resource classes** — a resource declared
  `export` in the WIT world still triggers the reject-unsupported
  hard-fail. The `[resource-new]` / `[resource-rep]` /
  `[resource-drop]` intrinsic wiring at EXPORT boundaries (as
  opposed to Phase 2f's inline INTERNAL wiring) needs the JS-side
  class wrapper + host-facing `insert<Class>` escape hatch that
  Phase 2c laid down for imported resources.
- **P2f.4 non-scalar adapter-boundary trampolines** — the
  scalar-only pass-through Phase 2e emitted is preserved. Non-
  scalar cross-scope calls surface as `WebAssembly.instantiate`
  LinkErrors (import type mismatch) at instantiation time.
- **JSPI wrapping** (`--async-imports`) — still deferred.

## 6. Commit provenance

- **wit-js-bindgen branch:** `feat/option-e-phase2f-adopt-transpile`
  (branched from `feat/option-e-phase2e-nested-components`).
- **wit-js-bindgen commit:** `ba6d253` — feat(transpile): Option E
  Phase 2f — adopt-component transpile support. Pushed to origin
  2026-08-15. Not merged to main.
- **Cognition commit:** this doc (local only per standing
  directive that cognition is local-only for the Option E arc).
- **wasm-cm changes:** none.

## 7. Phase 2g handoff — what comes next

Sequenced to close the remaining gap to functional adopt-component
inference:

1. **Non-scalar adapter-boundary trampolines (P2f.4)**
   (~200-300 LOC). Every non-scalar signature that crosses a
   wac-plug boundary between two components with different memories
   needs a JS-mediated lift-then-lower trampoline. `emit/js.rs`
   `marshal_*` helpers already carry the per-type primitive that
   both sides consume; the emitter needs to walk the
   `resolve_component_func_value` chain, detect the source/dest
   scope mismatch, and emit a trampoline per non-scalar boundary.
   Highest-risk item — wrong lifter/lowerer pairing is subtle
   memory corruption; every trampoline must reference the SAME
   per-type marshaling primitive on both sides.
2. **Exported resource classes (P2f.3)** (~200-300 LOC).
   - Per-exported-resource-type `_makeResourceTable(<scope>)` at
     module scope.
   - `[resource-new-X]` → `_rscTableCreateOwn(HANDLE_TABLES[scope],
     rep)`; `[resource-rep-X]` → `_rscTableGet(HANDLE_TABLES[scope],
     handle).rep`; `[resource-drop-X]` → `_rscTableRemove` +
     optional destructor invocation.
   - JS-side class wrapper so callers use `new resourceType(...)`
     naturally (constructor threads through `[resource-new]`
     internally).
3. **Real-adopt end-to-end instantiation.** With P2f.4 + P2f.3
   landed, both smoke fixtures should reach a runnable state.
   `wasi:cli/run.run` entry-point invocation is the next gate;
   after that, functional inference (MobileNetV2 forward pass on
   `wasi-nn-ort-smoke.runtime.wasm`; grammar inflection on
   `inflect.runtime.wasm`).
4. **JSPI wrapping** (`--async-imports`). Deferred through
   Phase 2c/2e/2f — pick up when the sync-path baseline is
   proven on real adopts.

Estimated ~500-700 LOC total for the full Phase 2g pass. P2f.4
alone should unblock cross-scope non-scalar boundaries visible on
`inflect.runtime.wasm`'s current LinkError; P2f.3 is orthogonal
(needed only when a composed component exports a resource type at
its WIT world's top level, which the current smoke fixtures do
not).

## 8. Cross-refs

**Cognition:**
- [`wasmcm-interpreter-replacement-plan.md`](wasmcm-interpreter-replacement-plan.md)
  §Option E — design frame.
- [`wasmcm-interpreter-replacement-option-e-phase2a.md`](wasmcm-interpreter-replacement-option-e-phase2a.md)
  §1.3 (cross-module wiring — now extended cross-scope + inline),
  §1.4 (handle-table coordination — Phase 2f consumes the
  scope-indexed `_makeResourceTable` primitive for inline
  resources).
- [`wasmcm-interpreter-replacement-option-e-phase2b.md`](wasmcm-interpreter-replacement-option-e-phase2b.md)
  — walker (prerequisite; nested-component structure already
  collected).
- [`wasmcm-interpreter-replacement-option-e-phase2c.md`](wasmcm-interpreter-replacement-option-e-phase2c.md)
  — orchestrator + wiring resolver (Phase 2f extends the
  resolver's alias-chain semantics).
- [`wasmcm-interpreter-replacement-option-e-phase2d.md`](wasmcm-interpreter-replacement-option-e-phase2d.md)
  — packed resource-table primitive (Phase 2f's inline-resource
  wiring consumes it).
- [`wasmcm-interpreter-replacement-option-e-phase2e.md`](wasmcm-interpreter-replacement-option-e-phase2e.md)
  §6 — Phase 2f handoff (this landing's charter).

**wit-js-bindgen** (feature branch
`feat/option-e-phase2f-adopt-transpile`):
- `src/emit/transpile.rs` — extractor bug fixes, inline-resource
  wiring, `ResolvedResource` discriminator, cross-scope Import
  walk, instance-typed export walk (this landing's primary
  artefact).
- `tests/transpile.rs` — 4 new integration tests.
- `tests/fixtures/wasm/92-inline-resource.wasm` — hand-authored
  inline-defined-resource fixture.
- `tests/fixtures/wat/92-inline-resource.wat` — WAT source +
  regeneration recipe in `tests/fixtures/wat/README.md`.
