# Phase 5.4b Findings — cognition-side integration of a LiteRT WebGPU delegate through `browser:webgpu@0.8.0`

Peer-scoped alongside `PHASE_5_4A_FINDINGS.md` (LiteRT-upstream ML Drift
delegate probe, litert-wasm) and `PHASE_5_4C_FINDINGS.md` (executorch-wasm
WebGPU pathway reference, executorch-wasm). This document analyses the
cognition-side of the same question: what would a LiteRT WebGPU arm plug
into on the cognition side, and how much of that infrastructure already
exists after the recent `host:webgpu@0.1.0 → browser:webgpu@0.8.0`
migration on the TVM arm.

Read-only over cognition (`~/git/cognition/`). No cognition source touched.

---

## Executive summary

**Cognition is READY for a LiteRT WebGPU arm to slot in.** The heavy
infrastructure — WIT surface, JS-side satisfier, router-slot-table
dispatch, two-step `wac plug` compose recipe — was authored for the TVM
arm (M14 → M15) and generalised through M17 for ORT and the executorch
Lane-C smoke. Three live wire-orderings already coexist in the router
(`WEBGPU_NAMES_TVM_BATCHED`, `WEBGPU_NAMES_ORT`,
`WEBGPU_NAMES_EXECUTORCH`) — a fourth `WEBGPU_NAMES_LITERT` is an additive
NAMES-table entry once 5.4a fixes which methods LTO retains for the
ml_drift_delegate.

The heavy lift is on the **litert-wasm side**: authoring a
`litert-runtime-component-webgpu` world variant with the ml_drift_delegate
compiled to wasm and linked via `__attribute__((__import_module__(
"browser:webgpu/gpu@0.9.0")))` C externs — direct analog of cognition's
`tvm-runtime-component`'s
`vendor/tvm-rt-wasm/src/accelerators/webgpu/c_api/webgpu_js_impl.c`. The
`wasi-nn-litert-component` **satisfier requires no change** — its
`Delegate::MlDrift` arm is already wired through the `LITERT_DELEGATE`
env-var override (Phase 5.1). What changes is what
`litert-runtime-component`'s `Delegate::MlDrift` arm does at
`session::load` time: today it returns `unsupported`
(`crates/litert-runtime-component/src/lib.rs:306`); post-Phase-6 it
initialises ml_drift_delegate against the browser:webgpu-imported
`GPUDevice`.

Cognition already ships the equivalent for TVM
(`crates/tvm-runtime-component/scripts/build-vits-variant-webgpu.sh`); a
`compose-wasi-nn-litert-static-webgpu.sh` in cognition is ~50 lines,
mirror of `compose-wasi-nn-litert-static-xnnpack.sh` (Phase 5.1) with the
runtime component substituted.

---

## `browser:webgpu@0.8.0` surface

Vendored into cognition at `~/git/cognition/wit-packages/browser-webgpu/`
and path-referenced by every crate that needs it via
`wit/deps/browser-webgpu/`. 1713 lines total, two interfaces:

- **`interface types`** (`wit-packages/browser-webgpu/wit/webgpu.wit:175`)
  — records/enums/variants only, no functions. Colors, extents, texture
  formats (v0.8 widened to 71 spec formats incl. BC/ETC2/ASTC),
  `gpu-error` variant with five arms (`validation`, `out-of-memory`,
  `internal`, `device-lost`, `other`), `work-done-status` enum (v0.8).
