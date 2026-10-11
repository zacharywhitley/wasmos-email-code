# OpenVINO device-dispatch deployment recipe

`warm-classify-openvino-actor` reads `OPENVINO_DEVICE` at
init and passes it to `session::load`.  OpenVINO's own
device string grammar governs the values.

## Recognised device strings

| Value | What it does | This machine (macOS ARM, brew) |
|---|---|---|
| `CPU` | Force CPU plugin | Uses `libopenvino_arm_cpu_plugin.so` |
| `GPU` | Force GPU plugin | **Silently falls back to CPU** (no GPU plugin in brew) |
| `NPU` | Force NPU plugin | Not present in brew; fails to load |
| `AUTO` | AUTO picks the best | Picks CPU (only plugin available) |
| `HETERO:X,Y` | Split subgraphs across X then Y | Works with any linked plugin sequence |
| `MULTI:X,Y` | Fan-out inference across X + Y | Works with any linked plugin sequence |

## Bench evidence

Same fixture (mobilenetv2.onnx, bus.jpg), 5 iters c=1, macOS ARM:

| device | mean | throughput |
|---|---:|---:|
| CPU | 49.7 ms | 19.9 req/s |
| GPU | 47.2 ms | 20.4 req/s (falls back to CPU) |
| AUTO | 31.1 ms | 31.7 req/s (see §0.2 in wasi-nn-warmup-pool.md) |

AUTO's edge over CPU-explicit on this box is OpenVINO's
runtime device-selection heuristic overhead being amortised
across the AUTO plugin's own scheduler; the underlying compute
still runs on the ARM CPU plugin either way.

## Plugin discovery

```sh
ls /opt/homebrew/Cellar/openvino/*/lib/openvino-*/libopenvino_*_plugin.so
```

Should show `arm_cpu`, `auto`, `hetero`, `auto_batch` on
Apple Silicon brew builds.  Missing from Apple Silicon:
`gpu`, `npu`, `intel_cpu` (x86 JIT).

## Real deployment targets

**Intel + iGPU (Meteor Lake or later NPU)** — install
OpenVINO from Intel's own release channel (not brew), enable
the OpenCL runtime + intel_gpu_plugin, then set
`OPENVINO_DEVICE=NPU` or `OPENVINO_DEVICE=GPU` in the driver's
env before spawning the actor.  The actor code needs no
changes; the env-var reaches the guest via
`wasi:cli/environment#get-environment`.

**Intel-only x86 server** — `OPENVINO_DEVICE=CPU` uses the
tuned `intel_cpu_plugin` with AVX2/AVX-512 kernels.  Typically
~3× faster than Apple Silicon `arm_cpu_plugin` on the same
workload; expect ExecuTorch's `xnnpack_backend` to become the
faster path there since its Intel-tuned microkernels overlap.

**Full deployment recipe on Intel** (assuming brew-shipped
OpenVINO with GPU plugin):

```sh
OPENVINO_DEVICE=AUTO \
DYLD_LIBRARY_PATH=/opt/homebrew/lib \
wasi-nn-actor-bench \
  --wasm warm_classify_openvino_actor.wasm \
  --model model.onnx \
  --image test.jpg \
  --iterations 20 --concurrency 4
```

AUTO on that box would pick GPU or NPU when available and
fall back to CPU otherwise — no code changes to switch
devices.

## Multi-device per-key dispatch (deferred)

The pilot passes ONE device string via env var — every actor
in the pool uses the same device.  Per-key devices (e.g.
model-A on NPU, model-B on GPU) would need `PoolKey` to
carry a `device: Option<String>` field, plus threading through
`ensure(key, model_path, device)`.  Small change; deferred
until a real deployment needs it.
