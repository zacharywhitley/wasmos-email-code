# Option E Phase 2c — multi-module orchestrator + cross-module wiring landed in wit-js-bindgen

**Date:** 2026-08-15
**Status:** Phase 2c (orchestrator + wiring resolver + handle-table
registration) **landed** on `wit-js-bindgen` feature branch
`feat/option-e-phase2c-orchestrator` at `9f60f37` (pushed to
origin). First real emitter-integration step in the Option E arc.
Data-collection-only Phase 2b + Phase 2d primitive both now have a
consumer.
**Parent docs:**
[`wasmcm-interpreter-replacement-plan.md`](wasmcm-interpreter-replacement-plan.md)
§Option E,
[`wasmcm-interpreter-replacement-option-e-phase2a.md`](wasmcm-interpreter-replacement-option-e-phase2a.md)
§1.2 (multi-module orchestrator — this is what landed) +
§1.3 (cross-module wiring — this is what landed),
[`wasmcm-interpreter-replacement-option-e-phase2b.md`](wasmcm-interpreter-replacement-option-e-phase2b.md)
(walker, prior),
[`wasmcm-interpreter-replacement-option-e-phase2d.md`](wasmcm-interpreter-replacement-option-e-phase2d.md)
(resource-table primitive, prior).
**Scope:** wit-js-bindgen additions only. No cognition source
changes; no wasm-cm changes.

---

## 0. TL;DR

Landed a working `wit-js-bindgen transpile <component.wasm> -o
out.mjs` that produces a self-contained JS module and successfully
round-trips 4 hand-authored fixtures through Node — including:

- **Single-instance canon-lifted record** — validates the
  base-embedded module → compile → instantiate → record-lifting
  export-call round-trip.
- **Two-module cross-wiring** — module `$app` imports `env.add`
  from module `$lib`; the emitter chains the two
  `WebAssembly.instantiate` calls with the correct imports bag.
- **Canon-lowered host trampoline** — `core:from-exports` wiring
  resolves back to a `_wasmImports["$root"][name]` reference the
  caller's `imports` bag populates.
- **Imported resource type** — `_makeResourceTable(0)` scope
  registration + resource-method / resource-drop trampoline round-trip
  through Node.

Not attempted this pass per the standing scope directive: the full
`wasi-nn-ort-smoke.runtime.wasm` (27 modules / 107 instances /
MobileNetV2) is Phase 2e territory. Phase 2c validates the wiring
correctness at 1-3 module scale; Phase 2e scales the same wiring
approach to nested-component + adapter-boundary cases.

## 1. What landed

### 1.1 New emitter — `src/emit/transpile.rs` (~720 LOC)

A self-contained multi-module orchestrator. Sits alongside the
existing single-module `emit::js::emit_instantiate` (which is
untouched) rather than replacing it.

**Inputs consumed:**

- Phase 2b's `walk_component` output (`ComponentTree`) for the
  structural inventory.
- A specialized re-parse pass — Phase 2b's IR deliberately surfaces
  counts only (per `wasmcm-interpreter-replacement-option-e-phase2b.md`
  §1.1), so the transpile emitter re-runs `wasmparser` over the
  root component's sections to recover the arg-list and canon-def
  details it needs.
- `wit_parser::decoding::decode(component_bytes)` for the WIT world
  view (reuses the existing `load_wasm` machinery).

**Outputs emitted (in order):**

1. `JS_RUNTIME` — the standard string (with the Phase 2d
   `_makeResourceTable` primitive baked in).
2. Base64 decoder — inlined `_b64ToU8()` with `atob` + Node Buffer
   fallback.
3. Per-core-module base64-embedded byte blobs (one
   `const _module_bytes_N` per top-level core module).
4. Per-imported-resource `_makeResourceTable(<scope_index>)` calls
   at module scope, one per non-exported resource in `ctx.resources`
   (WIT-name-sorted, Phase 2d convention).