- **`interface gpu`** (`wit-packages/browser-webgpu/wit/webgpu.wit:318`)
  — resource surface. Compute-relevant subset:
  - Entry: `request-adapter(options: adapter-options) -> option<adapter>`
    (line 342). `adapter-options` carries `power-preference` +
    `force-fallback-adapter`.
  - `resource adapter` (line 351): `request-device(desc: device-descriptor)`
    — v0.8 promoted this from zero-arg. `get-limits() -> limits` /
    `get-features() -> list<string>` / `has-feature(string) -> bool` /
    `info() -> adapter-info` are v0.8 additive introspection.
  - `resource device` (line 491): shader modules, compute pipelines
    (single-item `create-compute-pipeline` + v0.8 batched
    `create-compute-pipelines-async` at line 666), buffers, bind groups,
    bind-group layouts, pipeline layouts, command encoders. v0.8 additions:
    `on-submitted-work-done() -> work-done-status`, `get-limits() -> limits`,
    `create-query-set(desc)`.
  - `resource buffer` + `resource mapped-range` — v0.8 factored the
    map/unmap ceremony onto a distinct `mapped-range` resource with
    `read: func() -> list<u8>` / `write: func(list<u8>)`.
  - `resource command-encoder` (line 820): `begin-compute-pass()`,
    `copy-buffer-to-buffer`, `finish()`. Plus render/texture surface
    (unused by compute callers today; TVM/ExecuTorch/ORT strip via LTO).
  - `resource compute-pass-encoder`: `set-pipeline`, `set-bind-group`
    (v0.8: added `dynamic-offsets: list<u32>`), `dispatch-workgroups(x,y,z)`,
    `end`.

**Lifecycle a compute workload uses**: `request-adapter` →
`adapter.request-device` (async, JSPI-wrapped) → `device.create-shader-module`
(WGSL string) → `device.create-{bind-group-layout, pipeline-layout,
compute-pipeline}` → `device.create-buffer` (with `mapped-at-creation`
staging) → `device.queue-write-buffer` (fast-path upload) →
`device.create-command-encoder` → `begin-compute-pass` → `set-pipeline`
→ `set-bind-group` → `dispatch-workgroups` → `end` →
`command-encoder.finish` → `device.submit(list<command-buffer>)` →
readback: `buffer.map-async` (async, JSPI-wrapped) → `buffer.get-mapped-range`
→ `mapped-range.read`.

---

## Router slot table pattern

The pattern is authored end-to-end in **`web/src/runtime/speech.js`**
(`makeWebGpuRuntimeRouter`, line 1151) plus the resource-behaviour
implementation in **`web/src/runtime/webgpu-host-impl.js`**
(`createWebGpuHostImpl()`, ~1500 lines).

### Wire-order dispatch

`browser:webgpu/gpu@0.9.0` is a WIT interface. When wit-bindgen instantiates
the imported instance type on the guest side, it emits one canonical-ABI
call slot per method in **WIT declaration order**. LTO strips slots the
guest never calls; the remaining slots renumber consecutively. Cognition
reads the surviving order out of the composed artefact via
`wasm-tools print <artifact>` on the `type $ty-browser:webgpu/gpu@0.9.0`
block, then hand-authors a NAMES table that the router uses to translate
each incoming `funcIdx` back to a canonical case index:

- `WEBGPU_NAMES_TVM_BATCHED` — 23 slots, `web/src/runtime/speech.js:159`.
  TVM's C runtime moved to `WGPU_FunctionCreateBatch`, LTO stripped the
  single-item `create-compute-pipeline` and replaced it at slot 9 with
  `create-compute-pipelines-async`. `on-submitted-work-done` unused.
- `WEBGPU_NAMES_EXECUTORCH` — 26 slots, `web/src/runtime/speech.js:198`.
  ExecuTorch's WebGPU delegate + wasi-dawn-shim (peer 5.4c) uses the
  single-item `create-compute-pipeline`, retains `mapped-range.write`
  (input tensor upload into mapped GPU buffer), calls v0.8 introspection
  (`adapter.get-limits`, `adapter.has-feature`, `device.get-limits`) for
  ShaderF16 + workgroup-clamp negotiation.
- `WEBGPU_NAMES_ORT` — 24 slots, `web/src/runtime/speech.js:227`. ORT-wasm
  keeps the single-item `create-compute-pipeline` AND
  `on-submitted-work-done`. Wire order matches WIT declaration order 1:1.

The router centrepiece is a `WEBGPU_CANONICAL_INDEX` table
(`web/src/runtime/speech.js:263`) — method name → canonical case number,
invariant across all three variants. The dispatch inner switch
(`web/src/runtime/speech.js:1199`) uses the canonical index so each case
body is variant-agnostic; the NAMES table is remapped by name at wire
time (`web/src/runtime/speech.js:1190-1197`).

### Per-router-instance handle table

