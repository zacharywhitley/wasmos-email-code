# Option E Phase 2a — inspect findings + calibration + refined ceiling

**Date:** 2026-08-13
**Status:** Phase 2a (inspect) complete + calibration attempted +
ceiling refined. No production-path code changes landed. No changes
to wit-js-bindgen or wasm-cm.
**Follow-up:** Phase 2b (walker + inspect CLI) has since landed
upstream in wit-js-bindgen at commit
[`fdbe40e`](https://github.com/tegmentum/wit-js-bindgen/commit/fdbe40e203599678d71b393765c3c1b18d80e861)
— see
[`wasmcm-interpreter-replacement-option-e-phase2b.md`](wasmcm-interpreter-replacement-option-e-phase2b.md).
Phase 2c (emitter) still gated behind the low-load calibration
bench in §3.2.
**Parent docs:**
[`wasmcm-interpreter-replacement-plan.md`](wasmcm-interpreter-replacement-plan.md)
§Option E,
[`wasmcm-interpreter-replacement-option-e-phase1.md`](wasmcm-interpreter-replacement-option-e-phase1.md)
§5 (handoff) + §2.1 (E2a-E2e sub-phases).
**Scope:** wit-js-bindgen (`~/git/wit-js-bindgen/`) internals audit
+ jco output structural walk + calibration attempt + refined ceiling
estimate under current cognition baselines.

---

## 0. TL;DR

**E2a-inspect verdict:** the four Phase 2 focus areas (component-tree
walker, multi-module orchestrator, canonical-ABI cross-module wiring,
handle-table coordination) are all *additions* to wit-js-bindgen —
none of them exist there today.

- **Component-tree walker: 0 LOC exists.** wit-js-bindgen has no
  `wasmparser` dep. The pattern to copy lives in
  `wasm-cm/crates/wasmcm-decompose/src/lib.rs` L340-429
  (`Parser::new(0).parse_all(...)` iterating `Payload::` variants).
  Phase 2b adds ~300-450 LOC + a `wasmparser` Cargo dep.
- **Multi-module orchestrator: 0 LOC exists.** `emit/js.rs`
  `emit_instantiate` (L577-746) emits *one* `WebAssembly.instantiate`
  call over *one* module against the world-declared imports. A
  composed component (see §1.3) has 27 core modules and 107 core
  instances — orders of magnitude beyond the current emitter. Phase
  2b adds ~500-700 LOC of orchestrator + adapter-embedding logic.
- **Canonical-ABI cross-module wiring: partially reusable.** The
  per-boundary marshaling primitives in `emit/js.rs` (L241-576 for
  lift/lower helpers per WIT type constructor, L577+ for import/
  export shim emission) work per-crossing and can be composed at
  each seam. What's missing is the *wiring* — for each interface a
  core module imports, resolving where the export comes from
  (another core module's export? a host-provided trampoline? a
  wac-plug-inserted adapter?) and emitting the correct
  `{iface: {method: <ref>}}` binding block. Phase 2b adds
  ~400-600 LOC of wiring + resolver logic.
- **Handle-table coordination: primitive exists, cross-module
  layout does not.** `marshal.rs` L86-108 gives a flat
  `_makeHandleTable()` (slot 0 sentinel, free-list). jco's output
  (see §1.5) uses a packed `[scope | T_FLAG, rep | T_FLAG]` layout
  with per-resource-type `handleTableN` + `captureTableN` + a
  global `HANDLE_TABLES[]` index. The wit-js-bindgen primitive
  cannot represent `own`/`borrow` scope correctly across nested
  component boundaries. Phase 2b either extends the primitive or
  adopts jco's packed layout — ~150-250 LOC.

**Calibration verdict:** NOT executed this pass. Load-avg during
the bench window was **135.75 / 110.23 / 76.28** (`uptime`
2026-08-13 21:44 PDT) — 27×/22×/15× the ≤5 target that
`perf-mitigation-plan.md` §Current baselines documents as the
G5-discipline floor. Any timing under this contention is noise-
dominated and would falsely inflate the jco baseline (whose 187 ms
reference was recorded under low load, methodology unclear). Per
G5 (`perf-prediction-patterns.md`) load-band re-verification must
land at ≤5 to be interpretable. Deferred to a future pass at a
low-load window. The refined ceiling in §5 uses the historical 187
ms number *with its known caveats* and reasons about the ratio
against the current baselines documented as of 2026-08-12.

**Refined ceiling (from historical numbers, calibration not
executed):** ~**2.0-2.6× warm-inference reduction** (from cognition
ORT adopt's ~381-480 ms current warm median down to ~187 ms if jco's
per-crossing cost holds up under current methodology). This lands
at the **low end** of the parent-plan §Option E's 1.9-7.5×
projection, and well below the pre-adopt-era 7.5× number derived
from `ort-session-run-1.94s-investigation.md` L796 (187 ms vs 1912
ms — but 1912 ms was pre-Option-B; current baseline is ~381-480
ms). The 7.5× number **has already compressed to ~2.6×** just by
the Option-B/R3-Lower arc collapsing 1912 → 480 ms.

**Recommendation:** Phase 2 should NOT proceed on the assumption
that Option E closes the JS-competitiveness gap. At the projected
187 ms ceiling cognition would still be **~25× behind ORT Web
warm-in-process** (7.6 ms) and **~2.2× behind ORT Web subprocess-
per-iter** (85.5 ms). The ~2-2.6× reduction is material but *not
transformative*. The 7-12 week / 2650-3250 LOC investment is a
correct engineering decision only if the competitiveness bar is
"subprocess-per-iter parity with ORT Web," not "warm-in-process
parity." §5 walks the decision.

---

## 1. E2a inspect — four focus areas

### 1.1 Component-tree walker

**What EXISTS today (wit-js-bindgen):** **nothing.** wit-js-bindgen
consumes WIT text or a `.wasm` package via `wit-parser` (see
`src/lib.rs` L33-67 `load_wit` / `load_wasm` — the latter calls
`wit_parser::decoding::decode` which surfaces the WIT-level shape,
NOT the core-module tree). The `Cargo.toml` dep set is `wit-parser`
+ `clap` + `anyhow` + `heck` + `indexmap` — no `wasmparser`.

The `Ctx::build_with` builder in `src/emit/mod.rs` L131-197 walks
world `imports` / `exports` and collects `IfaceGroup` + type-closure
+ `ResourceInfo` per WIT surface. Every emitter (`consumer`,
`implementer`, `runtime-guest`) operates on this WIT-level view. No
emitter today opens up the composed component's byte tree.

**What exists in wasm-cm to model on:** `wasm-cm/crates/wasmcm-
decompose/src/lib.rs` L340-429 has the reference section walk:

```rust
for payload in Parser::new(0).parse_all(component_bytes) {
    let payload = payload?;
    match payload {
        Payload::Version { encoding, .. } => { ... nested-component depth track ... }
        Payload::ComponentSection { .. } => { component_path.push(child_ord) }
        Payload::End(_) => { component_path.pop() }
        Payload::ModuleSection { unchecked_range, .. } => {
            // Extract SHA-256'd raw module bytes at unchecked_range.
        }
        _ => {}
    }
}
```

The `Decomposed` output carries every core module with its
`component_path` (nested-component depth stack) + `index_in_component`
(so a module inside a sub-component keeps its enclosing index space).
This is exactly the shape Phase 2's `inspect` command needs.

**What Phase 2b ADDS:**
- **Component walker + inspect command** (~300-450 LOC in
  `src/component/inspect.rs` or `src/emit/inspect.rs`). Extends the
  wasmcm-decompose walk to also collect:
  - `Payload::ComponentInstanceSection` — instantiation records
    (which module instance imports what).
  - `Payload::ComponentAliasSection` — how core exports get lifted
    to component-level (alias `core-export` / `outer-core-export`
    is the canonical-ABI bridge in wac-plug output).
  - `Payload::ComponentImportSection` / `ComponentExportSection` —
    the top-level WIT surface (which the WIT resolver already
    knows, but needs cross-referencing against the core structure).
  - `Payload::CoreInstanceSection` — how each core module gets
    instantiated with its import list.
  - Byte range + SHA-256 per core module (like wasmcm-decompose)
    for dedup during emission.
- **`wit-js-bindgen inspect <component.wasm>` CLI subcommand**
  (~50 LOC in `src/main.rs`) printing the structural inventory
  the walker builds.
- **Cargo dep add**: `wasmparser = "0.254"` (matching wit-parser's
  transitive dep pin — wit-parser 0.254 already pulls wasmparser
  0.254). No new indirect dep footprint.

**Estimated LOC**: 300-450 (walker + inspect command + tests).

**Risk factors:**
- **Nested-component depth**: composed components go multiple
  levels deep (see §1.3 — `wasi-nn-ort-smoke.runtime.wasm` shows
  `$main` / `$wit-component-shim-module` / `$wit-component-fixup`
  triples nested inside several sub-components). The depth-tracker
  in wasmcm-decompose is a heuristic (comment L358-364: "we don't
  know the child's real index yet without a full component
  parser; approximate...") — Phase 2b needs a real component-index
  tracker, not a heuristic, because the emitted JS must reference
  the exact instance-index for each `core-export` alias.
- **`Payload::ComponentInstanceSection` variants**: wasmparser
  surfaces `ComponentInstance::Instantiate` (component
  instantiation with `imports` list) and
  `ComponentInstance::FromExports` (interface-typed value assembled
  from exports of another component). Both must be handled — the
  fixup-adapter sub-components use `FromExports` heavily.
- **Wac-plug adapter modules**: 27 core modules in the smoke
  fixture (§1.3) — many are wac-generated adapters, not source
  code. Phase 2b consumes them as opaque byte blobs (§2.2 R-E2.2:
  no re-emission, per the Phase 1 doc).

---

### 1.2 Multi-module orchestrator

**What EXISTS today:** the single-module orchestrator in
`src/emit/js.rs` `emit_instantiate` (L577-746). Its exact shape:

```rust
export async function instantiate(module, imports = {}, extraImports = {}) {
    module = _resolveModule(module);
    if (module && typeof module.then === "function") module = await module;
    let _memory, _realloc, _instance;
    const _wasmImports = {};
    _wasmImports["$root"] = {};
    // ... per world-import: wrap JS handler with lift/lower, install into _wasmImports[ns][name]
    for (const _mod in extraImports) { ... merge ... }
    const _instance_ = await WebAssembly.instantiate(module, _wasmImports);
    _instance = _instance_;
    _memory = _instance.exports.memory;
    _realloc = _instance.exports.cabi_realloc || _instance.exports.realloc;
    // ... exported resource classes emitted here (close over _instance) ...
    const _exports = {};
    // ... per world-export: wrap _instance.exports[name] with lift/lower, install into _exports
    return _exports;
}
```

Key assumptions this emitter bakes in:
1. **Exactly one core module**, passed as the `module` param.
2. **Exactly one `_memory` + `_realloc`**, shared across every
   crossing.
3. **Imports are keyed by WIT-namespace strings** (`"wasi:io/streams"`,
   `"$root"`) — no adapter-module or core-instance indirection.
4. **Exports are looked up as `_instance.exports[wit_name]`** — the
   flat WIT-name-to-core-export mapping is what a jco-decomposed
   single core module preserves.

Every one of those assumptions breaks for a composed component:
1. 27 core modules (§1.3), not 1.
2. Each core module has its own `memory` + `cabi_realloc` — the
   canonical-ABI adapters between them handle the memory
   translation. There is no "global `_memory`" in a composed
   component.
3. Imports are keyed by core-module-instance-index; the WIT
   namespace only appears at the *component* boundary (the outer
   wrapping), not at each core instantiation.
4. Component-level exports are `alias core-export instance N func M`
   — a two-step indirection through the core-instance index space.

**What jco emits for the same shape** (see §1.5 for the walk of
`scratchpad/jco-out/ort_mnv2.js` L21451+): a generator function
`$init` that:
1. `fetchCompile` the primary core module (external URL, since it's
   ~14 MB).
2. `base64Compile` the small adapter core modules (module1, module2
   — each ~2 KB) inline as base64.
3. Yield `instantiateCore(module1)` for the adapter first, capturing
   its exports as `exports0`.
4. Pre-bind per-import trampolines using resource-scoped `symbolCabiLower`
   with the appropriate `handleTableN` list: e.g.
   `trampoline2 = Buffer.prototype.destroy[symbolCabiLower]({ resourceTables: [handleTable2] })`.
5. Yield `instantiateCore(module0, { <iface>: { <method>: <trampoline_or_exportN[X]> } })`
   — the imports object is per-core-module, keyed by the *WIT
   interface* the core module imports (e.g. `'browser:webgpu/gpu@0.9.0'`).
6. Continue yielding `instantiateCore(module2, ...)` for fixup
   modules that patch adapter tables.

**What Phase 2b ADDS:**
- **Multi-module orchestrator emitter** in `src/emit/transpile.rs`
  or `src/emit/multi_module.rs`. Walks the component-tree output
  from §1.1 and emits a JS async function that:
  - Loads each core module (external fetch for the big ones,
    base64-inlined `WebAssembly.compile` for adapters ≤ ~8 KB).
  - Instantiates in *dependency order* per the
    `ComponentInstanceSection` walk (topologically sorted).
  - Wires each core-instance's imports to either (a) another
    core-instance's export, (b) a pre-bound host trampoline
    (§1.3 / §1.5 pattern), or (c) an adapter trampoline synthesized
    from the WIT signature via the reusable `emit/js.rs`
    per-crossing helpers.
- **Per-core-module lift/lower context**: since each core module
  owns its own `memory` + `cabi_realloc`, the emitter must scope
  its `_lift_*` / `_lower_*` primitives per instance, not per
  module scope. This changes the emission pattern in
  `emit/js.rs` (whose current primitives are module-scoped).
- **Adapter module inlining**: emit `base64Compile(...)` for
  small adapter modules from the component walk; emit
  `WebAssembly.compileStreaming(fetch(...))` for large primary
  modules. Threshold TBD in E2b (jco's threshold appears to be
  ~8 KB — modules ≤ that go base64-inline; larger ones go external
  fetch).

**Estimated LOC**: 500-700 (orchestrator + dependency-order
resolver + adapter-inlining logic + tests). Overlaps the
`transpile.rs` estimate in Phase 1 §2.1 E2b (800-1100 LOC).

**Risk factors:**
- **Dependency order**: `wac-plug` may emit instances in a
  non-topological order; the emitter must re-sort. Cycle
  detection needed for the corner case where two modules import
  from each other via adapter shims.
- **Circular adapter-shim pattern**: `$main` / `$wit-component-shim-
  module` / `$wit-component-fixup` (§1.3) is a known
  wit-component idiom where the shim provides an empty
  function-table, main gets instantiated using it, then fixup
  patches the table with pointers into main's exports. The
  orchestrator must recognize + emit the correct sequence
  (`instantiate(shim, {})` → `instantiate(main, { shim-provided })`
  → `instantiate(fixup, { main })` → mutate shim's table). This
  is documented in wit-component's source but subtle to
  reproduce.
- **`ComponentInstance::FromExports`**: assembling an interface-
  typed value from exports of another sub-component (as opposed
  to instantiating a core module) has no direct core-instance
  equivalent — it produces a virtual instance handled at the
  component level. The emitter can either fold these into
  per-crossing lift/lower helpers or emit a virtual-instance
  helper object.

---

### 1.3 Canonical-ABI cross-module wiring

**What EXISTS today:** the per-boundary marshaling primitives in
`src/emit/js.rs`:
- `emit_type_helpers` (L81-124) emits `_lift_<name>` /
  `_lower_<name>` per WIT type constructor in the world's type
  closure: record, tuple, enum, flags, variant, option, result,
  list. All work against the current-scope `_memory` + `_realloc`.
- `emit_prim_string_helpers` (L241-256) emits
  `_lift_prim_string` / `_lower_prim_string` for the `string` base
  case.
- `emit_flat_lower` / `emit_flat_lift` (L1007+) handle the direct-
  return vs indirect-return canonical-ABI convention.
- `emit_import_body` (called from `emit_instantiate` at L600) wires
  a JS handler into the `_wasmImports` bag: lifts each param via
  the appropriate `_lift_*` helper, calls the JS handler, lowers
  the result via `_lower_*`.
- `emit_export_body` (called from `emit_instantiate` at L665) wires
  a JS caller against `_instance.exports[wit_name]`: lowers each
  arg, invokes the wasm export, lifts the result.

**All of this operates on the module-scope `_memory` + `_realloc`
closure captures.** A composed component has one per core module —
the primitives themselves work, but the closure-capture pattern
does not compose across module boundaries.

**Concrete example of the cross-module wiring problem**
(from the smoke fixture `wasi-nn-ort-smoke.runtime.wasm` §1.3):
- The ORT core module imports
  `browser:webgpu/gpu@0.9.0#[method]buffer.map-async`.
- That import is satisfied by a wac-plug adapter core module
  which itself imports `browser:webgpu/gpu@0.9.0#[method]buffer.map-async`
  from the *component-level* import.
- The component-level import is satisfied by the host — cognition's
  `browser-webgpu-host` runtime binding.

Phase 2b's emitter must walk this chain and emit:
1. A JS trampoline for the host-side `buffer.map-async` (this is
   `_lower_*` for the JS-side wrapper's params + `_lift_*` for the
   result, per the existing `emit_import_body`).
2. The adapter core module's imports object with a reference to
   trampoline #1 for the `[method]buffer.map-async` slot.
3. The ORT core module's imports object with a reference to the
   adapter core module's *export* for `[method]buffer.map-async`
   (which the adapter re-exports so the ORT module sees a
   canonical-ABI-clean version, memory-translated).

The existing per-crossing helpers do the encoding math correctly.
The wiring — the *plumbing* of "which core-instance export goes
into which core-instance import" — does not exist.

**What Phase 2b ADDS:**
- **Cross-module wiring resolver** (~200-300 LOC in
  `src/component/wiring.rs`): given the component-tree walk
  output, produces a directed graph of `(core_instance_idx, import_key)
  → (core_instance_idx, export_name) | (host_trampoline_idx)`. The
  orchestrator (§1.2) consumes this graph to emit the correct
  `imports` object per `instantiateCore` call.
- **Per-crossing scoped lift/lower**: adapt `emit_type_helpers` to
  accept a memory-index parameter so cross-module marshaling knows
  which `_memory` closure to reach into. wac-plug adapter modules
  do most of the cross-memory translation, but not all — some
  types cross without an adapter and need per-instance-scoped
  primitives. ~100-200 LOC of `emit/js.rs` refactoring.
- **Trampoline pre-binding**: emit the
  `trampolineN = <JsSymbol>.prototype.<method>[symbolCabiLower]({
  resourceTables: [handleTableM, ...] })` pattern jco uses for
  host-provided resource methods. Requires the resolver to know
  which host classes back which WIT resources. ~100-150 LOC.

**Estimated LOC**: 400-600.

**Risk factors:**
- **Wac-plug's adapter shape is not stable across versions**: the
  smoke fixture was composed with wit-component 0.246.2 (visible
  in the base64 module producers section — see `producers`
  metadata in the jco module1/module2 payloads §1.5). The
  emitter must tolerate future wit-component adapter-shape
  changes. Mitigation: consume adapter modules as opaque byte
  blobs and only wire their imports/exports by the component-
  level `Alias` / `Import` records.
- **`symbolCabiLower` protocol**: jco uses `Symbol.for('cabiLower')`
  as the extension point for host classes to provide a
  resource-aware trampoline. The wasmos-browser host lane doesn't
  use this protocol today — it uses the runtime-guest driver's
  `registerRouter(providerHandle, cb)` pattern instead. Phase 2b
  needs to invent (or copy from jco) the mechanism for cognition's
  host handlers to declare their trampoline shape. This is
  wasmos-host territory, not wit-js-bindgen territory — coordinate
  with wasmos-browser package.

---

### 1.4 Handle-table coordination

**What EXISTS today:**
- `src/marshal.rs` L86-108 — inlined `_makeHandleTable()`:
  ```js
  function _makeHandleTable() {
      const slots = [null];
      const free = [];
      return {
          insert(v) { ... slots.push(v); return slots.length - 1; },
          get(i)    { return slots[i]; },
          remove(i) { slots[i] = null; free.push(i); return v; },
      };
  }
  ```
- `src/marshal.rs` L116-118 — module-scope tables for the async
  primitives:
  ```js
  const _futureTable = _makeHandleTable();
  const _streamTable = _makeHandleTable();
  const _errCtxTable = _makeHandleTable();
  ```
- `src/emit/js.rs` L133-144 — per-imported-resource handle-table
  at module scope: `const _ht_<slug> = _makeHandleTable();`
- `src/emit/js.rs` L622-627, L957+ — per-resource operations
  (`insert`, `remove`, `get`) called at import/export shim
  boundaries.

**What this primitive does NOT model:**
- `own` vs `borrow` semantics — the flat handle table gives every
  slot the same shape; there's no distinction between an owned
  handle (guest is responsible for drop) and a borrowed one (host
  retains ownership).
- **Scope-based validity** — canonical ABI defines resource
  scopes so a borrowed handle is invalid outside its enclosing
  call-frame. The flat table has no scope concept.
- **Rep-vs-handle distinction** — canonical ABI splits the guest-
  visible handle (an opaque u32) from the "rep" (the true
  guest-side allocation index). The flat table returns the slot
  index as both handle and rep — fine for single-module, wrong
  when a handle passes through two component boundaries with
  different scopes.

**What jco emits** (from `scratchpad/jco-out/ort_mnv2.js`
L2227-2252, L4287-4383):

```js
const T_FLAG = 1 << 30;                 // "owned" bit marker

function rscTableCreateOwn(table, rep) {
    const free = table[0] & ~T_FLAG;
    if (free === 0) { table.push(rep | T_FLAG); return (table.length >> 1) - 1; }
    // else re-use free slot
    table[(free << 1) + 1] = rep | T_FLAG;
    ...
}

// One table per resource type, packed [scope|T_FLAG, rep|T_FLAG] pairs.
const handleTable2 = [T_FLAG, 0];       // "buffer" resource
handleTable2._createdReps = new Set();
const captureTable2 = new Map();
let captureCnt2 = 0;
HANDLE_TABLES[2] = handleTable2;
```

Every resource type gets:
- A packed `handleTableN` array (`[scope|T_FLAG, rep|T_FLAG]` pairs).
- A `captureTableN` map (rep → wrapper object) for JS-side
  identity preservation.
- A `_createdReps` set for tracking guest-created reps.
- Registration in a global `HANDLE_TABLES[]` so cross-boundary
  operations can find the right table by scope-index.

Owned handles get the `T_FLAG` bit set; borrowed handles do not.
`rscTableCreateOwn` / `rscTableRemove` (L2244-2252) enforce the
distinction.

**What Phase 2b ADDS:**
- **Packed handle-table primitive** in `marshal.rs` (replacing or
  augmenting the flat `_makeHandleTable`). Either:
  - **Option (a)**: extend the flat table with `T_FLAG` /
    scope-tracking, keep the API surface backward-compatible.
    Risk: changing the primitive touches consumer + runtime-guest
    emitters that already use it.
  - **Option (b)**: add a parallel `_makeResourceTable()` primitive
    with the packed layout, used only by the transpile emitter.
    Consumer + runtime-guest keep the flat table for their
    single-module lane. Recommend (b) — less blast radius.
- **Per-resource-type scope-index registration** — the emitter
  assigns each resource type a stable scope-index (matching jco's
  `HANDLE_TABLES[N]` convention) at emission time. The wiring
  resolver (§1.3) uses these indices when emitting per-import
  trampolines.
- **JS-side identity preservation** — the capture-table pattern
  (WeakMap-based, rep → wrapper) so a resource passed to guest
  then received back is the same JS object. Currently absent from
  `_makeHandleTable`.
- **Cross-module handle scope** — when a handle crosses a wac-
  plug adapter, its scope changes (adapter is a distinct
  component). The lift/lower helpers must translate handle
  values across scopes. This is the subtle piece Phase 1 §R-E2.3
  flags — jco does this correctly; wit-js-bindgen has no
  primitive for it today.

**Estimated LOC**: 150-250 (marshal primitive + emitter wiring +
tests).

**Risk factors:**
- **Silent-correctness failure mode**: a wrong own/borrow bit
  produces guest-side use-after-free (guest drops a handle it
  should have borrowed; host still uses it) with no crash — just
  data corruption. jco's `T_FLAG` bit-marking is the reference
  discipline. Any Phase 2b implementation needs the same discipline
  or an equivalent, with fuzz coverage at the per-shape gate (§3
  of Phase 1 doc).
- **JS identity preservation**: without the capture-table pattern,
  the guest hands JS a resource wrapper, JS passes it back to
  the guest, the guest sees a different JS object (with the same
  underlying handle). Some host code may check identity — the
  capture-table breaks the identity-loss silently. Not a
  correctness bug per canonical ABI (which is nominal, not
  identity), but a behavioral shift the wasi-polyfill code may
  or may not tolerate.
- **Coordination with WebGPU host**: cognition's WebGPU host binds
  `Device` / `Buffer` / `Adapter` as JS classes. Phase 2b's
  handle-table must accept these directly (jco pattern:
  `X.prototype.method[symbolCabiLower]` extension) — otherwise
  Dawn objects would be double-wrapped in Phase 2b's own
  resource classes on each crossing. This is where the wasmos-
  host coordination in §1.3 R-E2.3 becomes concrete: the host
  packages need to opt into the resource-table protocol Phase 2b
  emits.

---

## 2. Composed-component structural walk

### 2.1 Fixture: `wasi-nn-ort-smoke.runtime.wasm`

Measured 2026-08-13 via
`wasm-tools print --skeleton target/wasm32-wasip1/release/wasi-nn-ort-smoke.runtime.wasm`
(size: 15.0 MB, mtime 2026-08-13 05:32):

| Metric | Count |
|---|---:|
| Top-level component imports | 3 |
| Top-level component exports | 2 |
| Core modules (all nesting depths) | 27 |
| Core instances | 107 |

**Top-level component imports:**
- `browser:webgpu/types@0.9.0` (an instance)
- `browser:webgpu/gpu@0.9.0` (an instance — the WebGPU host binding)
- `wasip2:host/primitives@0.1.0` (an instance — cognition's host
  primitives)

**Top-level component exports:**
- `tegmentum:wasi-nn-ort-mobilenet-smoke/tester` (the smoke's own
  interface)
- `wasi:cli/run@0.2.3` (the `run` entry for `wasi:cli/command`)

**Nested-component core-module pattern:** the `wasm-tools print`
output shows the recurring `$main` / `$wit-component-shim-module` /
`$wit-component-fixup` triple inside each sub-component. Each
triple is:
1. `$main` — the source-authored core module (Rust `cargo-component`
   output).
2. `$wit-component-shim-module` — an empty function-table placeholder
   the source module gets instantiated against.
3. `$wit-component-fixup` — a small module that patches the shim's
   function-table with pointers into main's actual exports, closing
   the circular-dependency loop.

Phase 2b's orchestrator (§1.2) must recognize + emit this
three-step instantiation pattern.

### 2.2 Comparison to jco output shape

`scratchpad/jco-out/ort_mnv2.js` for a *different* fixture (an
earlier `ort_mnv2` variant, ~14.2 MB core wasm) shows the same
composed-component shape reduced to:
- **3 core modules** in the emitter's `$init` (module0 =
  fetched-external, module1 + module2 = base64-inlined adapters
  ~2 KB each).
- **~40+ pre-bound `trampolineN` variables** — one per host-
  provided function or resource method.
- **~10 imported interface bags** — one per `browser:webgpu/gpu`,
  `wasi:cli/*`, `wasi:filesystem/*`, `wasi:io/*`, etc.

The mismatch — 27 core modules in the wasm-tools view vs 3 in the
jco output — is because jco's transpiler *pre-inlines* most of the
nested-component structure at build time, producing a flat
"one main + a few adapters" view. Phase 2b has two options:

- **Option (α)**: mimic jco's flattening. Requires a full
  component-model compiler; ~3-5× the LOC estimate above.
- **Option (β)**: emit one `instantiateCore` per core module in
  the wasm-tools view, preserving the nested structure. Matches
  wac-plug's output shape 1:1; simpler emitter but more per-boot
  work (27 wasm instantiations instead of 3).

Recommend **(β)** for Phase 2b. The per-instantiation overhead on
V8 is single-digit milliseconds each (the 27 sub-modules are
mostly tiny adapters); the ~2× overall boot-time cost buys a much
simpler emitter that can be built in the 7-12 week budget.

---

## 3. E2a-calibration — attempt + deferral

### 3.1 Attempt

Per Phase 1 §5 handoff, the day-3 calibration bench was to
reproduce the pre-adopt jco baseline (187 ms Session.Run, per
`ort-session-run-1.94s-investigation.md` L796) under current
methodology and compare against the current cognition adopt (~480
ms warm inference median) + current ORT Web (7.6 ms warm-in-process).

**Load-avg stamp at bench window:** `uptime` = `21:44  up 6 days,
12:39, 14 users, load averages: 135.75 110.23 76.28`.

**G5 gate:** the ≤5 load-avg target documented in
`perf-mitigation-plan.md` §Current baselines and enforced across
every prior mitigation-arc bench is **27× exceeded** (135.75 / 5).
No bench under this contention would be interpretable — the 25×
load-sensitivity multiplier documented at
`perf-mitigation-plan.md` L92-102 puts the noise floor at
~10-25× the signal in this load band.

**Deferral rationale:** running the jco output at
`scratchpad/jco-out/ort_mnv2.js` (14.2 MB main core module +
21,846 LOC JS + preview2-shim + browser:webgpu binding) under this
load would produce a number that could be anywhere in 187 ms ±
5000 ms. That's not a calibration; that's noise. Better to defer
than to publish a number that misleads Phase 2's go/no-go
decision.

### 3.2 What a calibration would look like (for the next low-load pass)

**Preconditions:**
- Load-avg 1m ≤ 5 for the full bench window (record via `uptime |
  tee -a bench-log` before/during/after per §Current baselines
  discipline).
- `sudo purge` executed to drop the FS + inode cache (matched
  cold-start with the 2026-08-13 combined R3-Lower baseline).
- Node 26.5 (matches the current cognition baseline record).
- Same MobileNetV2 fixture: `mobilenetv2.ort` + `mobilenetv2_sample.bin`
  under `~/git/onnxruntime-wasm/tests/fixtures/`.

**Runner shape** (paralleling
`scripts/bench-wasi-nn-ort-webgpu.sh` methodology):
1. Wire the jco output into a Node driver that:
   - Reads `mobilenetv2_sample.bin` into `Uint8Array`.
   - Instantiates the jco-transpiled component with
     `@bytecodealliance/preview2-shim` for `wasi:*` and cognition's
     `webgpu` npm binding for `browser:webgpu`.
   - Awaits the export equivalent to
     `tester.run-with-model-bytes(model, input)`.
   - Emits `RUN: inference_ms=<f> wall_ms=<f> argmax=<n>`.
2. Wrap in subprocess-per-iter (5 subproc × 10 iter warm window)
   matching the R3-Lower A/B bench pattern
   (`docs/wasmcm-interpreter-replacement-plan.md` §5.5.5).
3. Correctness gate: argmax=470, argmax_value=15205.5 on all 50
   iters. Fail bench on drift.

**Estimated setup**: ~4-6 h once load window opens (mostly wiring
the driver + preview2-shim glue; the jco output is
self-contained).

**Comparison table (empty until calibration runs):**

| Path | inference_ms (warm median) | Ratio vs cognition adopt | Ratio vs ORT Web warm-in-proc |
|---|---:|---:|---:|
| Cognition ORT adopt (combined R3-Lower, 2026-08-13, load-avg 17-25) | 480.2 | 1× (baseline) | 63× behind |
| Cognition ORT adopt split methodology (steady, 2026-08-13, load-avg 12.7) | 381 | 0.79× | 50× behind |
| Historical pre-adopt jco (unknown methodology, unknown load) | 187 | 0.39× | 25× behind |
| Historical pre-adopt jco (matched methodology, TBD) | **pending** | **pending** | **pending** |
| ORT Web WebGPU subprocess-per-iter | 85.5 | 0.18× | 11× behind |
| ORT Web WebGPU warm-in-process | 7.6 | 0.016× | 1× (baseline) |

---

## 4. Structural findings summary

| Focus area | LOC exists | Phase 2b adds | Risk profile |
|---|---:|---:|---|
| §1.1 Component-tree walker | **0** | 300-450 | Nested-component depth + fixup adapter shape |
| §1.2 Multi-module orchestrator | **0** (single-module only) | 500-700 | Dependency order + shim/fixup pattern |
| §1.3 Cross-module wiring | ~1500 (per-crossing primitives reusable) | 400-600 | Wac-plug adapter drift + resource-lower protocol |
| §1.4 Handle-table coordination | 22 (flat `_makeHandleTable`) | 150-250 | Silent-correctness own/borrow bugs |
| **Total new code** | | **1350-2000** | |
| **Total reused from `emit/js.rs`** | ~1500 | 0 (unchanged) | |
| **Total reused from `emit/runtime_guest.rs`** | ~500 (async primitives) | 0 (unchanged) | |
| **Tests + fixtures** | | ~500 | |
| **CLI + role plumbing** | | ~150 | |
| **Cognition integration** | | ~200 | |
| **GRAND TOTAL** | | **~2200-2850** | |

Phase 1 estimate was 2650-3250. This audit refines the low end to
~2200 by noting that `emit/js.rs`'s per-crossing helpers are
directly composable — the "component-tree + multi-module + wiring +
handle-tables" additions are the *only* substantive new code. The
Phase 1 upper-bound of 3250 still holds if the fixup-adapter
pattern (§1.2 R-E2.2) needs a full component-model compiler
rather than the recommended (β)-flat approach.

Calendar unchanged from Phase 1: **7-12 weeks E2 (E2a-E2e).**

---

## 5. Refined ceiling estimate + Option E worth-it verdict

### 5.1 The 7.5× number is stale

Parent-plan §Option E projects a 1.9-7.5× ceiling based on
`ort-session-run-1.94s-investigation.md` L796:

> Node+JSPI direct (jco + Dawn, pre-cognition-adopt) — DEPRECATED
> — 187 ms Session.Run

That 187 ms compared against the **1912 ms pre-Option-B baseline**
gives 10.2×. Compared against the ~1912 ms "warm" reading it's the
~7.5× number the parent plan quotes.

**Both denominators are historical.** The current cognition ORT
adopt baseline is:
- **480.2 ms warm_inference_median** (R3-Lower combined, load-avg
  17-25, 2026-08-13 — see `perf-mitigation-plan.md` L152).
- **381 ms steady_inference_median** (split methodology, load-avg
  12.7 — see `cross-provider-shootout.md` L30).

At those denominators the pre-adopt jco 187 ms represents:
- **~2.6× reduction** vs the R3-Lower combined warm baseline.
- **~2.0× reduction** vs the split-methodology steady baseline.

**Both land at the bottom of the parent-plan's 1.9-7.5× range.**
The 7.5× number is not what Phase 2 will actually recover — that
factor was compression against a baseline that Option B / R3-Lower
have already eaten.

### 5.2 Post-Option-E cognition ORT position

If Phase 2 lands at 187 ms warm inference (best case, assuming
the jco number holds up under matched methodology):

| Comparator | Ratio post-Option-E |
|---|---:|
| ORT Web WebGPU warm-in-process (7.6 ms) | **~25× behind** |
| ORT Web WebGPU subprocess-per-iter (85.5 ms) | **~2.2× behind** |
| Native ORT-wasm standalone Session.Run (253 ms per `ort-session-run-1.94s-investigation.md` L794) | **~0.74× (2.6× *faster*)** |

Interpretation:
- **vs warm-in-proc ORT Web**: Option E is *not enough*. The
  ~25× residual is the irreducible-CM-boundary tax the parent
  plan already acknowledges (§Option E "why still not
  competitive"). This is a step-change problem, not a
  wall-reduction one.
- **vs subprocess-per-iter ORT Web**: Option E reaches ~2× parity.
  That's a defensible industry-baseline number, especially given
  cognition's split methodology already exposes ~381 ms as the
  honest steady-state comparison against ORT Web's 85.5 ms
  (~4.5× behind before Option E; ~2.2× behind after).
- **vs native ORT-wasm standalone**: Option E is actually *faster*
  than the wasmtime-native standalone — the 253 ms Session.Run
  includes wasmtime's per-call overhead which jco+Dawn avoids by
  running in V8 directly. Not the primary industry comparison,
  but a useful reference.

### 5.3 Is Option E worth 7-12 weeks / ~2200-2850 LOC?

**Yes, if the competitiveness bar is subprocess-per-iter parity
with ORT Web.** ~2.2× behind SP-per-iter after 7-12 weeks is a
material win; combined with the M17-M18 correctness + fidelity
work cognition already banks, it puts cognition inside the
industry-baseline envelope for a wasm-hosted ORT lane.

**No, if the competitiveness bar is warm-in-process parity with
ORT Web.** Option E does not close the 25× warm-in-proc residual —
that gap comes from the canonical-ABI adapter layer (per-crossing
50-100 ns even in jco vs ~5 ns direct V8 wasm-import calls), and
Option E preserves the canonical-ABI adapter layer by design.
Closing that gap requires a different architecture (e.g. flattening
the composed component into a single-core module with jco-style
direct-import codegen — an option the parent plan §3.5 flags as
"cognition's canonical-ABI-crossing is the *conceptual* boundary
ORT Web does not have").

**Recommendation:** proceed with Phase 2 IF the following two
prerequisites land first:
1. A **fresh calibration bench** (§3.2) at load-avg ≤ 5 to
   confirm the 187 ms number holds under matched methodology.
   If it inflates to 300-500 ms, the ceiling collapses to 1.0-1.5×
   and Phase 2 is not worth 7-12 weeks.
2. A **user-side competitiveness-bar declaration**. If cognition's
   product-market fit target is warm-in-proc parity with ORT Web,
   Phase 2 is the wrong investment — a different architectural
   direction (e.g. #328's controlled-load re-measurement of
   R3-Lower + a new component-flattening spike) is more likely
   to move the needle.

**Recommendation NOT to proceed** if either:
- Calibration bench (once run) puts the jco baseline > 400 ms.
- User's competitiveness bar is warm-in-proc parity.

**Concurrent #330 controlled-load re-measurement is orthogonal**
— it re-runs the R3-Lower A/B at load-avg ≤ 5 to nail down the
CURRENT wall delta more tightly. If #330 shows the R3-Lower arc
recovered wall parity (i.e. current cognition is closer to 300 ms
than 480 ms warm), the Option E ceiling narrows further — 300 →
187 ms is ~1.6× reduction, at the bottom edge of Phase 1's 1.9×
"floor" claim. #330's landing should be a Phase 2 go/no-go input.

---

## 6. Phase 2b handoff — E2b emitter skeleton scope

> **STATUS 2026-08-13:** items 1-4 below **landed** in
> wit-js-bindgen `feat/option-e-phase2b-walker` commit
> [`fdbe40e`](https://github.com/tegmentum/wit-js-bindgen/commit/fdbe40e203599678d71b393765c3c1b18d80e861).
> Verified counts on `wasi-nn-ort-smoke.runtime.wasm` (27/107/3/2)
> match §2.1 ground truth exactly. Item 5 (the STOP boundary
> before Phase 2c) still stands — the emitter is gated behind
> §3.2 calibration + user go/no-go signoff on §5. Full landing
> details in
> [`wasmcm-interpreter-replacement-option-e-phase2b.md`](wasmcm-interpreter-replacement-option-e-phase2b.md).

**What Phase 2b (the next agent) does:**
1. Add `wasmparser = "0.254"` dep to `wit-js-bindgen/Cargo.toml`.
2. Land `src/component/` module with `walker.rs` (~300-450 LOC)
   implementing the extended wasm-cm decompose walk (§1.1).
3. Land `wit-js-bindgen inspect <component.wasm>` CLI subcommand
   printing the walker's inventory (~50 LOC in `src/main.rs`).
4. Snapshot-test the walker against `wasi-nn-ort-smoke.runtime.wasm`
   + `inflect.adopt.wasi-nn-ort-webgpu.wasm` — verify the walker
   sees exactly 27 core modules + 107 core instances + 3
   component imports on the smoke fixture (§2.1) and matches
   `wasm-tools print --skeleton` line counts on the ORT lane
   fixture.
5. **STOP.** Do NOT start on §1.2 (multi-module orchestrator) or
   §1.3 (cross-module wiring) until the walker + inspect land
   and the E2a-calibration bench (§3.2) executes at load-avg ≤ 5
   and the go/no-go verdict from §5 is signed off by user.

**What Phase 2b does NOT do:**
- Emit any JS — the transpile emitter is E2c-E2e territory.
- Modify wasm-cm — Option E is cognition-opt-in per parent plan
  §Option E; wasm-cm has no work here.
- Modify cognition source — the compose-runtime.sh dual-path and
  loader work is E2e territory.
- Add a `Role::Transpile` variant to `emit/mod.rs` — that's the
  Phase E2c signal for "emitter is now real." The inspect
  command is a standalone subcommand, not a Role.

**Handoff artifacts** the Phase 2b agent needs:
- This doc (§1 for the mechanical scope per area, §2 for the
  fixture structure, §5 for the go/no-go decision boundary).
- Phase 1 doc for the parent decomposition + LOC estimates.
- `~/git/wasm-cm/crates/wasmcm-decompose/src/lib.rs` L340-429 —
  the walker reference to model on.
- `wasm-tools print --skeleton <fixture>.runtime.wasm` output for
  ground-truth verification.

**First-day plan for Phase 2b:**
- Hour 1: read this doc + Phase 1 doc + wasmcm-decompose source.
- Hour 2-3: draft the `wasmparser` walker in `src/component/walker.rs`
  as a green-field module; use the decompose pattern verbatim for
  `ModuleSection` extraction; extend with `ComponentInstanceSection`
  + `ComponentAliasSection` + `ComponentImportSection` handling.
- Hour 4-5: wire `wit-js-bindgen inspect` CLI subcommand; add
  smoke test against `wasi-nn-ort-smoke.runtime.wasm`.
- Hour 6-8: verify the inventory printout matches `wasm-tools
  print --skeleton` structure; commit + push wit-js-bindgen; open
  issue in cognition for the E2a-calibration bench under a low-
  load window.

---

## 7. Provenance + cross-refs

### 7.1 Provenance

- **2026-08-13** — Phase 2a inspect + calibration attempt.
  Auditor: cognition agent (opus 4.7) under the Phase 1 §5
  handoff scope. No code changes landed in wit-js-bindgen or
  wasm-cm; no cognition source changes.
- **Confidence:** HIGH on the wit-js-bindgen source audit (all
  four focus areas verified against the tree at
  `~/git/wit-js-bindgen/` — sizes + line numbers cross-checked
  against the Phase 1 audit and updated where the file has grown
  since). HIGH on the composed-component structural walk
  (`wasm-tools print --skeleton` output for
  `wasi-nn-ort-smoke.runtime.wasm` — 27 modules + 107 instances +
  3 imports verified). HIGH on the jco output structural walk
  (`scratchpad/jco-out/ort_mnv2.js` L2227-2252 + L4287+ + L21451+
  — handle-table primitives + init generator + multi-module
  wiring pattern verified). MEDIUM on the LOC estimate refinement
  (2200-2850 total) — refined from Phase 1's 2650-3250 by
  crediting `emit/js.rs`'s per-crossing helpers as directly
  composable; the upper bound holds if the (α)-flat-approach
  from §2.2 is chosen instead of (β). MEDIUM-LOW on the ceiling
  refinement — the 2.0-2.6× number is honest against current
  baselines, but the underlying 187 ms jco reference has not been
  re-verified under matched methodology. §5 recommendation
  hinges on that re-verification.

### 7.2 Cross-refs

**Cognition:**
- `perf-mitigation-plan.md` §Current baselines L13-110 — the
  current cognition ORT adopt baseline this doc's §5 compares
  against.
- `perf-mitigation-plan.md` L152 — the R3-Lower combined 480.2 ms
  warm_inference_median number.
- `wasmcm-interpreter-replacement-plan.md` §Option E L481-619 —
  the design frame; §6 Sequenced phases L1308+ for the E1-E5
  phase decomposition.
- `wasmcm-interpreter-replacement-option-e-phase1.md` — the
  Phase 1 handoff this doc extends. §5 for the Phase 2 pickup
  scope; §2.1 for the E2a-E2e sub-phase decomposition; §6 R-E2.*
  for the additive risks this doc reifies.
- `ort-session-run-1.94s-investigation.md` L784-834 — the 187 ms
  pre-adopt jco reference + its 7.5× vs 1912 ms comparison.
- `cross-provider-shootout.md` §7 L568+ — the ORT Web
  industry-baseline this doc's §5.2 compares Option E against;
  §7.2.2 for the split-methodology 381 ms steady figure.

**wit-js-bindgen (upstream — same-org, coordinate):**
- `Cargo.toml` — deps set (no `wasmparser` today; Phase 2b adds).
- `src/main.rs` L12-74 — CLI with `--role` = consumer /
  implementer / runtime-guest (Phase 2b adds `inspect`
  subcommand; Phase 2c+ adds `--role transpile`).
- `src/lib.rs` L33-104 — `load_wit` / `load_wasm` / `select_world`
  (Phase 2b's walker sits alongside, not replacing).
- `src/emit/mod.rs` L131-197 — `Ctx::build_with` (WIT-level view;
  Phase 2b's walker is orthogonal, operating on the byte view).
- `src/emit/js.rs` L577-746 — `emit_instantiate` (single-module
  orchestrator; Phase 2c+ multi-module orchestrator borrows the
  import/export shim emission but re-scopes memory + realloc
  per instance).
- `src/emit/js.rs` L133-144, L622-627 — flat `_ht_<slug>` handle
  tables (Phase 2c+ adds packed `_makeResourceTable` alongside).
- `src/emit/runtime_guest.rs` L2026-2153 — provider/router
  registration pattern; Phase 2 does NOT touch this — runtime-
  guest ships as opt-out fallback per parent plan.
- `src/marshal.rs` L86-108 — `_makeHandleTable` (flat; Phase 2b
  adds parallel packed primitive per §1.4).

**wasm-cm (reference only — no changes needed):**
- `crates/wasmcm-decompose/src/lib.rs` L340-429 — the section-walk
  reference Phase 2b's walker copies (extended with
  Component/Instance/Alias/Import section handling).

**Reference artifacts:**
- `scratchpad/jco-out/ort_mnv2.js` — 21,846 LOC jco reference
  output. §1.5 (handle tables) at L2227-2252 + L4287+. §1.2
  ($init generator + multi-module instantiation) at L21451+.
  Preserved for structural reference only; not shipped, not
  runtime dep.
- `target/wasm32-wasip1/release/wasi-nn-ort-smoke.runtime.wasm` —
  15.0 MB smoke fixture. §2.1 for the structural inventory.
- `target/wasm32-wasip1/release/inflect.adopt.wasi-nn-ort-webgpu.wasm`
  — 14.8 MB ORT lane fixture. Phase 2b's walker snapshot-tests
  should cover this as the "real" workload target.
