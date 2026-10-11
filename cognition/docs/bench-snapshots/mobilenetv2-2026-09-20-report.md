---
generated: 2026-09-20
snapshot: mobilenetv2-2026-09-20.json
previous: mobilenetv2-2026-09-19.json
---

# MobileNetV2 cross-runtime — 2026-09-20 snapshot

Companion to the 2026-09-15 report. Records the ORT-fork perf frontier
work that landed across 2026-09-19 → 2026-09-20 in `~/git/onnxruntime-wasm`,
plus the fork-family rows (`ort` / `ort-wasi-nn` / `ort-wasi-nn-xnnpack`)
that were SKIP in prior aggregator runs and are now LIVE.

## Session arc — the `ort` row

Six commits at `onnxruntime-wasm/main`:

| Commit    | Change                                                    | Warm p50 |
|-----------|-----------------------------------------------------------|----------|
| pre-session | baseline                                                | 486 ms   |
| `179f740` | migrate conv/batchnorm/clip to pipeline cache             | 354 ms   |
| `59b766a` | wasi-shim: decode `list<u8>` as raw numbers (unblocks diag) | 354 ms   |
| `da7132f` | opt-in ReadbackCounters instrumentation                   | (diag)   |
| `bdced31` | **route intermediates through GPU allocator**             | **160 ms** |
| `dda5ddd` | `SubmitAndSync` helper drops queue-wait for GPU outputs   | 175 ms   |
| `973a3ac` | env-var opt-out for `OrtDevice::GPU` + `ORT_*` env pass-through | 185 ms |
| `ca7539d` | fan out pipeline cache to 28 more kernels                 | 182 ms   |
| `7bd6b82` | **register AveragePool → unblock EfficientNet-Lite4**     | 164 ms   |

**Session delta: 486 ms → 164 ms warm p50 on MobileNetV2 (3× faster).**
All 7 fork regression models pass (argmax parity with the CPU-EP oracle).

## Row-by-row (this snapshot)

| Row                          | Warm p50 (ms) | argmax | Notes                                        |
|------------------------------|--------------:|--------|----------------------------------------------|
| `ort`                        |         163.8 |    470 | Fork · WebGPU EP · direct-JS wrapper         |
| `ort-wasi-nn`                |         296.3 |    470 | Fork · WebGPU EP · wasi:nn seam              |
| `ort-wasi-nn-xnnpack`        |         137.5 |    470 | Fork · XNNPACK EP · wasi:nn seam             |
| `ort-web`                    |          40.8 |    470 | Microsoft `onnxruntime-web` · wasm CPU EP    |
| `ort-web-webgpu`             |           8.9 |    470 | Microsoft `onnxruntime-web/webgpu` · WebGPU  |
| `tfjs-mobilenet`             |          21.2 |    818 | `@tensorflow/tfjs` — different model instance |

## Findings

### wasi:nn seam is ~133 ms of tensor marshaling

Same fork, same EP, only the JS-host path differs:

  ort           163.8 ms   (direct-JS wrapper — InferenceSession.run)
  ort-wasi-nn   296.3 ms   (composed .wasm → wasmos-browser → wasi:nn compute)

Delta: **+132.5 ms.** Traced to `compute(inputs: Vec<NamedTensor>)`
passing each tensor as `list<u8>` through the codec — MobileNetV2 is
~606 KB per inference across 2-3 copies (WIT Tensor resource
→ codec → `ort::NamedTensor`). Two paths to close it: zero-copy
list-view for the tensor payload, or bypass the seam like the direct-JS
row does.

### XNNPACK CPU through the seam beats our own direct-JS WebGPU

  ort-wasi-nn-xnnpack   137.5 ms
  ort                   163.8 ms

XNNPACK CPU is very well tuned; the wasi:nn seam is lower-overhead
than the direct-JS wrapper when the underlying EP doesn't run WebGPU.
The perf question "which lane is fastest?" isn't answered by
"WebGPU is always faster" on this hardware.