Every `makeWebGpuRuntimeRouter(host, opts)` call closes over a fresh
`Map<u32, jsObject>` (`web/src/runtime/speech.js:1157`) with a
monotonically-increasing `seq` counter. WIT `own<T>` resources cross the
wasm boundary as u32 handles; the router mints on resource-creating
methods (`case 0: [method]adapter.request-device` mints a device handle
via `mint(r.val)` at `web/src/runtime/speech.js:1211`) and dereferences on
resource-borrowing methods (`case 5: [method]device.queue-write-buffer`
resolves both the device handle and the buffer handle via
`handles.get(args[N]?.val >>> 0)`). The table is cleared when the
pipeline reboots (closure is re-created). Two host-owned wrappers over
JS state (documented at `web/src/runtime/webgpu-host-impl.js:66-75`):
`mapped-range` (wraps the `ArrayBuffer` from `getMappedRange()` so
subsequent `read()`/`write()` calls can copy against it before `unmap()`
invalidates it) and `pipeline-layout` (thin wrapper — passthrough).

### Codec — the frame protocol under the router

Every host call carries an `argsFrame` of encoded WIT values; the router
`decodeFrame(argsFrame)` at `web/src/runtime/speech.js:1181`, dispatches,
then `encodeFrame([...])` the return. The `TAG_LIST_U8_VIEW` fast path
(referenced in comments at `web/src/runtime/speech.js:1170-1176`) passes
buffers as inline `[u32 tag][u32 len][bytes]` rather than boxed
per-element `{tag:'u8', val}` — load-bearing for `queue-write-buffer`
(input tensor uploads) and `mapped-range.read` (output tensor readback).

### Router registration

`web/src/runtime/speech.js:1806-1808` attaches the router to the routing
table under the interface name `'browser:webgpu/gpu@0.9.0'`; the sibling
`'browser:webgpu/types@0.9.0'` is a terminal-null-router (pure typedefs,
no functions to route) at `web/src/runtime/speech.js:1801-1804`.

---

## Existing TVM WebGPU precedent

### Component-side WIT world (cognition)

`crates/tvm-runtime-component/wit/world.wit:63` declares
`world tvm-runtime-component-webgpu`:

```wit
world tvm-runtime-component-webgpu {
    export host:tvm-runtime/runtime@0.1.0;
    import browser:webgpu/gpu@0.9.0;
}
```

Sibling to the CPU-only `world tvm-runtime-component` (line 26). The
world diff is fixed at the WIT file; `Cargo.toml`'s
`package.metadata.component.target.world` is `sed`-swapped by the build
script between the two worlds. The `browser:webgpu` target dependency
lands at `crates/tvm-runtime-component/Cargo.toml:57`:

```toml
"browser:webgpu" = { path = "../../wit/deps/browser-webgpu" }
```

### C-side WIT-import extern declarations

The load-bearing precedent for **how a runtime component actually calls
`browser:webgpu`** lives at
`crates/tvm-runtime-component/vendor/tvm-rt-wasm/src/accelerators/webgpu/c_api/webgpu_js_impl.c:109`:

```c
#define WGPU_WIT_MOD "browser:webgpu/gpu@0.9.0"

#define WGPU_IMPORT(name)                                              \
    __attribute__((__import_module__(WGPU_WIT_MOD), __import_name__(name)))
```

Every WebGPU function the accelerator needs is declared as an `extern`
with the `WGPU_IMPORT("<canonical-method-name>")` attribute pair — the
canonical names are the WIT abstract names in kebab-case, with resource
methods prefixed `[method]<resource>.` and resource-drop as
`[resource-drop]<resource>` (docstring at line 92-107). The C code
manages canonical-ABI encoding by hand: resource handles are `int32_t`,
`result<T, gpu-error>` uses a caller-provided out-buffer whose layout
starts with a `u8` discriminant, `list<u8>` args unpack to `(ptr, len)`.

This is the pattern LiteRT's ml_drift_delegate must adopt when compiled
to wasm — direct translation from `wgpuAdapterHasFeature` etc. to
canonical-ABI extern shims.

### Build-script cfg gating (cognition)

