# LLM Runtime Phase 2 — browser WebGPU via wasi-sdk + WIT shim (Path D)

**Status:** Design. Not yet implemented.
**Owner:** LLM runtime.
**Anchor:** `docs/spec/cognition-llm-runtime.md` §21 Browser ggml Execution, §Phase 2, §Phase 10.
**Related shipped surfaces:** §22 `CpuCapabilities`, §29 `DeviceKind`, §37 `KvKey`, §40 `PerfDatabase`, §41 `SessionStats`, §52 `FallbackChain`, §54 `ConformanceSuite`, §56 `BenchHarness`.

---

## 0. Directive: no Emscripten

**Standing project constraint: Emscripten is not welcome in this codebase.**

This constraint materially reshapes what "Phase 2" can mean:

- Spec §Phase 2 is titled "llama.cpp WebGPU" and explicitly permits Emscripten as the transitional path.
- llama.cpp is C++. Its `ggml-webgpu` backend targets Dawn natively and reaches the browser via Emscripten's WebGPU bridge.
- **Without Emscripten there is no straightforward way to run llama.cpp's ggml-webgpu backend in a browser.** The other C→Wasm paths (WASI-SDK compiling llama.cpp for `wasm32-wasip2`) don't include a WebGPU backend for ggml.

Therefore **Phase 2 as originally scoped ("llama.cpp WebGPU in the browser") is not achievable under this constraint**, and this design re-scopes it. Two honest choices:

1. **Rescope Phase 2** to "browser LLM WebGPU inference via a Rust-native engine that imports `browser:webgpu@0.8.0` directly." Not llama.cpp, not ggml. Different engine.
2. **Punt Phase 2** and skip to Phase 5 (TVM-LLM) or Phase 6 (ORT LLM) — the browser LLM story routes through those engines instead.

**Recommendation: rescope (choice 1).** Rationale in §2 below.

The spec text §Phase 2 becomes aspirational-only until llama.cpp itself grows a Wasm-native WebGPU story (something a WASI-SDK toolchain could compile without Emscripten). If that happens, this doc is superseded.

---

## 1. Goal & scope (rescoped)

Bring browser-side WebGPU-accelerated LLM inference online through the existing engine SPI. Deliverables per spec §Phase 2 (interpreted engine-agnostically):

- GPU detection (via `LlmEngine::inspect().devices`)
- Model GPU loading
- Prefill + decode on GPU
- Device-loss handling with clean CPU fallback (uses §52 `FallbackChain`)
- Benchmarks: CPU vs WebGPU on the §56 reference model classes

Explicit non-goals:

- **No Emscripten** (per §0).
- **No llama.cpp WebGPU** (indirect consequence of the Emscripten constraint).
- No custom kernel authoring in-cognition unless every wrappable Rust engine is rejected.
- No multi-adapter GPU selection UI in this phase.

Note: `cognition-ggml-adapter` stays alive as the **CPU-only llama.cpp path**. The `metal` and `vulkan` features it already carries continue to serve native GPU (macOS + Linux/Windows). Browser CPU falls back to the wasi-nn-executable variant already scaffolded. Browser WebGPU routes through a **different engine adapter** — see §2.

---

## 2. Engine choice for browser WebGPU

llama.cpp is off the table for browser GPU (§0). Post-recon (2026-08-31) evaluation of Rust-native LLM engines with WebGPU support:

### 2.1 Candidate field, with recon findings

