# Browser Lane — scope revision after Phase A/B investigation

**Baseline plan:** `docs/browser-lane-plan-2026-09-28.md`
(2.5-3.5 days estimated, JSPI-first Chrome-only).

**Actual scope after investigation:** ~5 days, not 2.5-3.5.
The gap-report estimate was optimistic — the WebGPU JS satisfier
is complete, but the wire-level composition + router
infrastructure is substantially larger than one file.

## What Phase A confirmed

- WebGPU satisfier (`web/src/runtime/webgpu-host-impl.js`) covers
  every method our composed wasm imports.  No JS-side gaps.

## What Phase B revealed

The JS satisfier is NOT what the browser lane consumes directly.
The consumption path (mirroring the shipping M14.9 TVM-WebGPU
lane) is:

```
composed.wasm (wac-plug + wasmos-compose)
    ↓
wasmcm-transpile  →  wasmos-browser-runnable artifact
    ↓
web/public/runtime/*.wasm  (via dev-server + adopt lane)
    ↓
web/src/runtime/<lane>.js exports a router built with
  `makeWebGpuRuntimeRouter(host, { names: <slot-table> })`
```

The **router** is per-composed-artifact.  Each lane (TVM, ORT,
LiteRT, ExecuTorch) ships its own `WEBGPU_NAMES_*` slot table
that maps the composed artifact's WebGPU import ordering.  For
our `ggml-webgpu.component.wasm` we'd need:

- `WEBGPU_NAMES_GGML_WEBGPU` — an ordered slot table of 20+
  method names + resource-drops.  Sample extraction:

```
0:  [method]adapter.request-device
1:  [method]adapter.get-limits
2:  [method]device.create-shader-module
3:  [method]device.create-command-encoder
4:  [method]device.submit
5:  [method]device.on-submitted-work-done      // async
6:  [method]device.create-buffer
7:  [method]device.queue-write-buffer
8:  [method]device.create-bind-group
9:  [method]device.create-compute-pipeline
10: [method]command-encoder.finish
11: [method]command-encoder.copy-buffer-to-buffer
12: [method]command-encoder.begin-compute-pass
13: [method]buffer.map-async                    // async
14: [method]buffer.unmap
15: [method]buffer.destroy
16: [method]compute-pass-encoder.set-pipeline
17: [method]compute-pass-encoder.set-bind-group
18: [method]compute-pass-encoder.dispatch-workgroups
19: [method]compute-pass-encoder.end
```

The router's switch statement must dispatch each slot to the
right JS handler.  The TVM lane's router in
`web/src/runtime/speech.js::makeWebGpuRuntimeRouter` covers a
different slot set (`create-bind-group-layout`,
`create-pipeline-layout`, `get-mapped-range`, `mapped-range.read`,
`dispatch-compute-one`) — extending it to also handle our slots
is straightforward but a real ~500 LOC diff.

Also new for this lane: `on-submitted-work-done` (async, not in
TVM's set), `create-bind-group` (ours passes explicit layouts
inline; TVM factors them out).

## Compose pipeline

Template: `scripts/compose-executorch-mobilenet-webgpu-runtime.sh`
— produces a wasmos-browser-runnable artifact via
`wasmcm-transpile`.  Our sibling script would be
`scripts/compose-ggml-webgpu-runtime.sh` — same shape, different
core wasm + WIT world.

## Revised phase estimates

| Phase | Original | Revised | Actual scope |
|-------|----------|---------|--------------|
| A: import gap survey | 0.5d | 0.5d ✅ | Done (feaaf6ce) |
| B: JSPI wraps | 1d | ~2d | + slot-table + router extension + wasmcm-transpile step; the JSPI part alone is minutes |
| C: OPFS GGUF fetch | 0.5-1d | 1d | Xet cache pattern reusable; scoped |
| D: WASI base | 0.5d | 0.25d | wasmos-browser covers it |
| E: Demo page | 0.5d | 1d | + wasmos-browser wiring, model picker, output UI |
| F: Streaming | 0.5d | 1d | Adds a new WIT verb + wasi:io/streams plumbing |
| **Total** | 2.5-3.5d | **~5d** | + a slot-table extraction + wasmcm-transpile chain |

## Deliverables so far

- `docs/browser-lane-plan-2026-09-28.md` — the initial 6-phase plan
- `docs/browser-lane-import-gap.md` — Phase A gap report
- This file — scope revision

## Implementation status (2026-09-28 evening)

All 5 hand-off deliverables landed on origin/main:

| # | Deliverable | Commit | Status |
|---|-------------|--------|--------|
| 1 | `web/scripts/extract-ggml-webgpu-names.mjs` — slot-table extractor | ac6e096d | ✅ Ran; produced 20 WebGPU + 18 WASI slots in `web/src/runtime/ggml-webgpu-names.js`. |
| 2 | `scripts/compose-ggml-webgpu-runtime.sh` — compose pipeline | ac6e096d, 889eb28b | ✅ Ran end-to-end after building wasmcm-transpile.  Produced `web/public/runtime/ggml-webgpu.runtime.wasm` (13MB) + `.transpiled.wasm` (15MB). |
| 3 | `web/src/runtime/ggml-webgpu-lane.js` — router | ac6e096d, 38efa70b | ✅ All 20 slots dispatch through the shared codec + descriptor decoders.  Async slots (0, 5, 13) return Promises for JSPI-suspend. |
| 4 | `web/test/ggml-webgpu-generate.headless.mjs` — headless test | ac6e096d, 889eb28b | ✅ Actually invokes the driver; skips gracefully when no dev-server hosts `/runtime/*.wasm`. |
| 5 | `web/src/LlamaWebGpuRuntimePanel.jsx` + `web/src/adopt/llama-webgpu.js` — demo panel + adopt driver | ac6e096d, 889eb28b | ✅ Panel wired into App.jsx as new tab; file-picker for GGUF; adopt driver uses WasmosBrowserInvoker boot ceremony + register + generate. |