### The remaining gap to Microsoft is architectural

  ort            163.8 ms   (fork · WebGPU)
  ort-web         40.8 ms   (Microsoft · wasm CPU)
  ort-web-webgpu   8.9 ms   (Microsoft · WebGPU)

Post-session, our fork is still ~18× off `ort-web-webgpu`. The gap
tracks two things simultaneously: (a) our WGSL kernels are hand-
written and generic vs Microsoft's per-shape specialized shaders,
(b) our ORT-framework overhead per Compute is higher than the C++
runtime in ort-web. Reclaiming it needs graph-fusion codegen or a
different runtime model — see the `tvm-vs-ort-webgpu-gap` memory
note for the architectural framing.

## Attempted but did not land

- **Dims_buf pool** on `WebGpuContext`. Kill per-kernel
  CreateBuffer/DestroyBuffer overhead by pooling into one shared
  buffer. Result: 40% regression (163 → 220 ms), reverted. Cause:
  WebGPU serializes `queue.writeBuffer` at the buffer level, not
  the byte level, so shared-pool writes force dispatches to
  serialize where separate per-kernel buffers were pipelined.
- **Batched command-buffer submit** — deferred, same risk class as
  the pool.
- **TVM autoscheduling** — not the right lever on this hardware.
  Native OpenVINO (2.7 ms) and ExecuTorch CPU (3.4 ms) are 100×
  faster than TVM's LLVM-CPU row (275 ms), so tuning that row
  wouldn't move the ranking.

## Addendum — FusedConv landed, hypothesis falsified

Task #1444 hypothesized that graph fusion was the dominant lever
based on a naive `163ms × 56/155 ≈ 59ms` extrapolation from the
`mobilenetv2-fused.ort` op-count analysis. To test it, `com.microsoft:1:FusedConv`
was implemented in the fork's browser-webgpu EP (fork commit
`fdc5c11`, five files, +481 LOC — kernel + WGSL + registration).

**Correctness:** 57/57 smoke + 7/7 real regression models pass;
byte-identical logits (argmax=470, argmax_value=15205.5010) on both
`mobilenetv2.ort` and `mobilenetv2-fused.ort`.

**Perf (warm p50, cognition Node+JSPI+WebGPU seam, 7 warm iters):**

  baseline (155 nodes, ORT_ENABLE_BASIC)      157 ms
  fused    ( 56 nodes, ORT_ENABLE_EXTENDED)   155 ms

Dead heat. **The graph-fusion hypothesis is falsified.** Per-kernel
framework overhead is not the dominant cost on this EP — per-kernel
compute is. Fusing Conv+BN+Add+Relu saves the tiny framework cost
of the tiny kernels while Conv itself remains the naive-loop
compute cost. Same principle likely applies to a hand-written
Conv+BN+Clip fusion pass.

The remaining 155 → 8.9 ms gap to `ort-web-webgpu` is **WGSL kernel
quality**, not dispatch count. Levers that would actually move it:
tiled Conv (cooperative W-panel loading into workgroup shared
memory), subgroup / wave-level reductions, per-shape kernel
specialization with `override` constants unrolling the K loop.

FusedConv is still worth keeping — it lets pre-optimized `.ort`
fixtures load without crashing on `FusedConv(1) not found`, and
removes an unknown-op hazard for any future model built at
ORT_ENABLE_EXTENDED. Memory: `ort-fork-fused-conv-perf-null`.

## Addendum — wasi:nn satisfier codec memcpy sweep

Chased follow-on (3) partially. Every wasi:nn satisfier translates
the spec's `list<u8>` tensor-data payload to its engine's typed
tensor variant (host:onnx-runtime.tensor-data has arms like
`float32(list<f32>)`); the prior implementation ran a per-element
loop of `chunks_exact + copy_from_slice + from_le_bytes + push`.
For a MobileNetV2 f32 input that's ~150K push iterations, and the
wasm codegen doesn't reliably fuse it into a bulk copy.

