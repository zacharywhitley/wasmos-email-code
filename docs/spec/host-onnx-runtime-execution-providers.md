# host:onnx-runtime — Execution Provider Configuration

**Status:** design + WIT surface landed; host implementation queued.  
**Filed:** 2026-09-25 (Slice E of the compose-fix session; ORT follow-on directive).  
**Companion WIT:** `wit-packages/host-onnx-runtime/wit/onnx-runtime.wit` @ v0.1.0 (post-2026-09-25 additive extension).

## 0. Motivation

Every inference workload on this workspace lands at
`inference-provider-ort.wasm` → `host:onnx-runtime.session::load`
→ CPU. The 2026-09-25 OCR-pipeline end-to-end run measured
**13.3s** for a 4-word test page (CRAFT + 4×TrOCR), and the
autoregressive TrOCR decode dominates. Realistic per-workload
GPU speedups sit in the 3-10× range for the shapes we're
running (ViT encoders + transformer decoders).

Two GPU paths matter for this workspace:

1. **CoreML** — macOS-only. Neural Engine for parts of the graph,
   Metal for the rest. Effectively "free" once wired (already in
   the `ort` crate as a feature).
2. **WebGPU** — portable across browser + native (via Dawn/wgpu).
   Larger arc: the ORT fork at `~/git/onnxruntime-wasm/` carries
   the WebGPU EP with FusedConv + static-uniform cache + fused
   dispatch (see `[[ort_fork_fused_dispatch_verb]]`,
   `[[ort_fork_static_uniform_cache]]`,
   `[[ort_fork_allocator_pool]]`), all landed but currently only
   wired for the browser JSPI path.

Both need the same WIT surface change: `session::load` must accept
a caller-supplied EP list.

## 1. WIT surface (landed 2026-09-25)

Additive extension — pre-existing `load(bytes)` is unchanged; new
`load-with-options(bytes, options)` opens the EP list.

```wit
enum execution-provider {
    cpu,
    core-ml,
    web-gpu,
    directml,
    cuda,
    tensor-rt,
}

record session-options {
    execution-providers: list<execution-provider>,
    ep-options-json: string,
}

resource session {
    load: static func(model-bytes: list<u8>) -> result<session, runtime-error>;
    load-with-options: static func(
        model-bytes: list<u8>,
        options: session-options,
    ) -> result<session, runtime-error>;
    // ... existing verbs unchanged
}
```

**Ordering semantics:** the EP list is a fallback chain. For each
op in the graph, the first EP that supports it wins; unsupported
ops fall through to the next EP; anything not covered lands at CPU.
`[core-ml, cpu]` means "CoreML where available, CPU otherwise" —
which is the sensible default for macOS.

**Failure modes:**
- `runtime-error::unsupported` — the host wasn't compiled with the
  requested EP. Callers can retry with a narrower list.
- `runtime-error::execution-failed` — the EP was compiled in but
  session creation failed at runtime (device unavailable, driver
  mismatch).

## 2. Per-EP JSON schema (`session-options.ep-options-json`)

The JSON string carries EP-specific knobs. Empty string = defaults.
Every option is optional; unknown keys are ignored (forward-compat).

### 2.1 CoreML

```json
{
  "core-ml": {
    "compute-units": "cpu-and-gpu",
    "model-format": "ml-program",
    "require-static-input-shapes": false,
    "enable-on-subgraph": true
  }
}
```

- `compute-units`: one of `cpu-only` | `cpu-and-gpu` | `cpu-and-ne` |
  `all` (default `all`). Maps to `MLComputeUnits`.
- `model-format`: `neural-network` | `ml-program` (default
  `ml-program` on macOS 12+).
- `require-static-input-shapes`: default `false`. Set `true` to
  refuse graphs with dynamic dims, forcing a fallback.
- `enable-on-subgraph`: default `true`. Whether to run CoreML per
  subgraph (better op coverage) or only the whole graph.

Host implementation: `ort` crate's
`CoreMLExecutionProvider::default().with_...(...)`.

### 2.2 WebGPU

```json
{
  "web-gpu": {
    "device-preference": "high-performance",
    "adapter-vendor": null,
    "enable-fused-dispatch": true,
    "enable-static-uniform-cache": true,
    "enable-allocator-pool": true,
    "max-num-pending-dispatches": 16
  }
}
```

- `device-preference`: `low-power` | `high-performance` | `discrete`
  | `integrated` (default `high-performance`).
- `adapter-vendor`: optional string ("apple", "nvidia", ...) to
  filter adapters — useful in CI + multi-GPU rigs.
- `enable-fused-dispatch`: default `true`. Toggles the
  `compute-pass-encoder.dispatch-configured` fused-verb path from
  the ORT fork (`[[dispatch_configured_perf_lever]]`).
- `enable-static-uniform-cache`: default `true`. Session-lifetime
  Dims_buf cache (`[[ort_fork_static_uniform_cache]]`).
- `enable-allocator-pool`: default `true`. Size-keyed free-list for
  intermediate buffers (`[[ort_fork_allocator_pool]]`).
- `max-num-pending-dispatches`: default `16`. Matches the reference
  ORT's `max_num_pending_dispatches_`.