5. Type helpers via `emit_type_helpers` (reused from `emit/js.rs`).
6. `export async function instantiate(imports = {}) { … }` — the
   self-contained entry point. Body:
   - Populate `_wasmImports` bag with the host-facing trampolines
     (freestanding funcs + resource methods) via
     `emit_import_body` + `emit_imported_resource_binds` (both
     reused from `emit/js.rs`).
   - `await WebAssembly.compile(_module_bytes_N)` per module.
   - One `WebAssembly.instantiate` per core-instance in walk order,
     with the imports bag wired from prior instances' export bags
     per the walker's arg list.
   - Detect the primary core-instance (first canon lift's memory
     option → alias chain → source instance).
   - Emit `_exports` — reuses `emit_export_body` unchanged; that
     helper reaches for the module-scope `_memory` / `_realloc` /
     `_instance` triple which the transpile emitter sets from the
     primary instance's exports.
   - Expose `_hostResources.insert<Class>(inst)` helpers for
     constructor-less imported resources.

### 1.2 Cross-module wiring resolver

The emitter tracks provenance per slot in the top-level component's
index spaces:

| Slot | Populated by |
|---|---|
| Core-func | Aliases of core-instance-export (Func); canon `Lower`; canon `ResourceDrop`; other core-func intrinsics |
| Component-func | Component imports (Func); canon `Lift`; component-instance-export aliases (Func) |
| Component-instance | Component imports (Instance); locally-defined instances |
| Component-type | ComponentTypeSection entries; component imports (Type); component-instance-export aliases (Type) |

At `core:from-exports` emission time, the resolver walks these
provenance chains to emit the right JS reference:

- Core-func alias → `_instances[<idx>][<name>]`
- Canon-lower of a component-func Import → `_wasmImports["$root"][<name>]`
- Canon-lower of a component-func AliasedFromInstance → `_wasmImports[<ns>][<method-key>]`
- Canon `resource.drop` on an AliasedFromInstance type →
  `_wasmImports[<ns>]["[resource-drop]<name>"]`

**Silent-correctness discipline:** any provenance chain that
doesn't resolve returns a typed emit-time error (see
`resolve_core_func_ref` in `src/emit/transpile.rs`) rather than a
placeholder or best-guess reference. A wrong emit would surface as
an opaque `LinkError` at `WebAssembly.instantiate` time — the
gate keeps that from happening.

### 1.3 Handle-table registration (Phase 2d wiring)

Per Phase 2a §1.4 + Phase 2d landing: one
`_makeResourceTable(<scope>)` call per non-exported resource in
`ctx.resources`, scope indices assigned 0..N in WIT-name-sorted
order. The flat `_ht_<slug>` companion (from
`emit_resource_handle_tables_module_scope` in `emit/js.rs`) is what
the resource-method trampolines actually reach for in Phase 2c;
the packed table's own/borrow discipline goes live in Phase 2e
when `wac-plug` adapter-boundary wiring lands.

### 1.4 Reuse of the single-module lane

Six `emit/js.rs` helpers went from `fn` to `pub(crate) fn` to be
shared with the transpile emitter:

- `emit_type_helpers` — per-crossing `_lift_*` / `_lower_*` per WIT
  type constructor
- `emit_import_body` — host-side trampoline lift → JS-call → lower
- `emit_export_body` — export-side lower → wasm-call → lift
- `emit_imported_resource_binds` — imported-resource class trampolines
  (constructor / method / static / resource-drop)
- `js_string` — JS string literal escaping
- `suspending_wrap` — JSPI wrap helper (not consumed by transpile
  in v0.1)

## 2. Test coverage

Nine new integration tests in `tests/transpile.rs`:

| Category | Tests |
|---|---|
| Shape assertions | 4 (single-module, cross-module, canon-lowered trampoline, imported-resource) |
| Node round-trip | 4 (all four fixtures driven end-to-end) |
| Guardrail | 1 (transpile rejects bare core-module bytes) |

Total wit-js-bindgen tests: 83 → 94 (+11: 9 transpile + 2 base64
unit inside `transpile.rs`). Full `cargo test -p wit-js-bindgen`
green.

## 3. Hand-authored fixtures

Committed to `tests/fixtures/wasm/{80,81,82}-*.wasm` alongside WAT
sources in `tests/fixtures/wat/` (with a README describing
regeneration):

- `80-two-modules.wasm` (387 bytes) — 2 core modules, cross-module
  wiring
- `81-host-imported.wasm` (322 bytes) — canon-lowered host trampoline
- `82-imported-resource.wasm` (1223 bytes) — imported resource type,
  built via `wasm-tools component embed` + `new` from WIT + core WAT

## 4. What Phase 2c intentionally does NOT do

Per the standing scope directive on the Phase 2c handoff:

