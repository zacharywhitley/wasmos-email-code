# Option E Phase 2b — walker + inspect CLI landed in wit-js-bindgen

**Date:** 2026-08-13
**Status:** Phase 2b (walker + inspect) **landed** on
`wit-js-bindgen` feature branch `feat/option-e-phase2b-walker` at
[`fdbe40e`](https://github.com/tegmentum/wit-js-bindgen/commit/fdbe40e203599678d71b393765c3c1b18d80e861).
Data-collection only — emitter side (Phase 2c: orchestrator +
cross-module wiring) remains deferred behind the calibration gate.
No cognition source changes; no wasm-cm changes.
**Parent docs:**
[`wasmcm-interpreter-replacement-plan.md`](wasmcm-interpreter-replacement-plan.md)
§Option E,
[`wasmcm-interpreter-replacement-option-e-phase1.md`](wasmcm-interpreter-replacement-option-e-phase1.md)
§5,
[`wasmcm-interpreter-replacement-option-e-phase2a.md`](wasmcm-interpreter-replacement-option-e-phase2a.md)
§6 handoff (this is the follow-up).
**Scope:** wit-js-bindgen additions only.

---

## 0. TL;DR

Landed exactly the Phase 2a §6 handoff scope:

- Added `wasmparser = "0.254"` and `serde_json = "1"` as direct
  deps on wit-js-bindgen. Both were already pulled transitively via
  `wit-parser`, so no new indirect-dep footprint.
- New `src/component/walker.rs` (~600 LOC — a bit above the
  300-450 estimate; the extra is the hand-rolled error type
  boilerplate and per-depth counter machinery).
- New `src/component/mod.rs` (~90 LOC) with the `inspect_summary_json`
  helper the CLI subcommand emits.
- New `inspect` subcommand on the CLI (`src/main.rs`) —
  `wit-js-bindgen inspect <component.wasm> [--pretty]` prints a
  stable JSON dump. Historical `wit-js-bindgen <wit> -o <out>`
  invocation preserved via clap's
  `args_conflicts_with_subcommands` + `subcommand_negates_reqs`
  pattern; existing shell callers keep working unmodified.
- New `tests/component_walker.rs` — snapshot-style count assertions
  against two cognition adopt fixtures (skipping cleanly when the
  sibling cognition checkout is absent).

**Verified counts** for `wasi-nn-ort-smoke.runtime.wasm` (Phase 2a
§2.1 ground truth):

| Metric | Phase 2a target | Walker output | Match |
|---|---:|---:|---|
| Core modules | 27 | 27 | ✓ |
| Core instances | 107 | 107 | ✓ |
| Top-level component imports | 3 | 3 | ✓ |
| Top-level component exports | 2 | 2 | ✓ |

Second fixture: `inflect.runtime.wasm` — 25 core modules / 98 core
instances / 7 top-level imports / 1 top-level export. Matches
`wasm-tools print --skeleton` line counts exactly.

**Deferred to Phase 2c** (per the standing calibration gate): all
emitter work — multi-module orchestrator (`emit/js.rs`
`emit_instantiate` extension), cross-module wiring resolver,
packed handle-table. The walker's output IR is the stable
structural inventory the Phase 2c emitter will consume; that IR
is now in place and snapshot-tested.

**Cognition-side impact:** none this pass. The walker lives
entirely upstream in wit-js-bindgen; cognition does not consume it
until Phase 2c emits the transpiled artefact + Phase 2e wires it
into `scripts/compose-runtime.sh` / `web/src/runtime/speech.js`.

---

## 1. What landed

### 1.1 `src/component/walker.rs`

Byte-level component walker modelled on
`~/git/wasm-cm/crates/wasmcm-decompose/src/lib.rs` L340-429
(`Parser::new(0).parse_all(component_bytes)`), extended per Phase
2a §1.1 to also handle:

- `Payload::InstanceSection` — core-instance records
  (`Instantiate { module_index, args }` /
  `FromExports(exports)`).
- `Payload::ComponentInstanceSection` — component-instance records
  (`Instantiate { component_index, args }` /
  `FromExports(exports)`).
- `Payload::ComponentAliasSection` — alias projections
  (`InstanceExport` / `CoreInstanceExport` / `Outer`).
- `Payload::ComponentImportSection` — the top-level WIT surface
  the host binds.
- `Payload::ComponentExportSection` — the top-level WIT surface
  JS consumers see.

Public IR:

```rust
pub struct ComponentTree {
    pub root_hash: u64,
    pub root_bytes_len: usize,
    pub core_modules: Vec<CoreModule>,
    pub core_instances: Vec<CoreInstance>,
    pub component_instances: Vec<ComponentInstance_>,
    pub aliases: Vec<Alias>,
    pub imports: Vec<Import>,   // includes top-level + nested
    pub exports: Vec<Export>,   // includes top-level + nested
}
```

Every entry carries `component_path: Vec<u32>` (empty for root;
otherwise a stack of nested-component ordinals) so the emitter
can distinguish `main` / `wit-component-shim-module` /
`wit-component-fixup` triples across sibling sub-components. See
Phase 2a §2.1.

Nested-component ordinal tracking is exact (not the wasmcm-decompose
diagnostic-heuristic path). A per-depth `next_child_ord_at_depth`
counter allocates ordinal 0 for the first `ComponentSection` at a
depth, 1 for the second, etc. Same discipline applies to core-module
/ core-instance / component-instance / alias / import / export
index-in-component counters.

**Not a cryptographic hash.** `CoreModule::hash` and
`ComponentTree::root_hash` are `u64` `DefaultHasher` (SipHash 1-3)
outputs — cheap and stable across a given host, enough for dedup +
snapshot fingerprints. Phase 2c can pull in `sha2` when the
emitter's runtime side needs true content-addressing (matching
`wasmcm-decompose`'s SHA-256 discipline).

**Hand-rolled `Display` + `Error` impls** on `WalkError` rather
than a `thiserror` derive. Keeps the walker's dep footprint at
`wasmparser` only.

### 1.2 `wit-js-bindgen inspect` CLI subcommand

```
wit-js-bindgen inspect [OPTIONS] <COMPONENT>

Options:
      --pretty
          Emit the JSON as pretty-printed multi-line output instead
          of a compact single-line blob. Off by default so the
          summary composes cleanly through `| jq`.
```

Sample output shape (compact form; `--pretty` re-indents):

```json
{
    "root_bytes_len": 15737200,
    "root_hash": "...",
    "counts": {
        "core_modules": 27,
        "core_modules_unique_by_hash": 27,
        "core_instances": 107,
        "component_instances": 41,
        "aliases": 636,
        "imports": 291,
        "exports": 207,
        "top_level_imports": 3,
        "top_level_exports": 2
    },
    "top_level_imports": [
        { "index": 0, "name": "browser:webgpu/types@0.9.0", "kind": "instance", "version_suffix": "0.8.0" },
        { "index": 1, "name": "browser:webgpu/gpu@0.9.0",   "kind": "instance", "version_suffix": "0.8.0" },
        { "index": 2, "name": "wasip2:host/primitives@0.1.0","kind": "instance", "version_suffix": "0.1.0" }
    ],
    "top_level_exports": [
        { "index": 0, "name": "tegmentum:wasi-nn-ort-mobilenet-smoke/tester", "kind": "instance" },
        { "index": 1, "name": "wasi:cli/run@0.2.3", "kind": "instance" }
    ],
    "core_modules_sample": [ … first 8 with (component_path, index_in_component, byte_len, hash) … ],
    "aliases_sample":      [ … first 8 with (component_path, index_in_component, kind) … ]
}
```

The `sample` arrays are deliberately truncated at 8 entries so `|
jq` consumers don't drown in a 636-alias dump. Full inventory is
still available programmatically on the `ComponentTree` value.

### 1.3 `tests/component_walker.rs`

Four tests:

1. **`smoke_adopt_wasi_nn_ort`** — assert counts on
   `wasi-nn-ort-smoke.runtime.wasm` (27 / 107 / 3 / 2) + assert the
   exact top-level import + export name lists.
2. **`inflect_adopt`** — assert counts on `inflect.runtime.wasm`
   (25 / 98 / 7 / 1).
3. **`rejects_too_short_input`** — walking 3 bytes must return a
   typed `WalkError::TooShort` (not panic).
4. **`rejects_core_module`** — walking a bare `\0asm 01 00 00 00`
   preamble must return `WalkError::NotAComponent`.

**Fixture discovery** avoids committing 15 MB of `.runtime.wasm`
into the wit-js-bindgen test corpus. Probe order:

1. `WIT_JS_BINDGEN_ADOPT_DIR` env var override.
2. `~/git/cognition/web/public/runtime/<name>`.
3. `~/git/cognition/target/wasm32-wasip1/release/<name>`.

Missing fixture → `println!` diagnostic + early return (test
passes, not fails). Rebuilding fixtures is a cognition-side
concern; the wit-js-bindgen unit-test loop does not gain a
build-time dep on cognition's compose-runtime pipeline.

---

## 2. What did NOT land (Phase 2c+ scope)

Per the Phase 2a §6 boundary + the standing calibration gate:

- **Multi-module orchestrator** (Phase 2a §1.2). `emit/js.rs`
  `emit_instantiate` (L577-746 in the wit-js-bindgen tree at the
  branch's parent) is untouched. Emitting 27 `WebAssembly.instantiate`
  calls with the right module argument bag is Phase 2c.
- **Cross-module wiring resolver** (Phase 2a §1.3). Per-boundary
  marshaling primitives in `emit/js.rs` L241-576 stay reusable;
  the wiring layer that resolves each core-instance's import list
  against the alias graph is Phase 2c.
- **Packed handle-table** (Phase 2a §1.4). `marshal.rs`'s flat
  `_makeHandleTable` stays as-is. Adding the parallel
  `_makeResourceTable` with `[scope | T_FLAG, rep | T_FLAG]`
  layout is Phase 2d.
- **`Role::Transpile` variant**. The `inspect` subcommand is a
  standalone verb — no new emitter role. Phase 2c earns the role
  once its emitter has a first working output.

---

## 3. What Phase 2c picks up

**Prerequisites** (unchanged from Phase 2a §6):

1. **Calibration bench under load-avg ≤ 5** (Phase 2a §3.2).
   Reproduce the 187 ms pre-adopt jco reference under matched
   methodology so the ~2.0-2.6× refined ceiling has a
   defensible denominator.
2. **User go/no-go signoff** on the ceiling / worth-it verdict
   (Phase 2a §5.3). At the projected ceiling cognition remains
   ~2.2× behind ORT Web subprocess-per-iter parity (the current
   competitiveness bar per user directive 2026-08-13).

**Emitter shape** the walker output is designed to feed
(informational — Phase 2c decides):

- Consume `ComponentTree::core_modules` to emit one
  `_coreModuleN` binding per unique-by-hash module. Reuse across
  identical hashes.
- Consume `ComponentTree::core_instances` to emit one
  `_coreInstanceN` binding per instance, in walk order.
  `Instantiate { module_index, arg_count }` → `WebAssembly.instantiate`
  call; `FromExports { export_count }` → an object-literal
  synthesised from prior sortidx references.
- Consume `ComponentTree::aliases` to build the sortidx →
  emitted-JS-binding lookup table that the wiring resolver
  consults.
- Consume `ComponentTree::imports` / `exports` to emit the
  top-level `instantiate(imports)` / `_exports` surface (unchanged
  from the existing single-module orchestrator's role).

The walker deliberately does NOT prescribe the emitter's
structure — Phase 2c chooses whether to flatten (jco Option-α from
Phase 2a §2.2) or to preserve the wasm-tools view 1:1 (Option-β).
Option-β is Phase 2a's recommendation; the walker output is
compatible with both.

---

## 4. Commit provenance

- **wit-js-bindgen branch:** `feat/option-e-phase2b-walker`
- **wit-js-bindgen commit:** `fdbe40e` (feature branch, pushed to
  origin 2026-08-13). Not merged to main — awaiting Phase 2c
  calibration signoff before opening PR.
- **Cognition commit:** this doc + a status entry in
  `wasmcm-interpreter-replacement-plan.md` §6 Phase E2 (local
  only; not pushed per standing directive that cognition is
  local-only).
- **wasm-cm changes:** none.

---

## 5. Cross-refs

**Cognition:**
- [`wasmcm-interpreter-replacement-plan.md`](wasmcm-interpreter-replacement-plan.md)
  §Option E L481-619 — design frame; §6 Sequenced phases for E1-E5.
- [`wasmcm-interpreter-replacement-option-e-phase1.md`](wasmcm-interpreter-replacement-option-e-phase1.md)
  — E2a-E2e sub-phase decomposition.
- [`wasmcm-interpreter-replacement-option-e-phase2a.md`](wasmcm-interpreter-replacement-option-e-phase2a.md)
  §1.1 (walker mechanical scope), §2.1 (fixture ground truth),
  §6 (Phase 2b handoff — the target this landing satisfies).

**wit-js-bindgen** (feature branch `feat/option-e-phase2b-walker`):
- `Cargo.toml` — direct deps added: `wasmparser`, `serde_json`.
- `src/component/mod.rs` — module scaffold + `inspect_summary_json`.
- `src/component/walker.rs` — the walker itself + `ComponentTree` IR.
- `src/main.rs` — `inspect` subcommand + legacy CLI preservation.
- `src/lib.rs` — public re-exports (`walk_component`,
  `ComponentTree`, `WalkError`).
- `tests/component_walker.rs` — snapshot-style count assertions.

**Reference artefacts:**
- `~/git/wasm-cm/crates/wasmcm-decompose/src/lib.rs` L340-429 —
  the section-walk pattern this landing extends.
- `~/git/cognition/target/wasm32-wasip1/release/wasi-nn-ort-smoke.runtime.wasm`
  — 15 MB smoke fixture; primary snapshot target.
- `~/git/cognition/web/public/runtime/inflect.runtime.wasm` — ORT lane
  regression fixture.