| Candidate | Upstream status | Browser proof | K-quant WGSL | LLM model coverage | Overall |
|-----------|-----------------|--------------|--------------|--------------------|---------|
| **candle-wgpu** | PR #2718 open ~18 months, not merged; working code on `KimHenrikOtte/candle` fork | **Unproven** — no published wasm demo; huggingface's own wasm examples all use CPU backend | **Likely no** — fork probably ships Q4_0/Q8_0/F16 only, not Q4_K_M | Good on CPU (Llama/Mistral/Phi/Qwen2.5); wgpu fork inherits subset | Best paper fit; runtime unknown |
| **burn-wgpu** | Production in burn 0.15+; runs on wasm32 today | **Wgpu proven** in demos, but not for LLMs | N/A (Burn's own tensor format, not GGUF) | **Thin** — vision + simple transformers; no first-class Llama/Qwen/Mistral | Real engine, but LLM port required |
| **mistral.rs** | No wgpu backend at all | N/A | N/A | Good LLM coverage on Metal/CUDA/Vulkan | Not viable — GPU path is native-only |
| **web-llm / MLC** | Production browser LLMs today | Proven | N/A (MLC-compiled, not GGUF) | Excellent | **Not Rust** — TVM-based; belongs to Phase 5, not here |
| **Cognition-owned WGSL** | Would be built from scratch | N/A | We own the shaders | We own the model runners | Multi-quarter engineering |

### 2.2 Post-recon assessment

**candle-wgpu is not shovel-ready.** The three gating unknowns per Recon 1-3:

1. **Does the fork run under `wasm32-unknown-unknown` in a browser?** No public evidence. Huggingface's own `candle-wasm-examples/` all target CPU, not wgpu. The fork has never shipped a browser demo.
2. **Is Q4_K_M supported on the wgpu path?** Almost certainly not on the fork today. Browser LLMs limited to Q4_0/Q8_0 lose meaningful quality-per-byte vs the K-quant family every other GGUF consumer uses.
3. **Cost of routing `wgpu` through `browser:webgpu@0.8.0`?** `wgpu-hal/src/webgpu/` is ~5k LOC; a `wit_webgpu` HAL backend would be similar magnitude. Novel pattern with no prior art in the wasm-components community.

None of these are showstoppers individually. Together they mean **committing to candle-wgpu today is committing to unproven code + a probable quantization regression + several weeks of HAL work**, before any real Phase 2 output.

### 2.3 The honest choice set

Four viable paths, in ascending order of engineering commitment:

**Path A — candle-wgpu three-spike triage.** Time-box each of the recon-1/2/3 gaps to a 2-day spike. Total ~1-2 weeks. Concrete answers, then commit or fall back.

**Path D — wasi-sdk + `webgpu.h`→`browser:webgpu@0.8.0` shim for ggml-webgpu.** Compile ggml-webgpu (C++) with wasi-sdk targeting `wasm32-wasip2`. Provide a shim that translates `webgpu.h` C API calls into `browser:webgpu@0.8.0` WIT calls. Zero Emscripten. Reuses the trilateral+ pattern (`wasi-nn-{executorch,ort,tvm}-component` already do this shape for their C++ inference stacks). **Preserves engine unity** — one `GgmlEngine<Backend>` architecture across CPU + native GPU + browser GPU; all my shipped work (§1.7 snapshot v2, §14 sampler pipeline, §37 KvKey, Phase 9 LoRA/prefix-cache/session-fork) composes uniformly. Requires (1) the upstream one-line packaging fix to unblock ggml-webgpu source; (2) confirming wasi-sdk can build ggml-webgpu (likely, C++20 + `webgpu.h` C header); (3) writing the shim (cost driven by the async story — see §2.5).

**Path B — burn-wgpu with LLM port.** Adopt `burn-wgpu` as the browser engine. Port the model code (Llama / Qwen / Mistral) to Burn's tensor API. GGUF loader would sit in a `cognition-burn-gguf-loader` crate (or upstream to Burn). Real engineering — comparable in scope to writing a fresh LLM runner, but on a proven wgpu foundation.

**Path C — Cognition-owned WGSL kernels.** Ship a `cognition-wgpu-llm` crate: WGSL shaders for GEMM / attention / RMSNorm / SwiGLU / etc., a small Rust dispatch layer, native GGUF loader (we already own the resolver), direct `browser:webgpu@0.8.0` imports. Multi-quarter effort. This is what web-llm/MLC produces via TVM compilation, but written directly.

### 2.4 Path A vs Path D — the real comparison

| Concern | Path A (candle-wgpu) | Path D (wasi-sdk + shim) |
|---------|----------------------|--------------------------|
| Engine unity with CPU path | Two engines (ggml CPU, candle GPU) | One engine (ggml everywhere) |
| GGUF loader | New: candle's own | Existing: llama.cpp's |
| K-quant support | Probably no on wgpu today | Yes — same C++ kernels ggml-webgpu already ships |
| Tokenizer | Candle's | Existing: llama.cpp's + stringcheese adapters |
| Sampler chain / snapshot v2 / §1.7 | New paths needed | Existing surfaces apply directly |
| §52 FallbackChain composition | GgmlEngine vs CandleEngine — different concrete types | GgmlEngine<CpuBackend> vs GgmlEngine<WebGpuBackend> — clean |
| Phase 9 LoRA / prefix cache / fork | Need candle-native re-implementation | Reuses everything |
| Upstream risk | candle wgpu PR unmerged ~18mo | Upstream one-line packaging fix + a shim we own |
| Novel-pattern risk | wgpu-hal WIT backend (~5k LOC, no prior art) | webgpu.h shim (magnitude TBD; trilateral+ precedent) |

Path D **wins on engine unity + infrastructure reuse** if the shim cost is manageable. The failure mode is that async webgpu.h operations (adapter request, device request, buffer map) don't compose cleanly with the WIT sync surface — but the trilateral+ crates already resolved that somehow (`create-compute-pipelines-async` in `browser:webgpu@0.8.0` was added for exactly this reason).

### 2.5 Path D — the shim cost question

`webgpu.h` is a C API with roughly ~150 entry points. Most are sync at the C level even when logically async on the wire (Dawn handles the async internally). The genuinely async surface is small: `wgpuInstanceRequestAdapter`, `wgpuAdapterRequestDevice`, `wgpuBufferMapAsync`, `wgpuQueueOnSubmittedWorkDone`, `wgpuDevicePopErrorScope`. Everything else is sync-shaped C.

The shim decomposes into:
1. **Bulk mechanical translation** — sync webgpu.h → WIT resource calls. Roughly proportional to entry-point count; probably 2-3 weeks for a full implementation, less if we stub the uncommon surface.
2. **Async bridge** — 5-ish entry points need a JS-side promise-resolution scheme. The trilateral+ pattern already has this working (recon confirmed `create-compute-pipelines-async` is used); investigate whether the mechanism is reusable or crate-specific.
3. **Validation & error handling** — Dawn's WebGPU validation is opinionated; WIT errors are structured. Small.

**Additional finding (2026-08-31, post-commit):** `ggml/src/ggml-webgpu/CMakeLists.txt` explicitly branches `EMSCRIPTEN` vs everything-else, and the else-branch runs `find_package(Dawn REQUIRED)`. There is no wasm32-wasip2 build path today. Path D needs a fourth-branch amendment to that CMake — introduce a `GGML_WEBGPU_HEADER_ONLY` option that skips `find_package(Dawn)` and points at a header set the caller provides (our shim ships vendored `webgpu.h` + `webgpu_cpp.h`).

Cost update:
- Vendor + verify headers (`webgpu.h` from webgpu-native/webgpu-headers, `webgpu_cpp.h` from Dawn's Apache-2.0 source): ~1 day.
- CMake amendment (upstream separately from the include-list fix): ~1-2 days.
- Shim entry-point translation + async bridge: ~2-4 weeks total.
- First Qwen2.5-0.5B end-to-end run: ~1-3 weeks of debug + Chrome integration.

**Guesstimate: 4-8 weeks realistic first-cut Path D.** Larger than the pre-commit estimate; still smaller than the alternatives (Path A candle-wgpu was gambling on unproven code; Paths B/C were multi-quarter). See §7b for Spike D1's finding that Layer-5 C++ portability work revises this upward to 6-11 weeks.

Portability check on `ggml-webgpu.cpp` itself is **good**: 4762 LOC, one `#ifdef __EMSCRIPTEN__` for an optional include, three `#ifndef __EMSCRIPTEN__` blocks for native-only helpers. Core is portable C++20 modulo `<webgpu/webgpu_cpp.h>` — which is exactly what the shim provides.

**Spike D2 result (2026-08-31, Task #658 complete):** The trilateral+ async mechanism is **JSPI** (JS Promise Integration — wasm target feature). Existing `tvm-rt-wasm` C shim at `crates/tvm-runtime-component/vendor/tvm-rt-wasm/src/accelerators/webgpu/c_api/webgpu_js_impl.c` (2506 LOC over 17 entry points) demonstrates the pattern:
- Async WIT methods are declared sync-shaped from C's perspective.
- C code calls them as ordinary imports; wit-js-bindgen + JSPI transparently suspend the wasm stack until the JS-side async operation resolves.
- Adopt-side JS host at `web/src/runtime/webgpu-host-impl.js` is `async`-native; each async WIT method is an async JS function returning a Promise.
- No polling, no explicit callback queue, no ASYNCIFY.

**Directly reusable for the webgpu.h shim.** `wgpuInstanceRequestAdapter(instance, opts, callback, userdata)` becomes a JSPI-suspending sync call that fires the caller-provided callback synchronously before returning. Callback firing early rather than late is a shape shift vs webgpu.h's "callback fires later" contract, but Dawn's Emscripten port does the same via ASYNCIFY — ggml-webgpu.cpp doesn't care about the timing.

Extrapolating tvm-rt-wasm's 2506 LOC / 17 entry points to webgpu.h's ~150 entry points: **~2500-3000 LOC for a first-cut shim**. Consistent with the 4-6 week estimate for the shim work itself.

Prerequisites: JSPI is mandatory (wasm target feature). The cognition workspace already carries `wit-bindgen-rt-0.44-jspi` via `[patch.crates-io]`; the shim reuses this. **The async story is fully resolved.** Path D's biggest "unknown cost" question is closed.

### 2.6 Committed path: **Path D**

Project directive (2026-08-31): **do not pull in candle**. Path D — wasi-sdk + `webgpu.h`→`browser:webgpu@0.8.0` shim for ggml-webgpu — is the committed direction.

Rationale (recorded so future maintainers understand the decision):

1. Engine unity — same llama.cpp / ggml stack for CPU, native GPU, and browser GPU. All existing infrastructure (§1.7 snapshot, §14 sampler, §37 KvKey, Phase 9 LoRA/prefix-cache/session-fork) composes uniformly. Nothing gets re-implemented for a second engine.
2. GGUF-anchored — the artifact + resolver stack we already ship stays authoritative. No SafeTensors detour.
3. Trilateral+ pattern precedent — `wasi-nn-{executorch,ort,tvm}-component` already prove the shape works.
4. Upstream-friendly — the one-line packaging fix to `utilityai/llama-cpp-rs` is a PR that benefits the whole ecosystem, not a private fork we maintain indefinitely.

Path A (candle), Path B (burn-wgpu with LLM port), Path C (cognition-owned WGSL) are recorded as alternatives-considered; none becomes active unless a fatal Path D blocker emerges from the spikes below.

### 2.7 Committed order of operations

1. **[PR upstream + local patch]** Land the one-line fix to `llama-cpp-sys-2`'s `Cargo.toml` `include` list adding `"/llama.cpp/ggml/src/ggml-webgpu/**/*",`. Push the PR to `utilityai/llama-cpp-rs`. Meanwhile carry a local `[patch.crates-io]` pointing at a fork with the fix, so local development isn't blocked on merge.
2. **[Spike D1 — build feasibility]** ~2 days. Confirm wasi-sdk builds ggml-webgpu with GGML_WEBGPU=ON to a `wasm32-wasip2` object file. Binary yes/no. Non-blocking blockers (missing Dawn headers, C++ features wasi-sdk doesn't support) get logged.
3. **[Spike D2 — async pattern study]** ~3 days. Read the trilateral+ crates (ExecuTorch WebGPU path first) to understand how they handle async webgpu operations through `browser:webgpu@0.8.0`. Distill the pattern; guesstimate shim LOC. Yields the cost number that scopes shim work.
4. **[Shim scaffold]** New `cognition-webgpu-c-shim` crate: `webgpu.h`-compatible header + Rust implementations that call `browser:webgpu@0.8.0` bindgen. Sync surface first (bulk), async surface second (the 5-ish async entry points).
5. **[cognition-ggml-adapter WebGPU backend]** New feature `webgpu` in the existing crate. `LlamaCppWebGpuBackend` uses the shim through the same llama-cpp-2 bindings as the CPU path.
6. **[Adopt lane]** Component wrap-up so the wasm blob exports `cognition:llm-engine@0.1.0` and imports `browser:webgpu@0.8.0` + wasi:*. Follows `web/src/runtime/webgpu-host-impl.js` pattern.
7. **[Bench harness]** `web/test/bench-runtime-ggml-webgpu.mjs` mirroring `bench-runtime-tvm-webgpu.mjs`.
8. **[CPU baseline]** Populate `~/.cognition/perf.json` (§40) with ggml/CPU numbers on the reference set before browser GPU code lands.

Steps 1-3 are prerequisites. Steps 4-8 depend on the outcome of step 3 (the cost number gates whether we ship shim + adapter in weeks or months).

---

## 3. Blocker restatement

The previous blocker (`llama-cpp-sys-2` missing `ggml-webgpu` implementation source) is **moot** — we're not using llama.cpp for the GPU path.

**Root cause of that missing-source finding, documented for the record:** the vendored copy at `~/.cargo/registry/src/index.crates.io-*/llama-cpp-sys-2-0.1.154/Cargo.toml.orig` carries an explicit `include = [...]` allow-list controlling what `cargo publish` bundles. It enumerates each ggml backend directory verbatim:

```
"/llama.cpp/ggml/src/ggml-cpu/**/*",
"/llama.cpp/ggml/src/ggml-cuda/**/*",
"/llama.cpp/ggml/src/ggml-metal/**/*",
"/llama.cpp/ggml/src/ggml-vulkan/**/*",
"/llama.cpp/ggml/src/ggml-opencl/**/*",
"/llama.cpp/ggml/src/ggml-hip/**/*",
```

`ggml-webgpu` isn't in the list. The header ships (via `"/llama.cpp/ggml/include/*.h"`) and the CMake option ships (in `ggml/CMakeLists.txt`) because those are covered by other patterns, but the source directory gets filtered out at package time. Zero-line oversight in `utilityai/llama-cpp-rs`'s packaging manifest — one-line upstream fix (add `"/llama.cpp/ggml/src/ggml-webgpu/**/*",` to the include array). Irrelevant to this design's chosen path, but useful context if a future maintainer wants to enable llama.cpp WebGPU on desktop/server via metal/vulkan-analogous packaging.

New blockers (post-Path-D commit):

1. **Upstream packaging fix.** The one-line `include`-list addition to `utilityai/llama-cpp-rs`'s `llama-cpp-sys-2/Cargo.toml` needs to land (or a local fork with `[patch.crates-io]` bridges the gap while the PR is in flight).
2. **wasi-sdk build feasibility.** Spike D1 — can wasi-sdk compile ggml-webgpu (C++20 + `webgpu.h` C header) to a `wasm32-wasip2` object? Very likely yes; needs confirmation.
3. **Async webgpu.h ↔ WIT bridging cost.** Spike D2 — how the trilateral+ crates handle async webgpu operations. Yields the shim cost number.

---

## 4. Component + WIT architecture

```
┌────────────────────────────────────────────────────────────────┐
│ Application                                                    │
│   cognition_llm::Cognition::model("tg:...").load()             │
└─────────────────────────┬──────────────────────────────────────┘
                          │
┌─────────────────────────▼──────────────────────────────────────┐
│ cognition-ggml-adapter                                         │
│   GgmlEngine<Backend>                                          │
│     ├── LlamaCppBackend       (CPU, wasip2 + native)           │
│     ├── LlamaCppBackend + metal / vulkan  (native desktop GPU) │
│     └── LlamaCppWebGpuBackend (NEW — browser GPU, Path D)      │
└─────────────────────────┬──────────────────────────────────────┘
                          │
┌─────────────────────────▼──────────────────────────────────────┐
│ llama-cpp-2 + llama-cpp-sys-2                                  │
│   feature = "webgpu" — enables GGML_WEBGPU=ON at CMake         │
│   Uses [patch.crates-io] to fork with the include-list fix     │
│   until utilityai/llama-cpp-rs PR merges                       │
└─────────────────────────┬──────────────────────────────────────┘
                          │
                (ggml-webgpu C++, wasi-sdk-compiled)
                          │
                          ▼  (webgpu.h C API calls)
┌────────────────────────────────────────────────────────────────┐
│ cognition-webgpu-c-shim (NEW crate)                            │
│   webgpu.h-compatible header + Rust impl                       │
│   Translates C API calls to browser:webgpu@0.8.0 WIT imports   │
└─────────────────────────┬──────────────────────────────────────┘
                          │
                          ▼
┌────────────────────────────────────────────────────────────────┐
│ browser:webgpu@0.8.0 (wit-bindgen imports)                     │
└─────────────────────────┬──────────────────────────────────────┘
                          │
              (browser: navigator.gpu)
                          │
┌─────────────────────────▼──────────────────────────────────────┐
│ web/src/runtime/webgpu-host-impl.js (LIVE — 1329 LOC)            │
└────────────────────────────────────────────────────────────────┘
```

**One adapter, three backends.** `cognition-ggml-adapter` grows a third `Backend` variant (`LlamaCppWebGpuBackend`) sitting beside `LlamaCppBackend` (CPU) and the existing `metal`/`vulkan` feature-gated GPU paths. All three share the same session lifecycle, GGUF loader, tokenizer, sampler chain, snapshot format, prefix cache, LoRA seams, session fork. This is what Path D bought us over Path A.

The `cognition-webgpu-c-shim` crate is new but its scope is bounded: `webgpu.h` C API translated to `browser:webgpu@0.8.0` WIT calls. Reusable outside the LLM story — any other C++ code that wants to reach `browser:webgpu` from a `wasm32-wasip2` component (executorch, tvm, ort C++ paths that today rely on Emscripten's Dawn bridge) can consume the same shim.

---

## 5. Session state on device loss

Unchanged from prior design draft:

`GenerationError::DeviceLost` classifies as retryable by `DefaultRetryPolicy`. `FallbackChain` handles retry at the *load* stage. Mid-generation device loss surfaces to the caller; resubmission on a fresh session succeeds.

CPU-fallback composition — Path D's engine unity keeps this clean; both engines are `GgmlEngine<Backend>` with different backend types:

```rust
let chain = FallbackChain::new(vec![
    Arc::new(GgmlEngine::new(LlamaCppWebGpuBackend::new()?)),  // browser GPU
    Arc::new(GgmlEngine::new(LlamaCppBackend::new()?)),        // browser / native CPU
]);
let policy = ExecutionPolicy::for_task(Task::Chat)
    .prefer_device(DeviceKind::Gpu);
```

Strict GPU-only: `policy.require_device(DeviceKind::Gpu).disable_fallback()`.

Because both branches produce the same session shape (same snapshot format, same sampler chain, same tokenizer), a session started on GPU can in principle transfer to CPU by snapshotting-and-restoring — this is a Phase 2+ optimization, not a Phase 2 blocker.

---

## 6. Benchmark plan

Unchanged in shape from prior draft. Reference set + browsers + metrics identical. The comparison table's "backend" column now reads:

```
| model | quant | backend        | browser  | TTFT ms | decode t/s | peak GPU MB |
|-------|-------|----------------|----------|---------|-----------|-------------|
| 0.5B  | Q4    | ggml/CPU       | native   | 120     | 42.3      | -           |
| 0.5B  | Q4    | ggml/CPU       | wasi-p2  | 180     | 38.1      | -           |
| 0.5B  | Q4    | candle/WebGPU  | chrome   | 320     | 61.5      | 620         |
| 0.5B  | Q4    | candle/WebGPU  | firefox  | 380     | 55.2      | 640         |
```

Baseline the ggml/CPU rows BEFORE Phase 2 code lands. The candle/WebGPU rows populate as the adapter reaches functional status.

---

## 7. Concrete peer-stack action items (Path D)

Every item real. Ordered by dependency. Steps 1-3 are prerequisites; 4-8 depend on step 3's outcome.

1. **[Upstream fix + local patch]** One-line addition to `utilityai/llama-cpp-rs`'s `llama-cpp-sys-2/Cargo.toml` `include` array: `"/llama.cpp/ggml/src/ggml-webgpu/**/*",`. File a PR. Meanwhile fork the crate, apply the fix locally, and add `[patch.crates-io] llama-cpp-sys-2 = { git = "..." }` to the cognition workspace so local development isn't blocked on merge. **Owner: cognition maintainer.**
2. **[Spike D1: wasi-sdk builds ggml-webgpu]** ~2 days. Feature-gated build attempt: `cargo build -p cognition-ggml-adapter --features webgpu --target wasm32-wasip2` with a minimal `LlamaCppWebGpuBackend` stub whose `Backend::load` just calls `ggml_backend_webgpu_init`. Binary yes/no; log every missing header or unsupported C++ feature. **Owner: LLM runtime.**
3. **[Spike D2: trilateral+ async pattern]** ~3 days. Read the ExecuTorch WebGPU adapter path (`~/git/cognition/crates/wasi-nn-executorch-component/` + relevant wasi-nn side). Distill how it handles async webgpu operations (device request, buffer map, submitted-work-done) through `browser:webgpu@0.8.0`. Produce a note documenting the pattern + a shim-LOC guesstimate. **Owner: adopt-lane maintainer.**
4. **[New crate: `cognition-webgpu-c-shim`]** `webgpu.h`-compatible header + Rust bindgen impls that call `browser:webgpu@0.8.0`. Sync surface first (bulk mechanical translation); async surface second (uses the pattern from step 3). Reusable outside the LLM story — other C++→wasi-p2 code that wants WebGPU can consume the same shim. **Owner: adopt-lane maintainer.**
5. **[LlamaCppWebGpuBackend]** New `Backend` impl in `cognition-ggml-adapter` behind `feature = "webgpu"`. Uses the shim through the same llama-cpp-2 bindings as `LlamaCppBackend`. Composes with §52 FallbackChain, snapshot v2, sampler pipeline, all Phase 9 seams — no changes needed to those. **Owner: LLM runtime.**
6. **[Adopt lane]** Component wrap-up so the wasm blob exports `cognition:llm-engine@0.1.0` and imports `browser:webgpu@0.8.0` + wasi:*. Follows the executorch adopt pattern; JS host is `web/src/runtime/webgpu-host-impl.js` (already live). **Owner: adopt-lane maintainer.**
7. **[Bench harness]** `web/test/bench-runtime-ggml-webgpu.mjs` mirroring `bench-runtime-tvm-webgpu.mjs`. **Owner: bench maintainer.**
8. **[CPU baseline]** Populate `~/.cognition/perf.json` (§40) with ggml/CPU numbers on the reference set before browser GPU code lands. **Owner: LLM runtime.**

Not action items:

- **Anything involving Emscripten.** Struck per §0.
- **New adapter crate.** Path D uses the existing `cognition-ggml-adapter` — a third `Backend` variant, not a peer adapter.
- **candle / burn / MLC integration.** Rejected per §2.6.
- **`browser:webgpu@0.8.0` adopt lane creation.** Already live.
- **Peer's executorch state.** Caught up per recon.

---

## 7b. Spike D1 results (2026-08-31)

Spike D1 (Task #657) attempted `cargo build -p cognition-ggml-adapter --features llama-cpp --target wasm32-wasip2` against the local llama-cpp-rs fork. Blockers surfaced in progressive layers; four cleared in-session, layer 5 characterizes the remaining substantive work.

**Layer 1 — `parse_target_os()` panic.** Upstream `build.rs` only recognizes windows/apple/linux/android. Unknown target panics at `build.rs:395`.
- **Fix:** ~10 LOC. Add `TargetOs::Wasi` variant + parse arm recognizing `wasm32-wasip1`/`wasm32-wasip2`.
- **Cost:** trivial. Applied on cognition-fork branch (`ff38784`).

**Layer 2 — three exhaustive match arms.** `extract_lib_names` (117), `extract_lib_assets` (170), `library_file_exists` (202) each match `TargetOs::` exhaustively without wildcards, so adding a Wasi variant breaks compile.
- **Fix:** 3 lines. Add `| TargetOs::Wasi` to each Linux-like arm (Wasi uses `*.so` shared / `*.a` static, same `lib` prefix convention).
- **Cost:** trivial. Applied on cognition-fork branch.

**Layer 3 — bindgen uses host clang.** `bindgen` calls whatever `clang` is on PATH; on macOS that's Xcode's, which has no wasi sysroot → `stdio.h` not found.
- **Fix:** env var. Set `BINDGEN_EXTRA_CLANG_ARGS_wasm32_wasip2="--sysroot=$WASI_SDK/share/wasi-sysroot --target=wasm32-wasip2"`.
- **Cost:** no code change; caller-side env plumbing. `build.rs` could auto-detect Wasi target and inject this if desired (a real upstream amendment).

**Layer 4 — cc-rs uses host `clang++`.** Same issue as bindgen but on the C++ compile step for `wrapper_common.cpp`, `httplib.cpp`, etc.
- **Fix:** env vars. Set `CC_wasm32_wasip2` / `CXX_wasm32_wasip2` / `AR_wasm32_wasip2` / `CFLAGS_wasm32_wasip2` / `CXXFLAGS_wasm32_wasip2` pointing at wasi-sdk's binaries + sysroot.
- **Cost:** no code change; caller-side env plumbing.

**Layer 5 — actual wasi-p2 C++ portability. This is where Path D's real weeks-of-work lives.** Two hits observed in-session before stopping:

- **`ggml.c`** includes `signal.h`; wasi-p2 sysroot reports "wasm lacks signal support; to enable minimal signal emulation, compile with `-D_WASI_EMULATED_SIGNAL` and link with `-lwasi-emulated-signal`." Known-solved: add the compile define + link flag when target is Wasi. Small.
- **`cpp-httplib/httplib.h`** includes `net/if.h`; wasi-p2 has no `SIOCGIFCONF` / network-interface introspection. cpp-httplib is llama.cpp's built-in HTTP server example; it shouldn't be built at all for wasi-p2. Requires CMake option to skip it (e.g., `LLAMA_HTTP_LIB=OFF` on wasi target) plus corresponding `build.rs` amendment.

**Unquantified but definitely present** (didn't stop to hit these but they're expected from the ecosystem):
- llama.cpp uses `pthread` (needs `wasm32-wasip1-threads` or explicit atomics-only mode).
- Filesystem calls where the C++ code assumes POSIX behavior. Some already work under wasi-p2's filesystem preview; some don't.
- ggml's SIMD dispatch (needs `-msimd128` for the wasm target).
- Metal / CUDA / OpenCL / Vulkan native GPU codepaths — none apply; ggml-cpu-only for wasi-p2's baseline.

**Realistic effort estimate for Layer 5 clearance:**
- Basic wasi-p2 compat (signals, disable httplib, thread mode decision, SIMD flags): **1-2 weeks** for a first-cut `cargo build` success.
- Adding `GGML_WEBGPU=ON` support (needs the CMake amendment from design §2.5 + the shim from §7.4): **additional 4-6 weeks** for a working shim + first `ggml_backend_webgpu_init` returning a live backend under wasi-p2.
- First Qwen2.5-0.5B end-to-end through the full stack: **additional 1-3 weeks** of debug + Chrome integration.

**Grand total revised:** 6-11 weeks for Path D first-cut. Prior estimate (4-8 weeks) undercounted the "Layer 5" C++ portability work. Not fatal — still smaller than alternatives — but user should know before committing engineering to it.

**Spike D1 status:** Task #657 COMPLETE. Findings folded into this section + into the phase_2_path_d_state memory.

---

## 8. Phase 10 collapses into Phase 2

Original spec §Phase 10 was "remove the unnecessary Emscripten boundary." With Emscripten never present, **Phase 10 has nothing to remove**. Path D IS what Phase 10 was aiming for. The spec's §Phase 10 should be retired or repurposed for a different late-lifecycle concern.

Success criteria the old Phase 10 named (correctness / performance / bundle size / integration simplicity / no JS glue) now apply as **Phase 2's own acceptance criteria** for the `webgpu` feature on `cognition-ggml-adapter`:

| Criterion | Threshold |
|-----------|-----------|
| Correctness | Output token IDs bit-identical to CPU for greedy sampling on the reference set. §55 golden framework enforces. |
| Performance | Decode t/s ≥ 1.5× the CPU baseline for P05B/P15B/P3B; ≥ 1.2× for P7B. TTFT ≤ 500ms for P05B Q4. |
| Bundle size | Adapter component (Wasm + shim) < 10 MB gzipped, weights separate. |
| Integration | Adopt-lane JS glue ≤ 300 LOC beyond the already-shipped `webgpu-host-impl.js`. |
| No JS glue requirement | Component runs standalone in `wasmtime --wasi` with a mock WebGPU host, provable via a headless test. |

Phase 2 doesn't ship until all five are met.

---

## 9. Open questions

1. **Async webgpu.h operations under wasi-p2.** How the trilateral+ crates thread the needle — Spike D2 answers this. Anticipated pattern: async operations are stubbed to "not yet ready" polling loops that yield through wasi-io streams, or they're wrapped as component-model async futures via `browser:webgpu@0.8.0`'s async surface (which recon confirmed exists — `create-compute-pipelines-async`).

2. **wasi-sdk C++ compatibility with ggml-webgpu.** ggml-webgpu is C++20 with Dawn's `webgpu.h`. wasi-sdk 21+ supports C++20; the header is plain C. Very likely fine; Spike D1 confirms.

3. **`ggml-metal` vs `ggml-webgpu` on macOS native.** Once `LlamaCppWebGpuBackend` exists, callers on macOS have three GPU options: metal (fastest), vulkan (via MoltenVK), or webgpu (via wgpu-native / Dawn / whichever wasi-sdk links). Planner ranking policy is out of scope for this doc but needs a §38 follow-on.

4. **Multi-model per WebGPU device.** Same open question as before. Not a Phase 2 blocker.

5. **Shim reuse.** The `cognition-webgpu-c-shim` crate is genuinely reusable outside the LLM story. Executor/tvm/ort C++ paths that currently rely on Emscripten's Dawn bridge (if any do) could migrate to the shim. Not committing to those migrations in Phase 2; noting the option.

---

## 10. What this design does NOT commit to

- A ship date. Steps 1-3 gate the timeline; the cost number from Spike D2 sets step 4-5 duration.
- A specific reference model for "hello world" beyond Qwen2.5-0.5B-Q4_K_M being the aspirational target.
- Migrating any other C++ adapter to the shim in Phase 2. That's a §5 open question, not a commitment.
- Retiring `cognition-ggml-adapter`'s Metal / Vulkan features. Those stay authoritative for macOS + Linux/Windows native desktop GPU.

---

## References

- Spec: `docs/spec/cognition-llm-runtime.md` §21, §Phase 2, §Phase 10.
- Recon (2026-08-31): trilateral+ pattern from `wasi-nn-{executorch,ort,tvm,litert}-component`; `browser:webgpu@0.8.0` at `wit-packages/browser-webgpu/wit/webgpu.wit` (1713 LOC, 22 resources, timestamp queries + batched pipeline creation); adopt host at `web/src/runtime/webgpu-host-impl.js` (1329 LOC); `llama-cpp-sys-2 0.1.154` ships `ggml-webgpu.h` + CMake option but MISSING implementation source directory (moot under this design).
- Shipped scaffolding this design leans on: §22 `CpuCapabilities`, §29 `DeviceKind`, §37 `KvKey`, §40 `PerfDatabase`, §41 `SessionStats`, §52 `FallbackChain`, §54 `ConformanceSuite`, §56 `BenchHarness`.
