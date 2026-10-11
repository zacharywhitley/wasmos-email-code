# Migrate cognition's web runtime off hand-rolled routers

## Problem

Every current panel in `cognition/web/src/runtime/` dispatches
host-imports through a hand-rolled factory
(`makePrimitivesRouter`, `makeOnnxRuntimeRouter`,
`makeArtifactServiceRouter`, `createOpfsRegistration`, inline
blocks in `speech.js`, etc.) that:

- Numbers slots manually (and keeps hitting slot-order mismatches
  when the composed WIT is rewritten — see 2026-10-01 opfs,
  ORT 3→6 funcs, artifact-service 4→2 slots).
- Hand-encodes variants, enums, records, lists, options,
  resources (and keeps hitting `expected list, got result`,
  `expected enum, got variant`, "handle is a string" when the
  encoding and the composed WIT drift).
- Carries no type information at write-time; drift between the
  WIT at codegen time and the WIT inside the composed `.wasm` is
  silent until a specific slot is invoked.

Elsewhere in the wasmos family (wasi-rs browser adapters,
wasmos-browser-canvas, wasmos-image) a generator does this: a
`regenerate-bindings.sh` script runs `wit-js-bindgen <wit>
--role implementer --out <dir>` and emits
`<world>.impl.mjs` + `<world>.impl.d.ts`.  The `.impl.mjs`
exports `createImportBag(impls, memoryProvider)` that returns
a standard `WebAssembly.Imports` object — namespaced by
interface, keyed by WIT function name, correctly encoding every
WIT value shape.

cognition's web runtime has zero generated bindings today.
Every router is hand-written.  The error-whack-a-mole we hit on
detect's Session 3 follow-up (opfs slot reorder → ORT func-count
reorder → artifact-service 4→2 slot reorder → variant/enum
encoding → mysterious string-as-handle) is a direct consequence.

## Scope of the migration

### The architectural catch

The wit-js-bindgen `--role implementer` output targets **direct
wasm instantiation** (`WebAssembly.instantiate` with an
`imports` object).  cognition's existing panels go through
**wasmcm-runtime-guest** — a shim that dispatches host-calls
through a different protocol (`host-call(provider_handle,
func_idx, args_frame_ptr, …)` → funcIdx-based routing on the JS
side).

The two models are not drop-in compatible.  Migrating requires
one of:

**Path A — adopt the wasm-cm-less flow**: replace the
`WasmosBrowserInvoker` + `wasmcm_runtime_guest.wasm` pair with
the standard `WebAssembly.instantiate` + `createImportBag`
pattern that wasmos-browser-canvas / wasi-rs browser adapters
use.  Pros: generated glue works out-of-box, no slot numbering,
clean typed arguments. Cons: changes the whole adopt-boot
substrate; every existing panel re-tests.

**Path B — adapt bindgen output to wasmcm**: write a thin
wrapper that consumes `createImportBag(impls)` and republishes
it as the wasmcm-router shape (`{interfaceName, numFuncs,
makeRouter}`).  The wrapper reads function names from the
generated `_wasmImports[iface]` keys and maps each to the
wasmcm funcIdx via `extract_iface_func_names`.  Pros: keeps
wasmcm-runtime-guest; smaller blast radius. Cons: still carries
the wasmcm host-call glue; dual code path during migration.

Path A is the architectural ideal; Path B is the pragmatic
in-session step.

## Session plan — Path B (recommended, 2-3 sessions)

### Session 1 — scaffolding + one panel

1. Add `scripts/regenerate-bindings.sh` that runs wit-js-bindgen
   over each composed artifact's WIT.  Target dir:
   `web/src/runtime/generated/<capability>-impl.mjs`.
2. Write a `WasmcmBindgenAdapter` module
   (`web/src/runtime/_bindgen-to-wasmcm.js`) that:
   - Takes a generated `createImportBag(impls, memoryProvider)`
     from `wit-js-bindgen --role implementer`.
   - For each interface in the resulting `WebAssembly.Imports`
     object, enumerates function names, matches them to the
     composed component's `extract_iface_func_names` output,
     constructs the `(funcIdx, argsFrame) => bytes` router
     wasmcm expects.
   - Handles the memoryProvider shim (wasmcm-runtime-guest's
     memory isn't the composed guest's memory — need to probe
     if generated bindings care).