`crates/tvm-runtime-component/build.rs:100-206` reads `TVM_ENABLE_WEBGPU`
+ `TVM_ENABLE_WEBGPU_FULL` env vars, forwards to CMake as
`-DUSE_WEBGPU=ON`, links `tvm-rt-accelerator-webgpu` with
`--whole-archive` (line 194 — force-links every TU so the WebGPU-target
device slot registers), and sets `cfg(webgpu_hybrid)` /
`cfg(webgpu_full)` gates that `src/lib.rs:439-457` reads to build the
per-session DLDevice list (`[webgpu, cpu]` for the decoder branch, plain
`[cpu]` for the CPU-only base).

### Where LiteRT would mirror vs. diverge

**Mirror** (byte-identical pattern):

- WIT world file: add `world litert-runtime-component-webgpu` alongside
  today's `world litert-runtime-component` in
  `litert-wasm/crates/litert-runtime-component/wit/world.wit`, adding
  the single `import browser:webgpu/gpu@0.9.0` line and same-shape
  export.
- Target-world sed-swap driven by a `build-variant-webgpu.sh` script.
- `Cargo.toml` `target.dependencies` entry for `browser:webgpu` at
  `path = "../../wit/deps/browser-webgpu"` (litert-wasm needs to vendor
  the wit into its own `wit/deps/` tree).
- C-side externs via `__attribute__((__import_module__("browser:webgpu/gpu@0.9.0"),
  __import_name__("...")))` — exact analog of
  `vendor/tvm-rt-wasm/src/accelerators/webgpu/c_api/webgpu_js_impl.c`.

**Diverge**: TVM's accelerator is a wholly-vendored fork; LiteRT's
ml_drift_delegate is a third-party C++ library upstream. The v0.2
decision noted at
`~/git/cognition/wit-packages/host-litert-runtime/wit/litert-runtime.wit:167-173`
and referenced in `docs/PHASE_1_FINDINGS.md` is whether to (a) compile
ml_drift_delegate to wasm with a webgpu_js_impl.c-style shim, or (b)
componentize the delegate as its own wasm component that itself exports
some intermediate seam. Option (a) mirrors TVM most closely.

---

## Compose script pattern

### TVM-webgpu compose (cognition)

The load-bearing recipe is `scripts/compose-runtime.sh:273-316` (the
`wasi-nn-tvm-webgpu` / `wasi-nn-tvm-webgpu-full` branches):

```
# INPUTS:
#   * wasi-nn-tvm-{hybrid,full}.wasm    (M16.3-6 satisfier — exports
#                                        wasi:nn/*, imports host:tvm-runtime)
#   * tvm-runtime-component-vits-webgpu{,full}.wasm
#                                       (M15.5/7 WebGPU runtime — exports
#                                        host:tvm-runtime, imports
#                                        browser:webgpu/{gpu,types}@0.8.0)
#
# ONE-STEP wac plug:
wac plug "$INFLECT_COMPOSED_INPUT" \
    --plug "$TVM_RT_VARIANT" \
    -o "$INFLECT_COMPOSED"
#
# OUTPUT: inflect.composed.wasi-nn-tvm-webgpu.wasm
#   exports wasi:nn/*, imports browser:webgpu/{gpu,types}@0.8.0 + wasi:*
```

Downstream: `scripts/compose-runtime.sh:395+` runs `wac compose
scripts/wasi-stack.wac` and `wac plug`s the wasi-rs stack, then invokes
`wasmcm-transpile` against a runtime-guest to produce the browser-loadable
`inflect.adopt.wasi-nn-tvm-webgpu.wasm`. The final composed shape leaves
`browser:webgpu/{gpu,types}@0.8.0` as outstanding imports satisfied
JS-side by `web/src/runtime/webgpu-host-impl.js` + the
`makeWebGpuRuntimeRouter` in `speech.js`.

### LiteRT-webgpu compose (hypothetical)

Direct mirror of `scripts/compose-wasi-nn-litert-static-xnnpack.sh`
(Phase 5.1), which is already a two-step wac plug:

```
# INPUTS:
#   * wasi_nn_litert_mobilenet_smoke.wasm  (smoke consumer)
#   * wasi_nn_litert_component.wasm        (satisfier — variant-agnostic;
#                                           its Delegate::MlDrift arm
#                                           already exists behind
#                                           LITERT_DELEGATE=ml-drift)
#   * litert_runtime_component_webgpu.wasm (NEW — hypothetical WebGPU
#                                           variant of the wasm runtime,
#                                           exports host:litert-runtime,
#                                           imports browser:webgpu/gpu@0.9.0)
#
# TWO-STEP wac plug (satisfier ⇔ runtime → step1;  smoke ⇔ step1 → composed):
wac plug "$SATISFIER" --plug "$RUNTIME_WEBGPU" -o "$STEP1"
wac plug "$SMOKE"     --plug "$STEP1"          -o "$COMPOSED"
#
# OUTPUT: wasi-nn-litert-static-webgpu-composed.wasm
#   exports tester + wasi:cli/run
#   imports wasi:* + browser:webgpu/{gpu,types}@0.8.0
```

Then the same `wasmcm-transpile` + wasi-rs shim + JS-side satisfier
downstream — identical to the tvm-webgpu path.

### Handshake to router NAMES table

The composed artefact's `wasm-tools print` `type
$ty-browser:webgpu/gpu@0.9.0` block will show the LTO-surviving slot
order. That order is copied verbatim into a new
`WEBGPU_NAMES_LITERT_MLDRIFT` array in `web/src/runtime/speech.js` alongside
the three existing NAMES tables. The router body itself does not need
to change — canonical index lookup is variant-agnostic.

### Bench script

Mirror of `scripts/bench-wasi-nn-litert-static-xnnpack.sh`
(`LITERT_DELEGATE=xnnpack`) with `LITERT_DELEGATE=ml-drift` and a
webgpu-aware wasmtime host (or Node harness once the browser lane
exists). The env override is already wired at
`crates/wasi-nn-litert-component/src/lib.rs:435-443`.

---

## `wasi-nn-litert-component` impact

**None.** The satisfier is deliberately variant-agnostic —
`crates/wasi-nn-litert-component/wit/world.wit:43-53` documents this
directly ("no `browser:webgpu` import" as an explicit non-goal). WebGPU
intent enters via the Layer-1 `delegate` arm; the runtime that satisfies
`host:litert-runtime` is where the actual `browser:webgpu` wiring lives.
Same discipline as `wasi-nn-tvm-component` (variant-agnostic;
`tvm-runtime-component-webgpu` carries the import) and
`wasi-nn-executorch-component` (variant-agnostic; the executorch smoke
carries the import).

The `LITERT_DELEGATE` env override (Phase 5.1) at
`crates/wasi-nn-litert-component/src/lib.rs:435-443` already accepts
`"ml-drift"` and routes it to `lrt::Delegate::MlDrift`. Today this
returns `unsupported` at the runtime side
(`~/git/litert-wasm/crates/litert-runtime-component/src/lib.rs:306`);
Phase 6 flips the arm from unsupported to a real ml_drift_delegate init
against a `GPUDevice` handle acquired via the imported browser:webgpu
interface.

---

## Open questions for 5.4a

The cognition-side infrastructure is generic over the answers to these
— they determine which slots appear in `WEBGPU_NAMES_LITERT_MLDRIFT` and
what the runtime component's C-side extern set looks like. **The 5.4a
LiteRT-upstream probe should surface enough to close these.**

1. **Pipeline creation batching.** Does ml_drift_delegate compile
   compute pipelines up-front at delegate init (batched — analog of
   TVM's `WGPU_FunctionCreateBatch` → `create-compute-pipelines-async`)
   or on-demand per-kernel? Batched → 23-slot pattern like TVM;
   on-demand → 24+-slot pattern like ORT/ExecuTorch.

2. **Input tensor upload path.** Does ml_drift_delegate stage inputs
   via `queue-write-buffer` (fast-path, TVM/ORT pattern) or via
   `mapped-range.write` on a `mapped-at-creation` staging buffer
   (ExecuTorch pattern)? The latter forces the extra
   `mapped-range.write` slot ExecuTorch retains at wire index 20 —
   cognition's router already handles it (case in
   `WEBGPU_CANONICAL_INDEX`), just not currently emitted by
   TVM/ORT-flavour NAMES tables.

3. **Readback synchronisation.** Does ml_drift_delegate await
   `on-submitted-work-done` before mapping the output buffer (ORT
   pattern), or does it rely on `buffer.map-async`'s implicit
   synchronisation (TVM/ExecuTorch pattern)? Determines whether the
   NAMES table includes `[method]device.on-submitted-work-done`.

4. **v0.8 introspection consumption.** Does ml_drift_delegate call
   `wgpuAdapterHasFeature(ShaderF16)` at init to negotiate an fp16 code
   path? Does it clamp workgroup sizes via `wgpuDeviceGetLimits` /
   `wgpuAdapterGetLimits`? ExecuTorch does both — a "yes" answer means
   the LiteRT NAMES table gains `adapter.{get-limits, has-feature,
   get-features}` + `device.get-limits` slots at indices 25-27 of the
   canonical map.

5. **Shader source shape.** Are ml_drift_delegate's compute shaders
   hand-authored WGSL strings, or generated (like TVM's kernel-stub
   emission) or supplied through a different code path (SPIR-V →
   Tint → WGSL)? Impacts whether `create-shader-module` is called
   dozens of times (per-kernel) or once (fused super-shader).

6. **Device handle sharing.** Does ml_drift_delegate expect one
   `GPUDevice` per `TfLiteInterpreter` (per session::load), or does it
   share a process-wide device across sessions? The router's
   per-instance handle table doesn't care either way — each
   `session::load` in the current guest reboots the pipeline anyway —
   but if a v0.2 API introduces cross-session device sharing, the
   handle table lifecycle needs revisiting.

7. **Componentization decision (v0.2 open question from
   `PHASE_1_FINDINGS.md`).** Is ml_drift_delegate compiled inline into
   `litert-runtime-component-webgpu` (option a — TVM mirror), or is it
   its own wasm component that exports an intermediate seam (option
   b)? Option (a) is the shortest integration path; option (b) is more
   architecturally clean but adds a compose step and a new WIT interface.

---

## Verdict

**Cognition-side is READY for a LiteRT WebGPU arm.** The recent M15
migration (bae177b → 0d90c4d, `host:webgpu@0.1.0` →
`browser:webgpu@0.8.0`) fully generalised the WebGPU seam — router,
codec, handle table, satisfier, compose recipe, transpile pipeline all
carry three live wire-orderings today and admit a fourth as a pure
NAMES-table addition. `wasi-nn-litert-component`'s `Delegate::MlDrift`
arm is already wired end-to-end through the `LITERT_DELEGATE` env
override.

**Shortest integration path (assuming 5.4a confirms ml_drift_delegate is
wasm-compilable via wasi-sdk + a webgpu_js_impl.c-style shim):**

1. **litert-wasm** — add `world litert-runtime-component-webgpu` to
   `crates/litert-runtime-component/wit/world.wit` (mirror of cognition's
   `tvm-runtime-component-webgpu`).
2. **litert-wasm** — vendor `browser:webgpu@0.8.0` WIT into
   `wit/deps/browser-webgpu/` and add the `Cargo.toml` target dependency.
3. **litert-wasm** — author `scripts/build-webgpu-variant.sh`: sets a
   `cfg(litert_webgpu)` gate, builds a wasi-sdk archive containing
   ml_drift_delegate + a `webgpu_js_impl.c`-style extern shim
   (translation of the ml_drift_delegate's Dawn calls to
   `__import_module__` externs), links whole-archive.
4. **litert-wasm** — flip `Delegate::MlDrift` at
   `crates/litert-runtime-component/src/lib.rs:306` from
   `Err(unsupported)` to a real ml_drift_delegate init.
5. **cognition** — add `scripts/compose-wasi-nn-litert-static-webgpu.sh`:
   two-step `wac plug` mirror of `compose-wasi-nn-litert-static-xnnpack.sh`,
   substituting `litert_runtime_component_webgpu.wasm` for the XNNPACK
   variant.
6. **cognition** — run `wasm-tools print` on the composed artefact, copy
   the LTO-surviving slot order into a new `WEBGPU_NAMES_LITERT_MLDRIFT`
   in `web/src/runtime/speech.js`. Extend
   `WEBGPU_CANONICAL_INDEX` if any slot appears that isn't already
   registered (unlikely — the ExecuTorch variant already forced coverage
   of the v0.8 additive surface).
7. **cognition** — bench via
   `scripts/bench-wasi-nn-litert-static-webgpu.sh` with
   `LITERT_DELEGATE=ml-drift`.

Step 3 is the true blocker and belongs to 5.4a's problem set. Everything
downstream of it in cognition is byte-for-byte the same shape the TVM
arm already ships.

## References (cognition file paths)

- `~/git/cognition/wit-packages/browser-webgpu/wit/webgpu.wit` — WIT
  surface (1713 lines).
- `~/git/cognition/wit/world.wit` — shared world declarations.
- `~/git/cognition/wit/world.wit:276-298` — `world
  inflect-composed-tvm-webgpu` (the composed shape LiteRT would mirror).
- `~/git/cognition/crates/tvm-runtime-component/wit/world.wit:63` —
  `world tvm-runtime-component-webgpu` (WIT structural precedent).
- `~/git/cognition/crates/tvm-runtime-component/Cargo.toml:57` —
  `browser:webgpu` target dependency.
- `~/git/cognition/crates/tvm-runtime-component/build.rs:100-206` —
  build-script cfg gating precedent.
- `~/git/cognition/crates/tvm-runtime-component/src/lib.rs:439-457` —
  per-session device-list construction (`cfg(webgpu_full)` /
  `cfg(webgpu_hybrid)`).
- `~/git/cognition/crates/tvm-runtime-component/vendor/tvm-rt-wasm/src/accelerators/webgpu/c_api/webgpu_js_impl.c:109`
  — `__import_module__` extern-declaration precedent (the LiteRT
  ml_drift_delegate wasm shim's structural template).
- `~/git/cognition/web/src/runtime/speech.js:159` —
  `WEBGPU_NAMES_TVM_BATCHED` (23 slots).
- `~/git/cognition/web/src/runtime/speech.js:198` —
  `WEBGPU_NAMES_EXECUTORCH` (26 slots).
- `~/git/cognition/web/src/runtime/speech.js:227` — `WEBGPU_NAMES_ORT`
  (24 slots).
- `~/git/cognition/web/src/runtime/speech.js:263` —
  `WEBGPU_CANONICAL_INDEX` (variant-agnostic method-name → case-index
  map).
- `~/git/cognition/web/src/runtime/speech.js:1151` —
  `makeWebGpuRuntimeRouter(host, opts)` factory.
- `~/git/cognition/web/src/runtime/speech.js:1157` — per-router-instance
  `handles = new Map()` handle table.
- `~/git/cognition/web/src/runtime/speech.js:1806-1808` — router
  registration under `'browser:webgpu/gpu@0.9.0'` interface name.
- `~/git/cognition/web/src/runtime/webgpu-host-impl.js` — JS-side
  `createWebGpuHostImpl()` behavior implementation (~1500 lines).
- `~/git/cognition/scripts/compose-runtime.sh:273-316` —
  `wasi-nn-tvm-webgpu` compose recipe (one-step `wac plug`).
- `~/git/cognition/scripts/compose-wasi-nn-litert-static-xnnpack.sh` —
  Phase 5.1 XNNPACK compose (two-step `wac plug`; structural template
  for `compose-wasi-nn-litert-static-webgpu.sh`).
- `~/git/cognition/scripts/compose-executorch-webgpu-smoke.sh` — peer
  5.4c's compose reference for the executorch WebGPU smoke.
- `~/git/cognition/wit-packages/host-litert-runtime/wit/litert-runtime.wit:140-191`
  — `delegate` enum with the `ml-drift` arm; docstring notes v0.2
  componentization decision is deferred.
- `~/git/cognition/crates/wasi-nn-litert-component/wit/world.wit:43-53`
  — "No `browser:webgpu` import" (satisfier is deliberately
  variant-agnostic).
- `~/git/cognition/crates/wasi-nn-litert-component/src/lib.rs:435-443`
  — `LITERT_DELEGATE` env override (Phase 5.1); `ml-drift` arm already
  wired end-to-end.