Beyond the 5 originally-named deliverables:

- **Shared-decoder extraction** — `speech.js` now exports 5
  descriptor decoders (`decodeDeviceDescriptor`,
  `decodeBufferDescriptor`, `decodeBindGroupDescriptor`,
  `decodeComputePipelineDescriptor`,
  `decodeBindGroupLayoutEntries`) so both TVM and ggml-webgpu
  lanes consume them without duplication.
- **`wasmcm-transpile` built** at
  `~/git/wasmos/wasm-cm/target/release/wasmcm-transpile` (652KB).
- **compose script env-defaults** widened to accept
  `~/git/wasmos/wasm-cm` in place of the retired
  `~/git/wasm-cm` standalone.

## Actually-remaining work

- **[LANDED 2026-09-29] Headless end-to-end verification** —
  `node --test web/test/ggml-webgpu-generate.headless.mjs` boots
  the composed component through wasmos-browser's runtime-guest
  in Node, loads a real 135MB SmolLM2 GGUF via the wasi:filesystem
  preopen, and returns coherent text (input: `"The capital of
  France is"` → output: `" Paris. Paris is the largest city in
  France and the second most populous city in the European
  Union..."` — real llama.cpp inference, 3.7s wall).
- **[LANDED 2026-09-29] browser:webgpu-ext/* package satisfiers** —
  every one of the 5 additive ext packages the composed wasm
  imports (timestamp-queries, compute-pipeline-reflection,
  adapter-has-feature, buffer-mapped-range, adapter-info-decomposed)
  now has an entry in `buildImportSpec()`; the two that could be
  hit on the CPU-fallback compute path (adapter-has-feature,
  get-subgroup-sizes) return safe conservative defaults, the
  others trap so a genuine dispatch surfaces as a real defect.
  `wasi:random/insecure-seed@0.2.4` also wired.
- **[LANDED 2026-09-29] Chrome-tab end-to-end verification** —
  `web/test/ggml-webgpu-generate.playwright.mjs` scripts headless
  Chromium with JSPI + WebGPU flags on, uploads the GGUF through
  the panel's file input, clicks Generate, and asserts the
  completion contains "Paris".  Same prompt as the Node headless
  test (`"The capital of France is"`) produces the same output
  (`" Paris. Paris is the largest city in France and the second
  most populous city in the European Union..."`) — deterministic
  across Node + Chromium under greedy SmolLM2-135M.  ~5s warm.
- **[LANDED 2026-09-29] xet-model-fetch integration** — panel
  now probes OPFS on model-preset change, offers a "Download to
  OPFS" button that streams the GGUF via
  `web/src/runtime/xet-model-fetch.js` (same cache the embed
  panels use for ONNX weights), a "Clear cache" button, plus a
  local-upload fallback that seeds OPFS via `putBytesIntoXet` so
  a subsequent reload warm-hits without re-prompting.  Three
  canonical presets shipped: SmolLM2-135M-Instruct-Q8 (145MB),
  Qwen2.5-0.5B-Instruct-Q8 (436MB), TinyLlama-1.1B-Chat-Q4_K_M
  (669MB).

## What to build first when picking this up

1. **Slot-table extraction script** — a small Node.js utility
   that reads our composed wasm's imports and emits a
   `WEBGPU_NAMES_GGML_WEBGPU` const suitable for pasting into
   `speech.js` (or a new sibling module).

2. **`scripts/compose-ggml-webgpu-runtime.sh`** — copies the
   ExecuTorch template, points at `crates/cognition-webgpu-c-shim/
   scripts/spike-d1-full.sh`'s output.  Produces
   `web/public/runtime/ggml-webgpu.runtime.wasm` (the
   wasmcm-transpile'd form).

3. **`web/src/runtime/ggml-webgpu-lane.js`** — sibling of
   `speech.js`, exports a router built via
   `makeWebGpuRuntimeRouter(host, { names: WEBGPU_NAMES_GGML_WEBGPU })`.
   Reuse the existing WebGpuHost from `webgpu-host-impl.js`.

4. **`web/test/ggml-webgpu-generate.headless.mjs`** — end-to-end
   headless test analogous to `runtime-tvm-webgpu.test.mjs`.
   Loads the transpiled runtime, wires GGUF via node's `fs`
   (browser gets OPFS in Phase C), calls `run-llm-generate`,
   asserts output shape.

5. **`web/apps/llama-webgpu-demo/` — actual browser tab**.  Uses
   `xet-model-fetch` for the GGUF, `wasmos-browser`'s runtime for
   the wasm, DOM for input/output.

## Hand-off note

The full browser lane is a real week-long arc.  Today's
substrate closure gives us the wasm; every other piece
(compose script, router, slot table, transpile step, demo
app) is real engineering work per the template `M14.9`
established for the TVM lane.  Nothing here is speculative or
research — it's mechanical adaptation of a shipping pattern.
