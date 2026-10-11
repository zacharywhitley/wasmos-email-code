# ORT-webgpu ~110× perf disparity — investigation findings

**Status:** CLOSED — non-reproducible (2026-08-24). Metal shader cache
eviction experiment refuted the shader-cache hypothesis. See §"Reproducibility
caveat" below — the 30-sec `ort` measurements that motivated this whole
investigation cannot be reproduced today with any of the tested
interventions. Current-session numbers: `ort` ~350-520 ms warm,
`ort-wasi-nn` ~415-546 ms warm. Same ballpark.

The rest of this doc is preserved as an investigation record — the
methodology is sound and the fallback hypotheses may still be useful if
the slow state re-appears. But the "110×" framing was an artifact of
whatever conditions produced the initial slow measurements.

**tl;dr:** Two paths to the same `onnxruntime-wasi.component.wasm` binary
show a ~110× per-warm-inference disparity on MobileNetV2:

- `bench-ort-wasm-mobilenetv2-node.sh` (via `@tegmentum/onnxruntime-wasm-js`'s
  `InferenceSession.run`): **~30-58 s per warm inference**
- `bench-wasi-nn-ort-webgpu.sh` split-mode (via `wasi-nn-ort-mobilenet-smoke`'s
  `tester#run-split`): **~294 ms per warm compute**

Same underlying binary, same underlying `ort::Session::run` call. The
disparity is real, reproducible, and NOT explained by any of the
"obvious" hypotheses that have been tested.

## Reproducibility caveat (added 2026-08-24 later)

A refresh run of the 8-way aggregator (commits `cf1142f` +
`39e3f5a`) produced these numbers for the `ort` row:

```
inference_median_ms=429  inference_min_ms=422.9  wall_median_ms=1387.8
argmax=470  argmax_value=15205.5010
```

That's **100× faster than the 28,000-58,000 ms numbers this whole
investigation was chasing**. No code changes between the two runs.

**Leading candidate causes for the shift:**

- **Metal WGSL→MSL shader cache** — Dawn / wgpu-native compile WGSL
  to MSL on first use on Apple GPUs. This can take multi-seconds
  per shader, and the compiled MSL is cached to disk (typically
  under `~/Library/Caches/...`). If the earlier runs were paying
  cold-shader-compile costs and the later run hit the cache, that
  alone could account for the 100× shift.
- **wgpu-native adapter/device state reuse** across the Node
  process lifecycle.
- **Background system pressure** (memory, other GPU consumers).

**What this means for this doc:**

The 110× disparity between `ort` (~30 sec) and `ort-wasi-nn`
(~294 ms) was real when measured — the measurements below are
faithful. But whether the SLOW `ort` state is reproducible under
clean-environment conditions is now the question. If it isn't, the
disparity may have been "one path hit the shader cache, the other
didn't" rather than a routing difference in the wasm world.

**Verification attempted 2026-08-24: shader-cache theory REFUTED.**

Ran the eviction experiment:

1. Located the wgpu-native Metal shader cache at
   `/var/folders/pn/<user-id>/C/com.apple.metal/` (47 MB before
   eviction; contains numeric subdirs and `functions.data` files
   that repopulate during runs — confirmed the wgpu-native pipeline
   caches here).
2. `rm -rf /var/folders/.../C/com.apple.metal/*` — cache shrank
   from 47 MB → 39 MB after the run (repopulated as expected).
3. Re-ran `bench-mobilenetv2-all-runtimes.sh --legs=ort` immediately
   after eviction.

**Results:**

|                          | inference_median_ms | inference_min_ms |
|--------------------------|--------------------:|-----------------:|
| Baseline (before evict)  |               366.1 |            363.4 |
| After Metal-cache evict  |               518.2 |            514.5 |

Eviction slowed ORT from 366 ms → 518 ms — only ~1.4× slower, not the
~100× the 30-sec-vs-430-ms disparity would predict. **The 28,000-58,000 ms
"slow ort" state observed earlier this session is NOT explained by
Metal shader cache cold-start.**

Therefore either:

- The earlier 30-sec measurements were caused by some environmental
  factor we haven't identified (memory pressure, background GPU
  consumer, some accumulated wgpu-native state), OR
- The measurements were somehow faulty (bench misconfiguration,
  observer-effect on the first session-warmups).

Either way, the current bench cannot reproduce the slow state on
demand. **The 110× disparity, as documented in this doc, is not
reproducible today.**

The remaining honest ORT observation is much narrower: on this
hardware/session, `ort` (via InferenceSession) runs at ~350-520 ms
warm; `ort-wasi-nn` (via the wasi:nn seam) runs at ~415-546 ms
warm. Both are in the same ballpark, ~2× TVM-native's 268 ms.
No meaningful path-based disparity.

## Fresh measurement 2026-08-25 — still closed

Re-ran `bench-mobilenetv2-all-runtimes.sh --legs=ort,ort-wasi-nn`
(2 runs each) to check whether the slow state had reappeared:

