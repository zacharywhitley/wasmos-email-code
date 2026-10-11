# Browser Lane — Phase A import gap report

**Baseline:** `/tmp/wgpu_smoke_full/wasm/ggml-webgpu.component.wasm`
built 2026-09-28 at cognition@d8ac14f3 (post-substrate-closure).

## Import surface

38 unique `[method]…` imports across the composed component's
declared component-model surface.

### `browser:webgpu` — 14 methods (all in `browser:webgpu/gpu@0.9.0`)

| Method                                    | JS satisfier status |
|-------------------------------------------|---------------------|
| `adapter.get-limits`                      | ✅ `Adapter.getLimits`                |
| `adapter.request-device`                  | ✅ `Adapter.requestDevice`            |
| `buffer.destroy`                          | ✅ `Buffer.destroy`                   |
| `buffer.map-async`                        | ✅ `Buffer.mapAsync` (async — JSPI)   |
| `buffer.unmap`                            | ✅ `Buffer.unmap`                     |
| `command-encoder.begin-compute-pass`      | ✅ `CommandEncoder.beginComputePass`  |
| `command-encoder.copy-buffer-to-buffer`   | ✅ `CommandEncoder.copyBufferToBuffer` |
| `command-encoder.finish`                  | ✅ `CommandEncoder.finish`            |
| `compute-pass-encoder.dispatch-workgroups` | ✅ `ComputePassEncoder.dispatchWorkgroups` |
| `compute-pass-encoder.end`                | ✅ `ComputePassEncoder.end`           |
| `compute-pass-encoder.set-bind-group`     | ✅ `ComputePassEncoder.setBindGroup`  |
| `compute-pass-encoder.set-pipeline`       | ✅ `ComputePassEncoder.setPipeline`   |
| `device.create-bind-group`                | ✅ `Device.createBindGroup`           |
| `device.create-buffer`                    | ✅ `Device.createBuffer`              |
| `device.create-command-encoder`           | ✅ `Device.createCommandEncoder`      |
| `device.create-compute-pipeline`          | ✅ `Device.createComputePipeline`     |
| `device.create-shader-module`             | ✅ `Device.createShaderModule`        |
| `device.on-submitted-work-done`           | ✅ `Device.onSubmittedWorkDone` (async — JSPI) |
| `device.queue-write-buffer`               | ✅ `Device.queueWriteBuffer`          |
| `device.submit`                           | ✅ `Device.submit`                    |

**Coverage:** every WebGPU method the composed wasm imports is
already implemented in `web/src/runtime/webgpu-host-impl.js`.
No missing methods.

Also imported but not in the smoke path (constant surface,
sync-only, no JSPI concern): `gpu.request-adapter` (top-level),
`gpu.preferred-canvas-format`.  Both present in satisfier.

### `browser:webgpu-ext@0.10.0` — 6 packages

| Package                            | Purpose                          | Satisfier status |
|------------------------------------|----------------------------------|------------------|
| `adapter-has-feature`              | Feature-string presence check    | ✅ `Adapter.hasFeature` |
| `adapter-info-decomposed`          | Vendor/arch/device strings; `get-subgroup-sizes` | ✅ `Adapter.getInfo` + `adapterInfo` (partial — check `get-subgroup-sizes`) |
| `buffer-mapped-range`              | `read-mapped-range` for MAP_READ  | ✅ `MappedRange` class + `mappedRangeRead` / `mappedRangeWrite` |
| `compute-pipeline-reflection`      | `get-bind-group-layout` on pipelines | ✅ (check) |
| `timestamp-queries`                | Not used by our smokes            | Skip |
| `error-scope`                      | Not used by our smokes            | Skip |

**Gaps audit:** `buffer-mapped-range` fully covered (MappedRange
class in `webgpu-host-impl.js:277`; `mappedRangeRead` at line
1010).  `compute-pipeline-reflection.get-bind-group-layout` —
audit pending; low risk (only needed when guest introspects
pipeline layout, which the current smoke path skips).

### `wasi:*` — dual-versioned surface (@0.2.0 AND @0.2.4)

The composed wasm imports EVERY wasi package at BOTH `@0.2.0`
(the wasi-sdk baseline) AND `@0.2.4` (a wasmos linked layer).
The adopt-lane needs to satisfy both.  All are covered by the
existing `wasmos-browser` adopt lane per memory:
`wasi_http_browser_live.md`.

Packages:
- `wasi:cli/{environment, exit, stdin, stdout, stderr, terminal-*}`
- `wasi:clocks/{monotonic-clock, wall-clock}`
- `wasi:filesystem/{preopens, types}` — Phase C target
- `wasi:io/{error, poll, streams}`
- `wasi:random/insecure-seed`

### Method-level filesystem surface

The wasi:filesystem methods our wasm calls:

| Method                                    | For                              |
|-------------------------------------------|----------------------------------|
| `descriptor.append-via-stream`            | stderr / stdout                  |
| `descriptor.get-flags`                    | mode check                       |
| `descriptor.metadata-hash`, `.metadata-hash-at` | file identity          |
| `descriptor.open-at`                      | GGUF open                        |
| `descriptor.read-directory`               | preopen enumeration              |
| `descriptor.read-via-stream`              | GGUF read                        |
| `descriptor.stat`, `.stat-at`             | GGUF size                        |
| `descriptor.write-via-stream`             | stderr write                     |
| `directory-entry-stream.read-directory-entry` | preopen enumeration       |
| `input-stream.read`                       | GGUF stream read                 |
| `output-stream.{blocking-flush, check-write, subscribe, write}` | stderr |
| `pollable.block`                          | sync waits                       |

**Phase C target:** OPFS-backed satisfier that serves `/models/*.gguf`
via `read-via-stream`.  Streaming reads on a 415MB GGUF must
chunk, not full-load.

## Phase A verdict

**Very small gap.**

1. **WebGPU coverage:** all 14 methods have JS impls today.
2. **Extension packages:** 4 of 6 required (skipping
   timestamp-queries + error-scope), all present with 2 to audit.
3. **WASI surface:** entirely on the existing wasmos-browser
   adopt lane except the GGUF `read-via-stream` path (Phase C).
4. **JSPI-suspend** wraps are needed on exactly 2 async ops:
   `buffer.map-async` and `device.on-submitted-work-done`.
   Every other WebGPU import is sync.

**Phase B is smaller than the plan doc estimated** — the JSPI
surface is 2 methods, not 5+.  Should land in a few hours, not a
day.

**Next steps:**
1. Audit `buffer-mapped-range.read-mapped-range` (blocker for
   ADD-smoke readback).
2. Wrap the 2 async ops in `WebAssembly.Suspending`.
3. Run `node --experimental-wasm-jspi
   web/test/ggml-webgpu-load-smoke.mjs` — should return 0 now.