- **Nested-component wiring** — only root-scope handled. A canon
  lower referencing a component-func aliased in from a nested
  component instance surfaces as a typed error at emit time.
- **Exported resource types** — a resource declared `export` in the
  WIT world triggers a hard emit-time error pointing to Phase 2e
  (`[resource-new]` / `[resource-rep]` intrinsic wiring at export
  boundaries needs a separate design pass).
- **Non-func `core:from-exports` sorts** — Phase 2c handles funcs
  only. Table / memory / global / tag sorts need the per-sort
  index-space threading Phase 2e adds.
- **`--async-imports` JSPI wrapping** — deferred; the transpile
  emitter rejects the flag up front.
- **Adapter-boundary handle-scope translation** between distinct
  sub-components — Phase 2e wiring resolver.
- **The full `wasi-nn-ort-smoke.runtime.wasm` end-to-end** — 27 core
  modules / 107 instances / MobileNetV2. Phase 2c's wiring shape is
  compatible with that scale, but exercising the nested-component
  handling + adapter-boundary translation is Phase 2e work.

## 5. Phase 2e handoff — what comes next

The scope calls for extending Phase 2c to cover the full smoke
fixture:

1. **Nested-component wiring** — walker already carries
   `component_path` for every artefact; transpile needs to emit one
   `_wasmImports` bag + `_instances` slot family per nested-component
   depth, and the `core:from-exports` resolver must handle sortidx
   references that reach across depth.
2. **Adapter-boundary handle-scope translation** — `wac-plug`
   adapters between sub-components hand handles across scopes; the
   packed `_makeResourceTable`'s scope-index registration is
   ready-to-consume infrastructure, but the emit-time resolver needs
   to know which adapter crossing needs a scope-translating
   trampoline vs a pass-through.
3. **Exported resource types** — `[resource-new]` / `[resource-rep]`
   / `[resource-drop]` intrinsic wiring at export boundaries. This
   is the biggest single missing piece — the current emitter rejects
   exported resources at the gate.
4. **Non-func `core:from-exports` sorts** — table / memory / global
   / tag sortidx threading through the wiring resolver.

Calendar-wise: the walker + primitives + orchestrator landing arc
(2b + 2c + 2d) totals ~2000 LOC actual (walker 600, primitive 90,
transpile 720, tests ~500). Phase 2a §5 upper-bound estimate was
2200-2850 for the full E2 arc — Phase 2e closes the remaining
~200-700 LOC (nested-component + adapter + exported-resource
wiring).

## 6. Commit provenance

- **wit-js-bindgen branch:** `feat/option-e-phase2c-orchestrator`
- **wit-js-bindgen commit:** `9f60f37` (pushed to origin
  2026-08-15). Not merged to main — awaiting Phase 2e signoff
  before opening a PR that combines the 2b/2c/2d/2e arc.
- **Cognition commit:** this doc (local only per standing
  directive).
- **wasm-cm changes:** none.

## 7. Cross-refs

**Cognition:**
- [`wasmcm-interpreter-replacement-plan.md`](wasmcm-interpreter-replacement-plan.md)
  §Option E — design frame; §6 Sequenced phases E1-E5.
- [`wasmcm-interpreter-replacement-option-e-phase2a.md`](wasmcm-interpreter-replacement-option-e-phase2a.md)
  §1.2 (orchestrator scope), §1.3 (wiring scope), §5.3
  (competitiveness bar).
- [`wasmcm-interpreter-replacement-option-e-phase2b.md`](wasmcm-interpreter-replacement-option-e-phase2b.md)
  — walker (prerequisite).
- [`wasmcm-interpreter-replacement-option-e-phase2d.md`](wasmcm-interpreter-replacement-option-e-phase2d.md)
  — resource-table primitive (prerequisite).

**wit-js-bindgen** (feature branch `feat/option-e-phase2c-orchestrator`):
- `src/emit/transpile.rs` — the multi-module orchestrator + wiring
  resolver (this landing's primary artefact).
- `src/emit/js.rs` — `pub(crate)` promotions for the six shared
  helpers.
- `src/main.rs` — `transpile` CLI subcommand.
- `src/lib.rs` — `transpile_component` library entry.
- `tests/transpile.rs` — 9 new integration tests.
- `tests/fixtures/wasm/{80,81,82}-*.wasm` + `tests/fixtures/wat/`
  hand-authored fixtures + regeneration README.