|            | inference_median_ms | wall_median_ms | cold_inference_ms |
|------------|--------------------:|---------------:|------------------:|
| ort        |               698.4 |         2649.4 |             963.9 |
| ort-wasi-nn|              1119.8 |         1439.8 |            1086.7 |

Both paths ~2× slower than the 2026-08-24 measurement but STILL nothing
like the historical 30-second slow state. Session-to-session variability
is ~2×; nothing that looks like a routing-difference bug. Disparity
between the two paths is now ~1.6× (wasi:nn is currently the slower one,
inverse of the historical direction) — session noise, not a systemic
gap. **Investigation remains closed.**

Also refutes hypothesis (b) from the aggregator header a priori:
`~/git/onnxruntime-wasm/wit-packages/host-onnx-runtime/wit/onnx-runtime.wit`
declares ONE `session::run` method (line 108), and
`~/git/onnxruntime-wasm/src/driver/host_onnx_runtime_impl.cc:508`
implements ONE `exports_host_onnx_runtime_runtime_method_session_run`
entry point. Both paths hit the same WIT function; there is no
`run_split` variant that could dispatch differently.

## Timeline

- **2026-08-24 09:00** — `ort-wasi-nn` row added to aggregator to
  quantify against the existing `ort` row. Disparity discovered:
  aggregate ~70× per-subprocess (`ort` 32,000 ms warm median vs
  `ort-wasi-nn` 415 ms).
- **2026-08-24 09:20** — split-mode measurement (INFLECT_BENCH_SPLIT=1
  + INFLECT_BENCH_STEADY_ITERS=5) isolates per-compute cost:
  `session_load_ms=87`, `steady_inference_ms_median=314`,
  `steady_inference_ms_min=294`. Refines disparity to **~110× steady-state**.
- **2026-08-24 09:40** — swap experiment (via deep-imported
  `configureLoader` from `dist/wasm-loader.js`) confirms cognition's
  `createWebGpuHostImpl` produces the same ~30-sec warm inference as
  @tegmentum's default. **WebGPU shim REFUTED as the cause.**
- **2026-08-24 10:00** — isolated tensor-encode measurement:
  `_encodeNamedTensor` (`wasm-loader.ts:262`) takes ~100 ms per full
  MobileNetV2 input encode. **Encoding REFUTED as dominant cost**
  (only ~0.3% of the 30-sec per-run cost).

## What's the same across both paths

- **Same underlying ORT-wasm binary:**
  `~/git/onnxruntime-wasm/build-wasi-sdk/link/onnxruntime-wasi.component.wasm`
  is plugged into both compose chains (`scripts/compose-wasi-nn-ort-smoke.sh`
  and the `compose-runtime.sh --provider=wasi-nn-ort-webgpu` branch).
- **Same C++ `ort::Session::run` code path** (in theory — see hypotheses).
- **Same wgpu-native backend** (webgpu npm package via Dawn).
- **Same fixture and gold output**: MobileNetV2, argmax=470, argmax_value=15205.5010.
- **Same WebGPU shim** now (swap experiment confirmed either works).

## What differs

- **JS-side driver**:
  - `ort`: `@tegmentum/onnxruntime-wasm-js`'s `InferenceSession.run(feeds)`
    → `driver.run(handle, inputs)` in `wasm-loader.ts:228`
    → `callExport('[method]session.run', argFrame)`.
  - `ort-wasi-nn`: cognition's `wasi-nn-ort-mobilenet-smoke::tester#run`
    → wasi:nn::compute → `wasi-nn-ort-component::compute_inner`
    → `graph.session.run(&ort_inputs)` (which is wit-bindgen-generated
       binding for `host:onnx-runtime.[method]session.run`).
- **Where the JS↔wasm boundary sits**:
  - `ort` path: One JSPI trip per `session.run(feeds)`.
  - `ort-wasi-nn` path: One JSPI trip per `tester#run` (which internally
    does the wasi:nn::compute wasm-to-wasm crossing but NOT another JSPI).

## Refuted hypotheses

### (Shim) WebGPU host implementation is different

**Test:** Deep-imported `configureLoader` from `@tegmentum/onnxruntime-wasm-js`'s
`dist/wasm-loader.js` (not exported from public index but reachable via the
dist file). Injected cognition's `createWebGpuHostImpl` before
`InferenceSession.create`. Ran 3 iterations MobileNetV2.

**Result:**
```
session.load = 3885.1 ms
iter=0 cold  inference_ms=30764.0  argmax=470
iter=1 warm  inference_ms=32095.1
iter=2 warm  inference_ms=29314.3
```

Same ~30-sec warm inference. **The WebGPU shim is NOT the cause.**

### (Encoding) InferenceSession's per-element f32 boxing dominates

**Test:** Isolated `_encodeNamedTensor` boxing path in a standalone Node
script (`scratchpad/measure-encode.mjs`). 150528 f32 values encoded
per-element via `Array.from(data.val, val.f32)`, then `encodeFrame([...])`
with the full record shape.