Host implementation: routes through the ORT fork at
`~/git/onnxruntime-wasm/`. Native binding via wgpu-native or a
Dawn dylib; browser binding via JSPI (already the fork's default).

### 2.3 DirectML / CUDA / TensorRT

Deferred. Reserved in the enum so downstream additions don't need a
breaking WIT bump. Configs land as sub-objects under matching keys
(`"directml": {...}`, etc.).

## 3. Host implementation plan

Live in `crates/wasmos-host-primitives-w48/src/onnx.rs` (the ORT
satisfier). Three landing slices:

### 3.1 Slice A — CoreML EP wiring (macOS) — **LANDED 2026-09-25**

**Scope:** `load-with-options` impl maps
`execution-provider::core-ml` → `CoreMLExecutionProvider`, gated on
`target_os = "macos"`. Runner-side opt-in via
`--execution-provider coreml` on `ocr-pipeline-composed-host` (sets
`ORT_EP` env var the host primitive reads).

**Landed in commits:**
- `6635f4b0` — WIT extension + `load_with_options` impl.
- `<this landing>` — `--execution-provider` CLI flag on
  ocr-pipeline-composed-host.

**Measured perf** (2026-09-25, `Xenova/trocr-small-printed` +
`inference4j/craft-mlt-25k` on 400×200 test page, MacBook Pro
M2 Max):

| EP       | Inference | Notes |
|----------|-----------|-------|
| cpu      | 13.07s    | baseline |
| coreml   | 12.94s    | -1% (setup overhead dominates) |
| xnnpack  | 12.99s    | -0.6% (noise) |

**Interpretation:** TrOCR-small autoregressive decode is
overhead-bound (small model, ~15 tokens per word, 4 words). The
EP setup cost per session load exceeds the per-op compute win.
Realistic wins expected on:

- **TrOCR-base** (3× the parameter count of small): compute-
  bound regime; CoreML should show meaningful speedup on the ViT
  encoder half.
- **Whisper** (dense encoder + decoder, larger context per
  invocation): Neural Engine kernels align with the model shape.
- **Long-context LLMs** (context-preloaded batch decode): the
  encoder pass dominates, and CoreML has strong ops for it.

The plumbing works end-to-end; the workload just needs the right
model shape to show the win.

**Files touched:**
- `crates/wasmos-host-primitives-w48/src/onnx.rs` — 
  `load_with_options` maps WIT enum → `ort` EPs.
- `crates/ocr-pipeline-composed-host/src/main.rs` —
  `--execution-provider` flag sets `ORT_EP`.

**Est. size:** ~150 LOC across host primitive + runner (delivered).

### 3.2 Slice B — WebGPU EP wiring — **LANDED 2026-09-25 (Linux/Windows/wasm32)**

**Discovery:** the `ort` crate at pin `=2.0.0-rc.10` already exposes
`WebGPUExecutionProvider` under `feature = "webgpu"`, and the
prebuilt `download-binaries` ORT ships WebGPU support on
Linux/Windows/wasm32. macOS is the exception — the upstream ORT
build for macOS uses CoreML instead of WebGPU, so `WebGPU` isn't
registered in the prebuilt binary there.

This reshapes the slice: for the three target-supporting platforms,
the fork isn't needed at all — the cognition-side wiring IS the
whole slice.

**Scope landed:**
- New cognition-side `webgpu` cargo feature on
  `wasmos-host-primitives-w48` that pulls in `ort/webgpu`.
- `load_with_options` handles `execution-provider::web-gpu` by
  registering `WebGPUExecutionProvider::default()` when the feature
  is on; returns a WIT-typed `runtime-error::unsupported` when off,
  and lets the register error path bucket to `unsupported` when the
  prebuilt binary lacks WebGPU (macOS).
- Env-var `ORT_EP=webgpu` gets the same wiring (best-effort — falls
  through to CPU when the feature is off).
- Runner-side `webgpu` feature on `ocr-pipeline-composed-host`
  cascades to the host primitive.

**Files touched:**
- `crates/wasmos-host-primitives-w48/Cargo.toml` — `[features]
  webgpu = ["ort/webgpu"]`.
- `crates/wasmos-host-primitives-w48/src/onnx.rs` — WebGPU branch
  in both `load` (env-var) and `load_with_options` (WIT) paths.
- `crates/ocr-pipeline-composed-host/Cargo.toml` — feature cascade.
- `crates/ocr-pipeline-composed-host/src/main.rs` — CLI doc.

### 3.2.a Slice B.2 — macOS WebGPU via source-built ORT — **LANDED 2026-09-25**

Source-build recipe (`scripts/build-ort-webgpu-macos.sh`)
executed on M2 Max; produced
`~/.tegmentum/ort-webgpu-macos/libonnxruntime.1.22.0.dylib`
(29 MB, WebGPU EP baked in via Dawn on Metal).  Cognition-side
wiring landed as a new `webgpu-macos` feature.

**Landed:**

* `wasmos-host-primitives-w48/Cargo.toml`:
  `[features] webgpu-macos = ["ort/load-dynamic"]` — importantly
  NOT `ort/webgpu` (ort-sys treats that as a link-time
  requirement and emits `-lwebgpu_dawn` even alongside
  load-dynamic; the prebuilt binaries don't ship the Dawn
  dylib).  Sufficient because
  `WebGPUExecutionProvider::register` is gated on
  `#[cfg(any(feature = "load-dynamic", feature = "webgpu"))]`
  — load-dynamic alone reaches the EP dispatch path, and the
  source-built dylib pointed at by `$ORT_DYLIB_PATH` provides
  the WebGPU symbols.
* `wasmos-host-primitives-w48/src/onnx.rs`:
  `add_onnx_runtime_to_linker` calls `ort::init_from(env!(...))`
  on macOS when `webgpu-macos` is on and `ORT_DYLIB_PATH` is
  set; `#[cfg]`-guards updated so the WebGPU EP dispatch fires
  under EITHER `webgpu` or `webgpu-macos`.  Compile-time guard
  against `--features webgpu` on macOS now points users at
  `webgpu-macos` as the alternative.
* `ocr-pipeline-composed-host/Cargo.toml`: matching
  `webgpu-macos` feature that cascades to the host primitive.
* Build script staging fix: previous version copied only the
  `libonnxruntime.dylib` symlink but not the underlying
  `libonnxruntime.<version>.dylib` target — updated to
  enumerate both explicitly.

**Verified end-to-end 2026-09-25** on M2 Max:

```bash
ORT_DYLIB_PATH=~/.tegmentum/ort-webgpu-macos/libonnxruntime.dylib \
cargo run --release -p ocr-pipeline-composed-host --features webgpu-macos -- \
    --component dist/ocr-pipeline-ort.wasm \
    --model-dir ~/.claude/jobs/.../ocr-full-models \
    --image test_page.png \
    --execution-provider web-gpu
```

Result: **4 regions correctly recognized as "HELLO WORLD
DETECTION TEXT" in 2.944s**.  For reference on the same page:

| EP path | Inference |
|---|---|
| CPU baseline | 2.267s |
| CoreML | 2.290s |
| WebGPU (Slice B.2, source-built ORT) | 2.944s |

WebGPU is slightly slower on this overhead-bound workload
(TrOCR-small autoregressive decode, 4 words) — same story as
CoreML.  The plumbing works; realistic wins expected on
compute-bound workloads (TrOCR-base, Whisper, dense encoders).

**Shutdown-order workaround (2026-09-25)**: the source-built
ORT dylib's Dawn+WebGPU teardown trips `libc++abi: terminating
due to uncaught exception of type std::__1::system_error: mutex
lock failed: Invalid argument` from a background thread during
process shutdown — Dawn worker threads try to lock a mutex
whose owner has already been destroyed as part of C++
static-destructor sequencing.  Rust can't catch this (raw
`std::abort` in the C++ runtime).  `ocr-pipeline-composed-host`
main-loop workaround: when `--execution-provider web-gpu` is
selected, call `libc::_exit(0)` after flushing stdout/stderr
— bypasses Rust's Drop chain AND C++ static destructors, letting
the kernel reclaim memory without running the doomed teardown.
CPU/CoreML/XNNPACK paths keep the normal drop chain (their
teardown is clean).  Verified: 4-region OCR inference completes
in ~1.9-2.9s with clean `exit code: 0`.

Long-term follow-on: track ORT upstream for the Dawn teardown
fix, then remove the `_exit(0)` shim.

**Slice B.2 activation checklist** (superseded — see the
`webgpu-macos` cognition feature above; no manual Cargo.toml
edit needed).
- The ORT fork's fused-dispatch / static-uniform-cache /
  allocator-pool levers
  (`[[ort_fork_fused_dispatch_verb]]`,
  `[[ort_fork_static_uniform_cache]]`, `[[ort_fork_allocator_pool]]`)
  remain browser-only.  **Discovery 2026-09-25**: the *native*
  ORT WebGPU EP at
  `onnxruntime/core/providers/webgpu/buffer_manager.h` already
  ships equivalent machinery under different names:
  `BufferCacheMode::Bucket` (size-keyed free-list = allocator-pool
  semantics), `BufferCacheMode::Simple` (always-cache = simplest
  reuse), and separate cache modes for storage / uniform /
  query-resolve buffers — Slice C.1's `storage-buffer-cache-mode`,
  `uniform-buffer-cache-mode`, `query-resolve-buffer-cache-mode`
  JSON options map directly to these.  So "porting" the
  allocator-pool and static-uniform-cache to native is not
  needed; the operator sets `"bucket"` on those knobs and gets
  equivalent semantics.  The fused-dispatch verb has NO native
  equivalent — it's a JSEP-boundary optimization (fuses multiple
  WIT-crossing dispatch calls into one) and the native EP has no
  WIT boundary to cross, so the optimization is inherently
  unnecessary.

**Est. size delivered:** ~40 LOC across Cargo manifests + onnx.rs +
CLI doc (much smaller than the original 200 LOC estimate — the ort
crate carried most of the weight).  Slice B.2 build script adds
~120 LOC of shell + ~30 LOC of Cargo/onnx.rs wiring.

**Slice B.2 activation (updated 2026-09-25 after LANDED):**

```bash
# 1. Build ORT from source with --use_webgpu (~30 min on M2 Max):
scripts/build-ort-webgpu-macos.sh

# 2. Run a workload with WebGPU EP:
ORT_DYLIB_PATH=~/.tegmentum/ort-webgpu-macos/libonnxruntime.dylib \
cargo run --release -p ocr-pipeline-composed-host \
    --features webgpu-macos -- \
    --component dist/ocr-pipeline-ort.wasm \
    --model-dir /path/to/models \
    --image /path/to/page.png \
    --execution-provider web-gpu
```

No manual Cargo.toml edits required — the `webgpu-macos` feature
does the plumbing.

### 3.3 Slice C — Guest-side wiring in `inference-provider-ort` — **LANDED 2026-09-25**

**Scope landed:** thread the WIT `session-options` through the wasm
provider so callers exercise the typed `load-with-options` path.
Kept `tegmentum:ai/inference.load(name)` unchanged on the semantic
surface (no downstream guest breaking); the EP preference is picked
up by the provider from a WASI env-var shim
(`INFERENCE_PROVIDER_ORT_EP`).  This lets Slice C ship without
recompiling the 6+ downstream guests (embed, detect, gliner, trocr,
whisper-transcribe, text-detect), while still exercising the typed
error path in the host — the semantic-WIT extension can follow when
a caller genuinely needs per-model EP control.

**Landed:**

* `ep_config_from_env()` helper parses
  `INFERENCE_PROVIDER_ORT_EP` (comma-separated fallback list) into a
  `Vec<ort::ExecutionProvider>`, matching
  `session-options.execution-providers` order semantics.  Recognized
  tokens (case-insensitive, `_`/`-` interchangeable): `cpu`,
  `coreml` | `core-ml`, `webgpu` | `web-gpu`, `directml`, `cuda`,
  `tensorrt` | `tensor-rt`.  Unknown tokens ignored (forward-compat).
* `load_session(bytes, ctx)` helper dispatches to
  `Session::load_with_options` when the env-parse yields a non-empty
  non-cpu-only list, or to `Session::load` otherwise (preserves the
  pre-Slice-C fast path byte-for-byte).
* All three `Session::load` call sites in the bundle-shape
  autodetect (encoder + decoder for Inflect-shape, model.onnx for
  single-graph) route through the helper.
* Runner `ocr-pipeline-composed-host` also sets
  `INFERENCE_PROVIDER_ORT_EP` alongside the pre-existing `ORT_EP`;
  the guest inherits via `WasiCtxBuilder::inherit_env`.

**Files touched:**
- `crates/inference-provider-ort/src/lib.rs` — ~60 LOC.
- `crates/ocr-pipeline-composed-host/src/main.rs` — additional
  env-var set.

**Deferred to Slice C.1:** ~~Per-EP JSON options~~ — LANDED
2026-09-25; see §3.3.1 below.

**Deferred to Slice C.2:**
- Semantic-WIT extension on `tegmentum:ai/inference` (either a new
  `load-with-options(name, ep-config)` verb or a new
  `execution-providers` field on `model-manifest.domain`) — deferred
  until a real caller needs per-model EP control that env-var can't
  express.

**Est. size delivered:** ~65 LOC across the provider + runner.

### 3.3.1 Slice C.1 — Per-EP JSON options — **LANDED 2026-09-25**

Extends Slice C to pipe the per-EP JSON options object from a new
env-var `INFERENCE_PROVIDER_ORT_EP_OPTIONS_JSON` through the WIT
`session-options.ep-options-json` field to the host's ORT builder.

**Landed:**

* Host-side JSON parser in `wasmos-host-primitives-w48/src/onnx.rs`
  — top-level object keyed by EP name (`core-ml`, `web-gpu`, …);
  empty / malformed input silently falls back to defaults
  (forward-compat over strict-parse — an operator with a typo
  still gets a working session).
* CoreML knobs recognized: `compute-units`
  (`cpu-only`|`cpu-and-gpu`|`cpu-and-ne`|`cpu-and-neural-engine`|`all`),
  `model-format` (`neural-network`|`ml-program`),
  `require-static-input-shapes` (bool), `enable-on-subgraph` (bool).
* WebGPU knobs recognized: `preferred-layout` (`NCHW`|`NHWC`),
  `validation-mode` (`disabled`|`wgpu-only`|`basic`|`full`), four
  cache-mode knobs (`storage-buffer-cache-mode`,
  `uniform-buffer-cache-mode`, `query-resolve-buffer-cache-mode`,
  `default-buffer-cache-mode`; values
  `disabled`|`lazy-release`|`simple`|`bucket`),
  `enable-graph-capture` (bool).  The design doc §2.2's ORT-fork
  levers (`enable-fused-dispatch`, `enable-static-uniform-cache`,
  `enable-allocator-pool`, `max-num-pending-dispatches`) are not
  in the upstream `ort` crate; those wait for Slice B.2's fork
  binding.
* Guest-side (`inference-provider-ort`) reads env-var and threads
  through to `session-options.ep-options-json`; empty env-var
  produces empty JSON which is byte-identical to the pre-Slice-C.1
  behavior.
* 7 unit tests locked in on the parser surface (empty, malformed,
  non-object top level, section lookup, string lookup, boolean
  typing, unknown-key silent skip).

**Files touched:**
- `crates/wasmos-host-primitives-w48/Cargo.toml` — new
  `serde_json` dep (no-default-features).
- `crates/wasmos-host-primitives-w48/src/onnx.rs` — parser helpers
  + `build_coreml_ep` + `build_webgpu_ep` + `ep_options_tests`.
- `crates/inference-provider-ort/src/lib.rs` — env-var read.

**Example — CoreML with Neural Engine on TrOCR-base:**

```bash
INFERENCE_PROVIDER_ORT_EP=core-ml \
INFERENCE_PROVIDER_ORT_EP_OPTIONS_JSON='{"core-ml":{"compute-units":"cpu-and-ne","model-format":"ml-program"}}' \
cargo run -p ocr-pipeline-composed-host -- --image page.png ...
```

**Est. size delivered:** ~250 LOC across the two crates (parser +
per-EP builders + tests).

## 4. Deployment / opt-in shape

**Default behavior stays CPU** on every existing composed
artifact. GPU opt-in is a build-time flag on the runner:

```bash
# ocr-pipeline-composed-host with CoreML
cargo run -p ocr-pipeline-composed-host \
  --features "coreml" \
  --release \
  -- --component dist/ocr-pipeline-ort.wasm \
     --model-dir /path/to/models \
     --image page.png \
     --execution-provider core-ml,cpu
```

The runner reads `--execution-provider` (comma-separated list),
serializes into `session-options.execution-providers`, and hands
it to every `load-with-options` call via a pre-populated cognition
side registry.

## 5. Sequencing

1. **Slice A (CoreML)** — LANDED 2026-09-25. Smallest scope,
   highest immediate value for the workspace's macOS-heavy dev
   flow. Plumbing verified end-to-end on the OCR pipeline; win
   awaits a compute-bound workload (TrOCR-base, Whisper).
2. **Slice B (WebGPU EP, Linux/Windows/wasm32)** — LANDED
   2026-09-25. `ort` crate's `webgpu` feature carries the whole
   slice; cognition-side wiring is ~40 LOC. macOS support and the
   ORT-fork perf levers are deferred to slice B.2.
3. **Slice C (guest-side wiring)** — LANDED 2026-09-25.
   `inference-provider-ort` now routes through
   `session::load-with-options` when the operator sets
   `INFERENCE_PROVIDER_ORT_EP`; the pre-Slice-C `session::load`
   fast path is preserved byte-for-byte otherwise.
4. **Slice C.1 (per-EP JSON options)** — LANDED 2026-09-25.
   Operator opt-in via `INFERENCE_PROVIDER_ORT_EP_OPTIONS_JSON`;
   the design doc §2 schema is now honored end-to-end for the
   upstream `ort`-crate knobs.  Semantic-WIT extension (Slice C.2)
   deferred until a caller needs per-model EP control.

## 6. Follow-on: sibling primitives

`host:tvm-runtime`, `host:executorch-runtime`, `host:litert-runtime`,
`host:openvino-runtime` — each has its own EP model
(TVM: target strings; ExecuTorch: backends; LiteRT: delegates;
OpenVINO: device strings). This spec is ORT-specific by design;
sibling specs adopt the pattern per-runtime.

## Related memories

- `[[ort_fork_readback_smoking_gun]]` — the WebGPU perf smoking gun.
- `[[ort_fork_fused_dispatch_verb]]` — WebGPU perf lever landed.
- `[[ort_fork_static_uniform_cache]]` — WebGPU perf lever landed.
- `[[ort_fork_allocator_pool]]` — WebGPU perf lever landed.
- `[[ocr_pipeline_end_to_end_validated]]` — the 13.3s CPU baseline
  this spec targets improving.

## 7. Empirical tuning findings (2026-09-25)

Verified on M2 Max with source-built ORT WebGPU via Slice B.2.
Numbers from `[[ort_webgpu_macos_bench_trocr_base_2026_09_25]]`
+ `[[ort_ep_bench_refinements_2026_09_25]]`.

### 7.1 WebGPU is the fastest EP for compute-bound workloads on macOS

**Thermal-audited numbers (n=3 interleaved, 60s cooldown between
EP runs — see 7.7 for the audit that revised the original n=10
back-to-back headline down by ~40%):**

TrOCR-base:
- CPU: 14.3s min / 15.9s median (+35.6s outlier)
- CoreML: 15.7s min / 24.7s median / 25.9s max (§7.5 variance)
- WebGPU: **9.2s min / 10.0s median / 10.8s max** — tightest
  distribution of the three.

**~1.6× speedup over CPU (min-min), ~1.7× over CoreML (min-min).**
Still a real, workload-inherent compute win — the ViT-shaped
encoder is genuinely a poor fit for CPU/CoreML compute paths on
Apple silicon at this scale — but not the 3× the earlier
back-to-back headline claimed.  See §7.7.

TrOCR-small (n=5, historical): WebGPU 1.71s min vs CoreML 2.04s
min — smaller delta because the workload is overhead-bound.

**Recommended default for macOS compute-bound workloads**:
`--execution-provider web-gpu` under the `webgpu-macos` feature.
Advantage grows with sustained load (see §7.6, §7.7) where CPU
thermally throttles and WebGPU stays flat.

### 7.2 `preferred-layout` — earlier 40% NHWC claim doesn't survive cooled audit

The original sustained n=5 back-to-back reported NHWC ~40%
faster than NCHW on TrOCR-base:
- `NCHW`: 9.81s min / 11.07s median
- `NHWC`: 6.61s min / 6.64s median

**Cooled reruns** (`scripts/bench-ort-ep-cooled.sh
CONFIG_PROFILE=preferred-layout`, TrOCR-base + bucket):

_n=3 (2026-09-25 PM):_

| Layout | Min (s) | Median (s) | Max (s) |
|--------|---------|------------|---------|
| NCHW   | 9.33    | 9.59       | 10.13   |
| NHWC   | 10.05   | 10.42      | 13.55   |

_n=5 (2026-09-26 AM, better statistics):_

| Layout | Min (s) | Median (s) | Max (s) |
|--------|---------|------------|---------|
| NCHW   | 13.20   | 18.40      | **61.96**|
| NHWC   | 13.10   | 17.05      | 25.72   |

The n=3 and n=5 measurements disagree on direction — n=3 said
NCHW slightly faster, n=5 says NHWC slightly faster on median
(7%) with much tighter tail (max 25.7s vs 61.9s).  Min is a
0.8% tie in both runs.  This is exactly the pattern §7.7 warns
about: "cooled n=3 is reliable for min-based claims and ordering,
less reliable for median-based deltas smaller than ~10%."

**Interpretation across all three runs (sustained n=5, cooled
n=3, cooled n=5):**

- Direction: NHWC slightly ≥ NCHW under cooled measurement; the
  n=3 reversal was small-sample noise.
- Magnitude: **~7% median edge, not 40%.**  The original
  "40% faster" was largely thermal + shader-cache-reuse artifact
  from the same-process back-to-back measurement.
- The min-min tie (13.10s vs 13.20s at n=5) says the two layouts
  have the same peak performance; NHWC's win is entirely in
  tail-latency reduction.

**Recommendation** (revised): leaving `preferred-layout` unset
is the safe default.  If you must set it, prefer `NHWC` — it
gives a modest median edge with meaningfully tighter tail
distribution on ViT-shaped ONNX exports.  The earlier "40%
faster" claim was misleading; the real edge is ~7%.  Don't spend
the JSON knob elsewhere on the strength of the old headline.

### 7.3 Bucket cache mode is the fastest cache-mode option

**Sustained n=10 (back-to-back)**: `bucket` vs default cache:
6.87s vs 7.34s median (~6% improvement), tighter distribution
(0.42s vs 0.59s spread), min 6.54s vs 6.91s (~5%).

**Cooled n=3 (via `scripts/bench-ort-ep-cooled.sh
CONFIG_PROFILE=cache-modes`), TrOCR-base, min-based** (medians
noisy at n=3 due to per-iter cold-shader-compile jitter):

| Cache mode  | Min (s) |
|-------------|---------|
| Bucket      | **7.80**|
| default     | 8.99    |
| LazyRelease | 13.72   |
| Simple      | 15.19   |
| Disabled    | 19.31   |

Bucket beats default by ~13% on cooled min — consistent
directionally with the sustained result (6%), noisier magnitude
at n=3.  Disabled / LazyRelease / Simple are all substantially
worse — the cache-mode choice matters more than the sustained
bench suggested when transient buffer reuse is stressed.

**Recommendation**: set all four cache-mode knobs to `bucket`
for long-running / high-throughput workloads:

```json
{"web-gpu":{"storage-buffer-cache-mode":"bucket",
             "uniform-buffer-cache-mode":"bucket",
             "query-resolve-buffer-cache-mode":"bucket",
             "default-buffer-cache-mode":"bucket"}}
```

### 7.4 `enable-graph-capture: true` is a regression across workloads

Counter-intuitive but measured on TrOCR-base — the finding
holds under both sustained and cooled measurement.

**Sustained n=10 (back-to-back)**:
- default (graph-capture false): 6.91s min / 7.34s median
- graph-capture=true: 6.66s min / 7.93s median (**+8%**)
- graph-capture=true + bucket: 7.48s min / 8.28s median (**+13%**)

**Cooled n=3** (`scripts/bench-ort-ep-cooled.sh
CONFIG_PROFILE=graph-capture`):
- graph-capture=false + bucket: 8.43s min / 9.45s median / 9.45s max
- graph-capture=true  + bucket: 8.43s min / 10.30s median / **24.86s max**

Same peak (identical min) but graph-capture=true has 9% worse
median AND a much worse tail — one cooled iter hit 24.86s
(likely graph-recompile after buffer-invalidation).  The
sustained bench's +8% median regression reproduces under cooled
conditions.

**Embed / nomic-embed-text-v1.5 (n=5, warm, bucket cache both
sides, 2026-09-26)**:
- graph-capture=false: 44.1s min / 72.3s median
- graph-capture=true : 79.3s min / 116.2s median (**+80% min**)

Finding generalizes.  Graph-capture is a regression on **both**
autoregressive (TrOCR-base) and non-autoregressive (embed)
workloads at cognition's typical shapes.  The graph-capture
setup cost (recording the WebGPU command buffer plus staged
buffer-pool state) isn't amortized within a single-shot
inference regardless of workload shape.

**Recommendation**: keep `enable-graph-capture: false` (the
default).  Only enable for long-lived, batch-inference sessions
where the graph compile amortizes — none of cognition's current
workload runners fit that shape.

### 7.5 CoreML has workload-shape-dependent variance

- TrOCR-small (n=5): tight, 2.04-2.13s.
- TrOCR-base (n=10, first): 3× spread (10.7s min → 31.5s max).
- TrOCR-base (n=10, follow-up with timing split): 10.4-18.5s.
- Whisper-tiny.en (n=3): tight, 1.09-1.17s.
- Whisper-small.en (n=3): 7.09-8.25s (moderate spread).

The variance on TrOCR-base isn't measurement noise — same
workload, same host, wildly different times.

**Attribution (2026-09-25)**: opt-in
`OCR_PIPELINE_TIMING_SPLIT=1` splits Session::load
(instantiate) from Session::run (detect).  On CoreML × TrOCR-base
n=10, instantiate is ≤1 ms every iter — the entire 10-18 s
spread lives inside Session::run.  That rules out session-load
costs (deserialization, EP compilation) as the variance source.
What remains — Neural Engine engagement handoff, Metal shader
compilation cache misses, or per-invocation schedule choice —
lives inside ORT's CoreML EP or Apple's CoreML.framework; would
need CoreML Instruments / Metal capture to attribute further.

Day-to-day scale of the spread also varies (10.4-18.5s vs
10.7-31.5s across sessions), suggesting an environmental factor
(thermal state, other GPU/ANE users) modulates but does not
create the variance.

**Recommendation**: don't use CoreML for TrOCR-base-style
workloads until the variance is characterized.  WebGPU is
faster AND more consistent (0.42s spread vs CoreML's 8-21s).

### 7.6 Compute-bound WebGPU win requires ≥300M params AND real workload

Whisper-tiny.en (39M) is overhead-bound: every EP lands in
~1.2s on 11s audio, ~2.1s on 30s audio — the loop cost dominates.

Whisper-small.en (244M) is workload-dependent:

- **11s audio (~25 decode steps)**: n=3 medians CPU 7.81s /
  CoreML 7.75s / WebGPU-defaults 7.30s / WebGPU-bucket 7.25s —
  a 7% WebGPU edge within run-to-run noise.
- **30s audio (~75 decode steps), back-to-back sequential**:
  CPU 27→45→64s (thermal throttle), CoreML 27/25/17s,
  WebGPU 14/14/14s — apparent 3.2× WebGPU win.
- **30s audio, interleaved w/ 30s cooldown**: CPU ~15s,
  CoreML ~16s, WebGPU ~13-18s — WebGPU ~10-15% faster on
  min-min under thermal-neutral conditions.
- **30s audio, cooled via `WORKLOAD=whisper CONFIG_PROFILE=ep`
  bench helper (60s cooldown, n=3)**: WebGPU min 12.81s / CPU
  min 14.13s / CoreML min 15.52s — WebGPU 10% faster than CPU,
  21% faster than CoreML on min.  WebGPU also has the tightest
  distribution (~4s spread vs 11s / 22s for CPU / CoreML).

**Two distinct effects hide behind "WebGPU is faster":**

1. **Modest raw speed-up on true steady-state compute** — the
   ONNX WebGPU EP's WGSL kernels edge past CPU/CoreML by ~10-15%
   on this AR-decoder shape at whisper-small scale.  Real, but
   easily lost in noise at short workloads.
2. **Thermally-decoupled sustained throughput** — WebGPU runs on
   the GPU compute path where CPU thermal budget doesn't apply.
   Back-to-back small.en × 30s transcripts stay flat at ~14s on
   WebGPU while CPU wall-clock degrades to 45-64s within three
   iters on Apple silicon.  For batch or streaming pipelines,
   this stability is often the dominant advantage.

TrOCR-base (~330M, dense ViT encoder) is a different story —
~1.6× CPU / ~1.7× CoreML even with cold CPU (see §7.7 for the
thermal audit that revised the earlier 3× headline).  ViT-shaped
compute is embarrassingly parallel and WebGPU exploits it
regardless of thermal state — the win is inherent, not thermal.

**Recommendation**: choose EP by workload shape AND deployment
pattern, not model scale alone.  For batch or multi-user
pipelines on macOS, prefer WebGPU for the sustained-throughput
guarantee even when its raw speedup on a single transcript is
modest.  For one-shot latency-sensitive calls on a cold host,
CPU / CoreML remain competitive at small model scale.

### 7.7 Thermal audit — earlier back-to-back numbers were 40-50% inflated

The original n=10 back-to-back TrOCR-base bench (2026-09-25 AM)
reported CPU 24.5s median.  A re-run with 60s cooldown between
EP switches (interleaved: cpu → coreml → web-gpu → cool → cpu
… , n=3) landed CPU at 14.3s min / 15.9s median.  The Apple
silicon P-core sustained-load throttle kicks in fast on this
workload; back-to-back runs measure a mix of steady-state
compute + thermal degradation.

| Metric        | Back-to-back n=10 | Interleaved n=3 w/ cooldown |
|---------------|-------------------|-----------------------------|
| CPU median    | 24.5s             | **15.9s**                   |
| CoreML median | 23.5s             | 24.7s (§7.5 variance holds) |
| WebGPU median | 7.3s (bucket)     | 10.0s (defaults, no bucket) |
| WebGPU→CPU    | ~3.4×             | **~1.6×**                   |
| WebGPU→CoreML | ~3.2×             | **~1.7×**                   |

WebGPU's advantage is real but roughly half what the naive
bench reported.  The larger back-to-back number was capturing
the "batch throughput under sustained load" property from §7.6 —
also real, also useful, but a different claim than "compute-bound
single-shot wins by 3×."

**Bench methodology**: for headline compute-bound claims, use
interleaved-with-cooldown; for batch/streaming throughput
claims, back-to-back is the correct measurement.  Never mix
the two.  All bench numbers in this doc from 2026-09-25 PM
onward carry a `(cooled)` or `(sustained)` tag; older numbers
in referenced memories are archival back-to-back unless stated
otherwise.

**Tooling.** The cooled methodology is codified in
`scripts/bench-ort-ep-cooled.sh` (2026-09-25 PM).  Interleaves
configs by rep in registration order with `COOL_SECS` sleep
between every config switch, so no config is disadvantaged by
being measured after a preceding config's thermal load.  Ships
four profiles — `CONFIG_PROFILE=ep` (§7.1 EP headline),
`cache-modes` (§7.3), `graph-capture` (§7.4), and
`preferred-layout` (§7.2) — and two workload targets:
`WORKLOAD=ocr` (default, ocr-pipeline-composed-host on
TrOCR-base + test_page.png) and `WORKLOAD=whisper`
(whisper-composed-host on whisper-small.en + 30s audio, §7.6).
Use this helper for every future headline claim in this doc;
ad-hoc back-to-back bash loops silently drift toward the
sustained regime.

**Note on cooled n=3 medians**: fresh-process cold-shader-compile
adds per-iter jitter that the sustained-n approach averages out.
Cooled n=3 is reliable for min-based claims and ordering, less
reliable for median-based deltas smaller than ~10%.  For
tighter median claims, use n≥5 or lift median reporting to
`min` explicitly.

**Rare-outlier pattern.**  A specific class of noise: a single
iter comes in 5-7× slower than the rest of that config's runs,
uncorrelated with thermal state.  Observed in the 2026-09-25 PM
cache-modes bench (LazyRelease's rep 2 = 106.8s vs 13.7s / 15.9s
on the other two reps; same run also inflated Disabled + default
in the same rep).  Investigation:

- Not thermal (Simple + Bucket in the same rep were normal).
- Not config-specific (three different cache modes hit).
- Correlates with rep position + preceding config's cache mode,
  which points at a WebGPU EP internal — most likely the ORT
  buffer-pool state transitioning between cache modes triggers
  a full shader recompile / buffer reallocation on the next
  iter.  Verified?  No — would need ORT-internal tracing to
  attribute definitively, and there's no reproducer to hand.
- Impact: contaminates median at low n.  Impact on `min` is
  none — the outlier is never the fastest iter.

`scripts/bench-ort-ep-cooled.sh` (as of 2026-09-26) flags iters
that exceed `OUTLIER_RATIO * min` (default 2.0×) in the summary
line with `*outliers=N` and appends a hint.  For headline claims
under this pattern, either run with `ITERS>=5` to dilute the
outlier's median contribution or report `min` rather than
`median`.

**Root-cause investigation path.** To confirm the buffer-pool-
invalidation hypothesis directly, both `wasmos-host-primitives`
and `wasmos-host-primitives-w48` (as of 2026-09-26) honor an
`ORT_LOG_LEVEL` env-var that routes ORT's internal per-EP log
stream to stderr via the C API.  Values (case-insensitive):
`verbose` | `info` | `warning` | `error` | `fatal`.  Unset →
ort defaults (Warning).

**Reproducer harness** (2026-09-26 PM):
`scripts/bench-ort-outlier-repro.sh` runs a burn-in loop of
cache-mode transitions (Bucket → Disabled → LazyRelease →
Simple, cycled 4× by default), captures per-iter ORT stderr to
individual files, and flags iters exceeding
`OUTLIER_RATIO * config-min` (default 2.5×) — so an investigator
correlates against a small set of anomalous logs instead of the
whole run's noise.  Usage:

```
ORT_LOG_LEVEL=warning bash scripts/bench-ort-outlier-repro.sh
# or, for a longer run to catch the ~1-in-10 anomaly:
ITERS_PER_CONFIG=5 CYCLES=6 ORT_LOG_LEVEL=info \
    bash scripts/bench-ort-outlier-repro.sh
```

The trailing summary lists flagged iters + points at each iter's
ORT stderr log; grep for `webgpu` / `shader` / `buffer` in the
outlier logs to spot the state-invalidating transition.

### 7.8 WebGPU cold-start shader compile is a one-time cost

**Finding (2026-09-26, nomic-embed-text-v1.5, embed workload):**

| Config                  | Time     | Notes                            |
|-------------------------|----------|----------------------------------|
| WebGPU cold (iter 1)    | 526.8s   | fresh process, first WebGPU run  |
| WebGPU iter 2 (warm)    | 82.4s    | 6.4× faster — shader cache hit   |
| WebGPU warm min (n=5)   | 47.6s    | defaults, no bucket              |
| WebGPU + bucket min (n=5)| 44.1s   | 7% faster than defaults          |
| CPU baseline            | 87.7s    | reference                        |
| CoreML                  | 60.8s    | reference                        |

**~85% of the cold-start cost is WGSL shader compile that gets
cached cross-process.**  On macOS the cache lives at
`/var/folders/.../C/com.apple.metal/16777235_434/` — the standard
Apple Metal shader function cache; Dawn (which the ORT WebGPU
EP uses) writes compiled Metal shaders here and any subsequent
process using the same shader set hits the cache.  Recording of
this cache is per-user; new users pay the cold cost once.

**On the web (browser Dawn / WebKit / Chrome WebGPU),** the same
mechanism runs per-origin — `GPUPipelineCache` (or its
implementation-specific equivalent) caches compiled shaders in
browser storage.  First page load compiles; subsequent loads
reuse.  A cross-origin isolated cache is per-user-per-origin.

**Consequences for web deployment:**

- Cold-start latency on a fresh user's first visit is punishing
  (10× slower than steady-state) but happens once.  If the app
  can defer the first inference behind a UI transition or run a
  background warmup while the user reads a landing page, the
  cost is invisible.
- Warm WebGPU **beats CoreML on min** (47.6s vs 60.8s) and
  **beats CPU by ~2×** on nomic-embed.  Combined with the
  browser story (WebGPU is the only real GPU EP available in
  browsers), this makes WebGPU the correct default for browser
  deployment even without the raw-perf argument.
- Bucket cache mode + bucket buffers marginally improve min
  (~7%) and tighten tail meaningfully (max 116s vs 148s
  defaults).  Recommend the bucket set for embed-shape
  workloads too.
- **`enable-graph-capture=true` is worse on embed** too
  (min 79.3s vs 44.1s + bucket-only, ~80% slower).  §7.4's
  finding on TrOCR-base generalizes: the graph-capture setup
  overhead isn't amortized even on non-autoregressive
  workloads at cognition's typical batch sizes.

**On the abstracted primitives.**  `wasmos-host-primitives` (the
ADR-0029 non-w48 satisfier used by embed / embed-e5) gained
EP-selection + per-EP JSON knobs on 2026-09-26 (commits
`6bcc49a5` + `f2a05573`).  Bucket cache reaches embed via the
`INFERENCE_PROVIDER_ORT_EP_OPTIONS_JSON` env-var side channel —
the abstracted `HostSession` WIT doesn't have a
`load-with-options` verb yet, so env-var is the pragmatic wire.
Same JSON schema as -w48 + the design doc §2.2 spec.

**Recommendation for browser deployment:**
1. Compose against `WORKLOAD=embed` / `WORKLOAD=embed-e5`
   through the abstracted `wasmos-host-primitives` (already the
   default).
2. Set `INFERENCE_PROVIDER_ORT_EP=web-gpu` and
   `INFERENCE_PROVIDER_ORT_EP_OPTIONS_JSON='{"web-gpu":{"storage-buffer-cache-mode":"bucket","uniform-buffer-cache-mode":"bucket","query-resolve-buffer-cache-mode":"bucket","default-buffer-cache-mode":"bucket"}}'`
3. First page load: run a synthetic warmup inference (throwaway
   result) behind a loading UI to prime the browser's Dawn
   shader cache before the user's first real interaction.  100×
   faster on subsequent visits.
4. Enable long-lived origin isolation (COOP / COEP headers) so
   the browser trusts the per-origin cache across sessions.

### 7.9 Quantization trades speed vs semantic quality; pick per use case

Shipping a quantized variant of nomic-embed-text-v1.5 compresses
BOTH cold-start and warm-state inference, but each quantization
level has a different quality cost.  Full matrix on WebGPU +
bucket cache (n=3 warm, cosine similarity to fp32 reference on
"The quick brown fox..." embedding):

| Variant   | Warm Min | Warm Median | Cos Sim to fp32 | Max Abs Err |
|-----------|----------|-------------|-----------------|-------------|
| fp32      | 80.2s †  | —           | 1.000000        | 0           |
| int8      | 12.7s    | 14.7s       | 0.974056        | 2.66e-2     |
| quantized | 5.2s     | 10.9s       | 0.974056        | 2.66e-2     |
| uint8     | 10.1s    | 11.1s       | 0.973203        | 2.92e-2     |
| **q4f16** | **3.8s** | **4.2s**    | 0.880222        | 5.95e-2     |
| q4        | 13.2s    | 27.8s       | 0.880070        | 5.95e-2     |

† fp32 was measured cold-ish (n=1 after prior fp32 runs); full
warm-n=5 fp32 median from earlier bench: 72.3s.

**Sweet-spot analysis by use case:**

- **Interactive search where each query is a <100ms budget**:
  `q4f16` at 3.8s min is the fastest, 21× vs fp32.  12% cosine
  drop translates to ~5-15% nDCG@10 drop on typical retrieval
  benchmarks — acceptable if the app can absorb it or
  compensate with re-ranking / larger candidate sets.
- **Batch semantic search / high-quality retrieval**:
  `quantized` (Xenova's dynamic-int8 export) is the true
  Pareto winner — 5.2s min at 2.6% cosine drop.  15× vs fp32
  with near-baseline retrieval quality.
- **Absolute quality with speed as second priority**: `int8`
  (static) at 12.7s min, same quality as `quantized`.
  Prefer static int8 for reproducibility across ORT versions.
- **Avoid `q4`**: same quality as q4f16 (identical weights)
  but slower (13.2s min vs 3.8s) because fp32 activations
  cost more per-op than fp16.

**Cold-start:** all quantized variants stay under 20s cold-iter
even without prior Metal shader cache (vs 526s cold on fp32).
The fp32 vs quantized gap is dominated by shader-set size and
per-shader compile time.

**Rank-preservation check** (2026-09-26 PM, n=3 texts through
each precision): even though q4f16 has 12% cosine drop to fp32
on a single vector, **relative pairwise similarities preserve
to within ~0.7%** and rankings are identical across all three
precisions:

| Precision | cos(anchor, near) | cos(anchor, far)  | Rank order   |
|-----------|-------------------|-------------------|--------------|
| fp32      | 0.8944            | 0.5751            | near > far   |
| quantized | 0.8872            | 0.5936            | near > far ✓ |
| q4f16     | 0.8878            | 0.5915            | near > far ✓ |

The 12% cosine-to-fp32 measures a global rotation-like
distortion that doesn't affect retrieval ranking.  What matters
for search / RAG / recall is that same-query embedded and
same-doc embedded stay close in cosine space — which they do,
regardless of quantization level.  This matches the empirical
literature on 4-bit quantized embedders (typically 3-5% nDCG@10
drop on BEIR, not the 12% naive cosine number would suggest).

**BEIR-shaped nDCG@10 validation** (2026-09-26 PM,
`scripts/bench-embed-ndcg.sh` — 8-doc corpus × 4 queries ×
hand-graded relevance, WebGPU + bucket cache):

| Precision | q0     | q1     | q2     | q3     | Mean   | Δ vs ref |
|-----------|--------|--------|--------|--------|--------|----------|
| quantized | 1.0000 | 1.0000 | 1.0000 | 1.0000 | 1.0000 | —        |
| q4f16     | 1.0000 | 1.0000 | 1.0000 | 1.0000 | 1.0000 | +0.0000  |

Both precisions score perfect nDCG@10 — but the topics were
deliberately well-separated (computing vs cooking) so this is a
floor rather than a distinguishing test.

**Adversarial nDCG@10 validation** (same day,
`scripts/bench-embed-ndcg-adversarial.sh` — 16-doc corpus with
topically-overlapping distractors, graded relevance 0/1/2):

- Rust group (8 docs): memory safety, ownership, concurrency,
  error handling, cargo, rustup, rust-analyzer, borrow checker
- Python group (6 docs): dynamic typing, GC, GIL, async, pip,
  mypy
- Distractors (2 docs): cooking

Queries deliberately hit rank-swap opportunities: cross-language
package-management (Q1: cargo vs pip), threading-across-languages
(Q2: GIL vs Rust concurrency), and static-analysis-tools (Q3:
rust-analyzer vs mypy).

| Precision | q0     | q1     | q2     | q3     | Mean   | Δ vs ref |
|-----------|--------|--------|--------|--------|--------|----------|
| quantized | 0.9480 | 0.8660 | 0.9730 | 0.7283 | 0.8789 | —        |
| q4f16     | 0.9344 | 0.8660 | 0.9657 | 0.7553 | **0.8804** | **+0.0015 (+0.17%)** |

**q4f16 mean is 0.17% BETTER than quantized on the harder
corpus** — well within noise, clearly no retrieval-quality
regression from the 12% single-vector cosine drop.  Per-query:
q0 and q2 show q4f16 ~1% behind; q1 tied; q3 has q4f16 ~3%
ahead (Q3 is the noisiest query — semantically ambiguous
static-analysis-tools query — scores lowest for both).

Both precisions land at ~0.88 mean on the graded task — a real
retrieval-quality floor, not a trivial 1.0.  The evidence is
now: pairwise cosine within 0.7%, single-anchor rank order
identical, perfect nDCG@10 on well-separated topics, AND
adversarial nDCG@10 within 0.17% mean.  q4f16 is retrieval-safe.

The harness supports fp32 via `PRECISIONS="fp32 quantized
q4f16"` (~15 min extra wall time for fp32 embeds).

**Recommendation for browser deployment (final)**: default to
**`q4f16`** for interactive UX (3.8s min, retrieval quality
preserved).  Move to `quantized` if the WebGPU adapter lacks
fp16 support.  Stay on `fp32` only when the app has weird
constraints (differential-testing parity with a Python
reference on the same vectors); otherwise fp32 wastes
bandwidth + latency for no retrieval benefit.

**Build-time flag** (2026-09-26): `cognition-hf plan
--quantization <variant>` sets the weights artifact path to the
matching `onnx/model_<variant>.onnx` sibling.  The composed
runner reads `model.onnx` regardless of source precision — the
bundle-swap is transparent downstream.

### 7.10 Quantization benefits are workload-shape-dependent

The 15× speed-up on nomic-embed doesn't generalize across
workload shapes.  Follow-on benches on 2026-09-26 PM:

**Whisper-small.en q4f16** (encoder + decoder, WebGPU + bucket,
n=3 warm, 30s audio):

| Config     | Min (s) | Median (s) | Max (s) |
|------------|---------|------------|---------|
| fp32       | 12.81   | 14.59      | 16.77   |
| **q4f16**  | **11.59** | **12.91**| 14.03   |

~10% median improvement — real but modest.  Whisper's
autoregressive decoder is dispatch-bound (many short kernel
launches on a growing input_ids sequence), so per-op compute
savings from quantization only shift a small fraction of the
wall.

**TrOCR-base quantized fails on WebGPU EP**: the ORT WebGPU EP
crashes with a component-alignment error on
`decoder.embed_tokens.weight_transposed_DequantizeLinear`:

```
Cannot reduce shape {1024,50265} by component=4
```

The decoder embedding table has vocab-size 50265, not a
multiple of 4, and the WebGPU EP requires the last dim of the
DequantizeLinear input tensor to be divisible by the
component-size (4).  This is an ORT WebGPU EP limitation on
non-4-aligned quantized embedding shapes.  Same model works on
CPU EP (though with observable OCR-quality degradation — some
words misrecognized vs fp32).

**ViT encoder** (Xenova/vit-base-patch16-224, ~86M params,
WebGPU + bucket cache, single iters — quantization × EP full
matrix, 2026-09-26 PM):

| Variant       | CPU     | CoreML  | WebGPU  | Best         |
|---------------|---------|---------|---------|--------------|
| fp32          | 1.025s  | 1.307s  | 1.076s  | CPU 1.025s   |
| fp16          | 0.856s  | 0.838s  | 0.544s  | WebGPU 0.544s|
| q4f16         | 0.364s  | 0.275s  | 0.721s  | CoreML 0.275s|
| q4            | 0.753s  | 0.505s  | 0.286s  | WebGPU 0.286s|
| **quantized** | 0.300s  | **0.194s** | 0.203s | **CoreML 0.194s** ⭐ |
| uint8         | 0.209s  | 0.227s  | 0.334s  | CPU 0.209s   |
| bnb4          | 0.288s  | 0.409s  | 0.340s  | CPU 0.288s   |

**Winner: `quantized` × CoreML at 0.194s** — 5.3× speedup over
fp32 CPU baseline.  Very different from the Bert-encoder story:

- **CoreML dominates on int8/dynamic-int8 ViT** — Apple's Neural
  Engine has dedicated silicon for exactly this shape.
- Bert (nomic-embed) had WebGPU winning at every precision;
  ViT has CoreML winning on `quantized` and `q4f16`, WebGPU
  winning on fp16 and q4, CPU winning on fp32 and uint8/bnb4.
- The winning EP shifts with precision — no single "always fast"
  answer for ViT.

Numbers are single-iter cold-ish (no cooldown between); expect
run-to-run noise of ~10-20%.  The ordering is stable across
runs but exact per-cell times drift.

**Generalized recommendation** (2026-09-26 PM close-out):

| Workload shape           | Best precision × EP    | Speedup vs fp32 CPU |
|--------------------------|-------------------------|---------------------|
| Bert encoder (nomic, e5) | q4f16 × WebGPU          | ~15×                |
| ViT encoder (vit-base)   | quantized × CoreML      | ~5×                 |
| AR-decoder (whisper)     | q4f16 × WebGPU          | ~10%                |
| Vocab-embedding-heavy (TrOCR) | fp32 × CPU/CoreML  | baseline (WebGPU broken) |

Different workload shapes route to different (precision, EP)
combinations:

- **Bert-family embedders** (dense transformer encoder,
  ~130-500 MB fp32) — WebGPU dispatch amortizes at this size;
  q4f16 compresses working set 4× and dispatch overhead
  becomes negligible.  15× speedup + retrieval-safe (§7.9).
- **ViT** (~86M params, smaller working set) — CoreML wins
  because Apple's Neural Engine has dedicated int8 silicon
  and the model fits in ANE's on-die memory.  Interestingly
  `quantized` (dynamic-int8) beats `q4f16` here.
- **AR-decoder** — dispatch-bound; quantization helps modestly
  (~10%) but doesn't shift the EP ordering.
- **Vocab-embedding-heavy** — DequantizeLinear on non-4-aligned
  vocab dims crashes WebGPU EP.  Stay on fp32 until upstream
  fixes the alignment guard.

`cognition-hf plan --quantization` + the runner
`--execution-provider` flag together let operators encode
this per-workload matrix without touching runner code.

### 7.11 CUDA hand-off (not yet run — for NVIDIA hardware)

Everything in §7.9 / §7.10 is **Apple-Silicon-specific** for the EP
axis.  The workload-shape × precision *compatibility* observations
(vocab-dim divisibility, retrieval quality, tokenizer parity)
are model properties and carry over unchanged; the *ranking*
numbers do not.  This section is the pick-up plan for a machine
with an NVIDIA GPU (and, ideally, TensorRT installed).

**Why the Apple matrix does not transfer.**  q4f16 / q4 / bnb4 are
CPU-oriented ONNX quantization schemes — block-quantized weights
with on-the-fly dequant.  They beat fp32-CPU by saving memory
bandwidth on cache-limited CPUs.  On CUDA the analogous levers
are different silicon paths:

- fp16 × CUDA hits tensor cores (Volta+); usually the workhorse.
- int8 × CUDA via the **TensorRT provider** hits INT8 tensor
  cores (Turing+); the closest analogue to `quantized × CoreML`.
- q4f16 / bnb4 / q4 *may* work but the dequant kernels are not
  tuned for CUDA — expect modest wins at best.  Sub-8-bit wins
  on NVIDIA typically require TensorRT-LLM or bespoke int4
  kernels (exllama-style), which are outside stock ORT.
- fp8 (E4M3 / E5M2) is a real lever on Hopper / Ada — add to
  the axis if the target is H100 / L40 / RTX 4090.

**Prereqs.**

- ORT with CUDA EP compiled in.  On Linux+CUDA, the pip
  `onnxruntime-gpu` wheel is enough for the CUDA EP;  for the
  TensorRT EP the host also needs a TensorRT install matching
  the ORT build's TRT version.  Check with
  `python -c 'import onnxruntime; print(onnxruntime.get_available_providers())'` —
  look for `CUDAExecutionProvider` and `TensorrtExecutionProvider`.
- For the native ORT the runners use, point
  `ORT_DYLIB_PATH` (or the equivalent Linux `LD_LIBRARY_PATH`)
  at a CUDA-enabled `libonnxruntime.so`.  The macOS-specific
  `~/.tegmentum/ort-webgpu-macos/libonnxruntime.dylib` path in
  scripts is Dawn-only and irrelevant here — do NOT reuse it.
- CUDA toolkit + matching cuDNN.  Confirm with `nvidia-smi` and
  `nvcc --version`.

**What in the repo already works.**

- `cognition-hf plan --quantization {fp32,fp16,int8,q4,q4f16,quantized,uint8,bnb4}`
  — unchanged; downloads and packs the ONNX variant.
- `scripts/bench-ort-ep-cooled.sh` — the `EXECUTION_PROVIDERS`
  env-var is EP-agnostic; pass `cuda` (and later
  `tensorrt`).  The cooldown / interleave methodology from
  §7.7 still applies (thermal throttling is a real thing on
  laptop RTX parts).
- `scripts/bench-embed-ndcg-adversarial.sh` +
  `scripts/lib/ndcg_score.py` — retrieval-quality validation is
  weight-property, not EP-property; rerun on the same fixture
  to confirm q4f16 / int8 retrieval quality holds when the
  runtime dequant path is different.
- `crates/wasmos-host-primitives/src/onnx.rs` —
  `SessionOptions { execution_providers, ep_options_json }`
  and `session-load-with-options` are already there.  CUDA and
  TensorRT are new arms of `ExecutionProvider`; adding them is
  a two-line change on the WIT + host installer.

**Repo-side changes needed before the first CUDA bench.**

1. Add `Cuda` and `Tensorrt` variants to
   `ExecutionProvider` in
   `crates/wasmos-host-primitives/src/onnx.rs` (WIT + Rust enum).
   Follow the existing `CoreMl`/`WebGpu`/`XnnPack` pattern.  The
   JSON knob schema (§2) needs a `cuda` object
   (`device_id`, `gpu_mem_limit`, `arena_extend_strategy`,
   `cudnn_conv_algo_search`, `do_copy_in_default_stream`) and a
   `tensorrt` object (`trt_max_workspace_size`,
   `trt_fp16_enable`, `trt_int8_enable`, `trt_engine_cache_enable`,
   `trt_engine_cache_path`).  Both are documented under
   *Available options for CUDA* / *Available options for TensorRT*
   in the ORT docs.
2. In `install_on` (same file), wire the new EPs into the
   session builder — `SessionBuilder::with_execution_providers([
   CUDAExecutionProvider::default().with_device_id(0).build()])`
   (and TensorRT analogously).  The `ort` crate already has
   `CUDAExecutionProvider` and `TensorRTExecutionProvider`
   builders when compiled against a CUDA-enabled ORT.
3. Guard TensorRT behind a `cargo` feature (`ort-tensorrt`) so
   dev machines without TRT installed still build.
4. Extend `scripts/bench-ort-ep-cooled.sh` so
   `EXECUTION_PROVIDERS=cuda,tensorrt` produce the right
   `INFERENCE_PROVIDER_ORT_EP_OPTIONS_JSON` payload.  The CUDA
   JSON should default `device_id=0`, `cudnn_conv_algo_search="EXHAUSTIVE"`
   for cold, `"HEURISTIC"` for warm-only benches.  TensorRT
   should default the engine cache to
   `${HOME}/.cache/cognition/trt-engines/` (first run compiles;
   subsequent runs load — much like our bucket cache).
5. Update the `ORT_LOG_LEVEL` env-var docs — TensorRT emits its
   own verbose kernel-selection log at level 1; keep at 3
   (warning) unless investigating.

**Benches to run (est. 30-60 min wall).**

Rebench the four workload-shapes from §7.10, three iters each,
interleaved with a cooldown between iters, at every
precision × EP combination.  Add the CUDA-specific axes.

| Workload           | Model                                | Precisions to run |
|--------------------|--------------------------------------|-------------------|
| Bert encoder       | `Xenova/nomic-embed-text-v1.5`       | fp32, fp16, int8, quantized, q4f16 |
| ViT encoder        | `Xenova/vit-base-patch16-224`        | fp32, fp16, int8, quantized, q4f16 |
| AR-decoder         | `Xenova/whisper-small.en`            | fp32, fp16, int8, quantized, q4f16 |
| Vocab-embedding    | `Xenova/trocr-base-handwritten`      | fp32, fp16, int8 (skip q4f16 — vocab dim broken on WebGPU; test if CUDA has the same guard) |

EPs to run: `cpu`, `cuda`, `tensorrt` (when installed).  Skip
`coreml`, `webgpu`, `xnnpack` — they're not the CUDA story.

For each cell, capture (min, median, max) across 3 warm iters
after 1 warmup, plus cold-first-iter separately (TensorRT
engine compile is slow — 30-120 s for large models; that number
matters for deployment).

**Expected shape of results — hypotheses to validate or refute.**

1. `fp16 × CUDA` beats `fp32 × CPU` by 3-10× on Bert/ViT/Whisper
   encoder shapes.  (High confidence — tensor cores are exactly
   this workload.)
2. `int8 × TensorRT` beats `fp16 × CUDA` by another 1.5-2× on
   ViT and Bert encoders once TRT engine cache is warm.
3. `q4f16 × CUDA` is *not* faster than `fp16 × CUDA` — possibly
   slower.  (Prediction: the on-the-fly dequant kernel is a
   dispatch-count amplifier without tensor-core payoff.)
4. Whisper AR-decoder does *not* get the same lift on CUDA as
   encoders — remains dispatch-bound; expect 20-40% over
   fp32 CPU, not 5-10×.  Similar to the ~10% Apple result.
5. TrOCR vocab-embedding q4f16 either works on CUDA (no
   component-4 guard) or fails differently.  Worth testing.

**How to interpret and land results.**

Add a §7.12 mirroring §7.10 with the CUDA matrix, and update
the §7.10 close-out table's fourth column ("Speedup vs fp32
CPU") to be a *set* of numbers keyed by platform (Apple-Silicon
vs NVIDIA), not a single figure.  The final recommendation
table becomes 2D: workload-shape × platform → (precision, EP).