wasm32 is exclusively LE by spec, so `from_le_bytes` is a no-op
reinterpret. Converting all four satisfiers to
`ptr::copy_nonoverlapping` (which the wasm backend lowers to
`memory.copy`):

  fe1cb8e   wasi-nn-ort-component     (le_decode! + le_encode!)
  ea03f8d   wasi-nn-tvm-component     (same macro shape)
            wasi-nn-openvino-component
  c5cd136   wasi-nn-litert-component  (chunk_le fn + le_reserialize helper)

All four rebuild clean under `cargo component build --release`.
End-to-end perf measurement deferred: `scripts/compose-wasi-nn-ort-smoke.sh`
fails with a pre-existing `wasmos_compose` peer-pin skew ("missing
import `wasi:io/streams@0.2.6`" at pass-4 wrapper validation) —
unrelated to this change. When compose unblocks, re-run the
aggregator; expect measurable drops on `ort-wasi-nn` (296 ms) and
`ort-wasi-nn-xnnpack` (137 ms) rows above.

The WIT boundary itself is still a copy. Zero-copy across the seam
would require either a bytes-and-dtype resource variant in
host:{onnx,tvm,openvino,litert}-runtime, or a list-view codec in
wit-js-bindgen / wasmos-runtime-guest — both architectural changes
this session did not attempt. Memory: `wasi-nn-satisfier-codec-memcpy`.

## Follow-ons queued (revised)

1. **Tiled Conv WGSL kernel** — one-thread-per-tile with
   cooperative W-panel loading into workgroup shared memory.
   Standard optimizing-GPU-conv technique (cuDNN im2col+GEMM,
   Microsoft's specialized WGSL). Order-of-magnitude WGSL work
   but the actual perf lever for the `ort` row, now that fusion
   is off the table.
2. **IDataTransfer GPU↔CPU root-cause** — the latent bug that
   forced the `ORT_WEBGPU_CPU_INTERMEDIATES=1` env-var opt-out.
   Any future model with an unregistered op will hit it
   (AveragePool was the trigger for EfficientNet-Lite4; the
   underlying Memcpy miscompute is still there). Requires
   per-tensor byte-diff between CPU-EP and browser-webgpu EP
   for a small model.
3. **Compose blocker: `wasi:io/streams@0.2.6` peer-pin skew** —
   gates the wasi:nn codec sweep measurement, and any other change
   to the wasi-nn satisfiers. Root cause traced: the fork's
   `onnxruntime-wasi.component.wasm` imports wasi:* @ 0.2.6 (from
   wasi-sdk-33's built-in component-encoder adapter), while the
   wasi-stack shim at `~/git/_archive/wasi-rs/dist/*.component.wasm`
   exports @ 0.2.3. Every 2026-09-19/20 fork rebuild (readback
   investigation → FusedConv landing) picked up wasi-sdk-33's
   0.2.6 adapter, breaking the compose that worked against the
   2026-09-11 fork wasm. Fix paths: bump wasi-rs to 0.2.6 (correct
   direction — 0.2.6 is where wasi-p2 is now) or downgrade the fork
   adapter to 0.2.3 (wasi-sdk-32 or explicit `--adapter=` on
   link.sh's encoding step). See memory
   `compose-wasi-io-streams-026-skew` for the full trace.
4. **Zero-copy across the wasi:nn WIT seam** (architectural) —
   the codec sweep above only removes the per-element push
   overhead inside the satisfier; the outer `list<u8>` boundary
   is still a copy at each crossing. Two design options:
   bytes-and-dtype resource variant in host:*-runtime, or a
   list-view codec upstream in wit-js-bindgen /
   wasmos-runtime-guest.

## Artifacts published

- <https://claude.ai/artifact/UdYrFVCsS7Wq2fs1V4AwGn> — ORT-fork
  session arc, six-commit chronology + row comparison + counter
  dump.
- <https://claude.ai/artifact/EQtGSZWUutzTGpSSYXhMSJ> — five-engine
  matrix (ORT / LiteRT / TVM / ExecuTorch / OpenVINO), native lane
  vs wasi:nn seam vs JS peer, ordered by native speed.