3. Migrate `gliner-wit` as the first panel.  Keep the hand
   router as a parallel path; feature-flag the new one.  Verify
   `extract(text, labels)` works identically.
4. Commit the regenerate script + adapter + migrated gliner-wit.

### Session 2 — migrate the rest

5. Regenerate bindings for every composed artifact in `dist/`.
6. Migrate `embed-{minilm,e5,nomic}-wit`, `detect`, `segment`,
   `ocr` to the generated-impls path.  Each is a thin
   `createImpls()` factory that builds a named-method object
   per interface, passed to the adapter.
7. Delete the hand-rolled routers: `ort-router-shared.js`,
   `_embed-wit-common.js`, the opfs router slot cases in
   `@wasmos/browser-primitives`, etc.
8. Delete `ARTIFACT_SERVICE_NAMES_V1` + per-panel narrow name
   lists.

### Session 3 — adopt-wasm panels + cleanup

9. Migrate the ADOPT-wasm panels (gliner, embed, embed-e5,
   speech, classify) to the same adapter.  These use different
   compose chains (wasip2:host/primitives via wasi_stack) so the
   generated bindings for them differ.
10. Delete `web/src/runtime/wasi-fs-impl.js`,
    `wasi-fs-impl-p23.js`, `wasi-io-impl.js`,
    `wasi-http-impl.js`, `embed-common.js`, `gliner-common.js`,
    inline router registrations in `speech.js`.
11. Phase 3.4 of the browser-wasi-wit-components arc completes
    as a byproduct.

## Session plan — Path A (full migration, 4-6 sessions)

Trade wasmcm-runtime-guest for direct wasm instantiation.
Larger refactor; happens after Path B proves the architecture.
Documented separately when needed — not blocking today.

## Current detect state (2026-10-02)

**Shipped**:
- Composed `detect.composed.wasm` with
  `--features wasmos-artifact-service` so model loading routes
  through `host:artifact-service/service@0.2.1` instead of
  `std::fs::read` → wasi:filesystem (dodged the preview1-adapter
  preopens blocker).
- Browser-side runtime: Xet model fetch (12 MB), ORT router
  via `warmupSession`, image upload UX, confidence/IoU
  thresholds, result table rendering.
- `scripts/compose-detect-native.sh` — reproducible rebuild
  recipe.

**Not shipped (blocked on the pattern)**:
- End-to-end inference.  Hand-rolled artifact-service router
  mis-encodes the `result<artifact, artifact-error>` return
  from `lookup`, causing the composed guest to receive a
  malformed handle; `[method]artifact.read` resolves the
  "handle" (actually the artifact name string) → `resolve(h)`
  errors with "unknown artifact handle `yolov8n/encoder.onnx`".
  The bug is in the hand-encoding path — see
  `makeArtifactServiceRouter`'s `_encodeArtifactError` and
  `val.err(val.variant(…))` interaction with the composed
  guest's canon-lift.

**Resolution path**: Session 1 of this plan.  Replace the
hand-rolled `makeArtifactServiceRouter` + `createOpfsRegistration`
+ `ort-router-shared.js` with wit-js-bindgen output for the
detect composed artifact, routed through `WasmcmBindgenAdapter`.

## Risks + mitigations

- **wit-js-bindgen's output targets WebAssembly.instantiate,
  not wasmcm host-calls.**  Session 1's `WasmcmBindgenAdapter`
  is the untested bridge.  Mitigation: start with the simplest
  interface (`wasmos:browser/opfs` has 5 funcs, no resources);
  verify shim-instance alias → wasmcm funcIdx mapping holds
  for one interface before scaling.
- **Memory provider shim.**  Generated bindings use
  `_mp.memory()` + `_mp.realloc` for guest-memory writes.
  wasmcm-runtime-guest exposes memory through a different
  surface.  If the generated bindings expect direct guest
  memory access that wasmcm doesn't provide, the adapter
  pattern breaks and we must take Path A.  Spike this early.
- **Resources.**  Both patterns use handle tables.  Generated
  bindings maintain their own handle table per resource type;
  wasmcm has a separate resource-drop trampoline.  Need to
  cross-wire so drops reach the right table.  Not obvious
  it's possible without changes to wasmcm-runtime-guest.