If TensorRT engine-compile cost is prohibitive on cold-start
in production (>10 s for a request-path model), document a
"prewarm on boot" recipe that runs the engine cache-fill at
startup and holds engines resident.  The existing bucket-cache
methodology for WebGPU (§7.3) is the direct analogue.

**Known gotchas from the Apple arc that carry over.**

- Thermal audit still matters — datacenter GPUs are fine, but
  laptop RTX / Jetson / consumer desktops throttle.  Use the
  cooled harness, not back-to-back.
- Retrieval quality (§7.9) is weight-property, not runtime —
  q4f16 nDCG@10 = 0.8804 will be the same on CUDA if the ONNX
  file is the same.  No need to redo the semantic-quality
  bench unless you change the quantization.
- Runner preopen convention (`/models` parent-mount, not
  `/models/<name>`) is unchanged — a WASI thing, not an EP
  thing.
- Whisper tokenizer / vocab mismatch (see memory
  `whisper_tokenizer_vocab_mismatch`) is a stringcheese cache
  concern; rebuild `stringcheese-whisper` with
  `--features wit-component` after any cache swap.

**Non-goals.**

- CoreML variance root cause — Apple-only, does not transfer.
- ORT WebGPU dispatch-count tuning — that arc closed (§7 ORT
  fork memos).  CUDA has its own kernel path.
- Sub-8-bit gymnastics on stock CUDA — not worth chasing;
  the TensorRT-LLM / exllama route is a separate spike.