**Result:** 85-160 ms per full-frame encode across 5 iterations
(1,204,378-byte frames). Typical ~100 ms.

**Ratio:** 100 ms / 30,000 ms = **0.3% of per-run cost**. Not dominant.

## Remaining hypotheses

### (b) InferenceSession's JS-side state forces per-run C++ re-init

The `InferenceSession` object keeps handles + names cached JS-side.
Something about how it invokes `session.run` may trigger a fresh
context init in the ORT-wasm C++ code, whereas `wasi:nn::compute` maps
to a different C++ entry point that's stateless.

**How to test:** Add tracing to the ORT-wasm C++ session-run
entry point + log which path (via wasi:nn::compute or via the direct
callExport binding) each invocation enters. Compare state initialization
paths.

### (c) Different WIT function mapping

`InferenceSession.run` in `wasm-loader.ts:228` maps to
`${ns}#[method]session.run`. The wasi-nn-ort-component satisfier's
`graph.session.run(&ort_inputs)` (Rust) maps to the same WIT function
via wit-bindgen. So THEORETICALLY both hit the same C++ handler.

**How to test:** Compare the exact call-site names both bindings emit
at wasm instantiation time. Look at the `wasm-tools component wit`
output of the composed .wasm variants and grep for `[method]session.run`.

### (d) Same WIT function, different EP scheduling based on calling context

Even hitting the same `session::run` C++ code, if the ORT-wasm's WebGPU
EP looks at some caller-context flag (a "top-level driver call" vs a
"compute-from-satisfier" call), it could route to different code paths.

**How to test:** ORT-wasm C++ instrumentation. Add `printf`s (or
wasi-stdout logs) at the EP kernel dispatch to log which pipeline
cache path is hit — the `GetOrCreateComputePipeline` migrated path
(fast, add_kernel.cc only) vs the legacy `CreateShaderModule +
CreateComputePipeline` chain (slow, every other kernel).

Related: **commit `e27bbb3`** identified that only `add_kernel.cc`
migrated to the pipeline cache; every other EP kernel recompiles WGSL
per Compute(). If InferenceSession triggers the un-migrated kernels
while wasi:nn::compute somehow triggers only the migrated ones, that
would explain the disparity.

## Concrete next steps for someone picking this up

Ordered by "cheapest test that would confirm/refute a hypothesis":

1. **argFrame shape compare** (15 min): Instrument
   `wasm-loader.ts:228`'s InferenceSession.run to log the exact
   argFrame contents (first 100 bytes hexdump). Run once. Do the same
   for `wasi-nn-ort-component::compute_inner`'s ort_inputs (via
   `println!` after the `ort_inputs.push(...)` line at
   `crates/wasi-nn-ort-component/src/lib.rs:537`). Rebuild + run. If
   frames are byte-identical, the difference is INSIDE the wasm
   world (rules out any JS-side factor). This confirms (d) or (b).

2. **ORT-wasm C++ printf profiling** (2 hours): Add `printf` at the
   entry of each EP kernel's `Compute()` function in
   `~/git/onnxruntime-wasm/src/execution_provider/*_kernel.cc`. Include
   which pipeline path (`GetOrCreateComputePipeline` vs
   `CreateShaderModule + CreateComputePipeline`) is being taken.
   Rebuild, run both benches, compare logs. Would confirm whether
   the two paths hit different EP kernels or the same kernels in
   different modes.

3. **Migrate the remaining EP kernels** (1 day, per commit `e27bbb3`):
   Do the per-kernel find/replace to move `CreateShaderModule +
   CreateComputePipeline` to `GetOrCreateComputePipeline`. Test both
   paths. If InferenceSession jumps to ~250ms warm after migration
   (matching the standalone `bench-mobilenetv2-m18.sh` reference),
   the root cause is confirmed as WGSL recompile per Compute() —
   the disparity was because wasi:nn's path somehow triggers the
   already-migrated add path more than other kernels.

## Impact if the finding is real

- **Fast:** Once the disparity is understood, the ORT-wasm-node warm
  inference drops from ~30 sec to ~300 ms (matching
  `bench-wasi-nn-ort-webgpu.sh`) — a **~100× speedup** with no
  algorithmic change.
- **Portable:** The fix would live in `@tegmentum/onnxruntime-wasm-js`
  or upstream ORT-wasm, not cognition. Any consumer of ORT-wasm-node
  benefits automatically.
- **Reprioritizes**: If the wasi:nn path already avoids the slow C++
  code path, the full EP-kernel migration (commit `e27bbb3`'s
  finding) may not be urgent for wasi:nn consumers. It only benefits
  the direct-InferenceSession callers.

## References

- Aggregator with observed numbers + full hypothesis history:
  `scripts/bench-mobilenetv2-all-runtimes.sh` header
- ORT bench per-run WGSL recompile finding (partial migration):
  commit `e27bbb3`
- ORT warm-vs-cold discipline that surfaced the 30-sec residual:
  commit `92b731c`
- LiteRT smoke graph cache — parallel per-inference-caching pattern:
  commit `13a3384`
