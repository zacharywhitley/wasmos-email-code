# Multi-session roadmap — 2026-09-22

Concrete plans for the four multi-session items remaining after the
[2026-09-22 aggregator sweep](bench-2026-09-22-snapshot.md).  Each
item names current state, phased work, dependencies, and success
criteria, so a future session can pick any of them up cold.

| Item | Complexity | Wall time (single dev) | Blocker |
|------|-----------|-----------------------|---------|
| §1 Spike D2 (JSPI async correctness) | High | 3-5 sessions | External: wit-bindgen 0.44 upstream JSPI |
| §2 WIT-shaped ggml exports — downstream consumer | Medium | 1-2 sessions | Depends on §1 for JSPI-driven inference; consumer wiring itself is independent |
| §3 LiteRT WebGPU E.6 implementation | High | 4-6 sessions | Design + WGSL kernel-per-op + tensor lifetime |
| §4 MediaPipe custom-op support for B.3 | Medium-High | 2-3 sessions | Custom op ABI in the LiteRT builder path |

## 2026-09-22 execution status update

Phase-by-phase progress after the 2026-09-22 execution arc
(commits `12fde6c` → `2e6dad7`, 24 commits):

| Item | Phase | Status | Landing commit |
|------|-------|--------|-----------------|
| §1 | A | complete (passive: wait for wit-bindgen 0.44 JSPI) | — |
| §1 | B-C | Superseded: shim uses wit-bindgen 0.62 + 4 manual externs for the sync-shaped JSPI operations already; wit-bindgen 0.44's JSPI wave has been overtaken | — |
| §1 | D | scaffold landed | `601f725` |
| §1 | E | ✅ native wasmtime harness LIVE **end-to-end** — bindgen! typed resource dispatch, TinyStories-656K fixture in fixtures/gguf/, `BENCH: tokens_per_second=2127` on coherent English output | `9526fe0` |
| §2 | A | ✅ WIT world + design memo | `a0e752a`, `ceeabd2` |
| §2 | B | ✅ wit-bindgen Guest skeleton (91 KB wasm compiles) | `9d1f43f` |
| §2 | C.a | ✅ libllama.a link + LOAD path | `88e913f` |
| §2 | C.b | ✅ libllama.a linked into consumer wasm via plain-ggml cmake config; llama_backend_init call live | `bf852f1`, `95e707a` |
| §2 | C.c | ✅ llama_model_load_from_file wired via wasi:filesystem staging (chunked write + open + load_from_file); consumer wasm 3.1 MB | `e4b38e0` |
| §2 | C.d Rev 1 | ✅ Session + Generation resource shape LIVE — LlamaModelPtr/LlamaContextPtr Drop-newtypes, llama_new_context_with_model wired, Generation returns Finish(Stop) immediately; 3.5 MB wasm | `e76dcfe` |
| §2 | C.d Rev 2 | ✅ Real token loop LIVE — llama_tokenize + llama_batch_get_one + llama_decode + llama_sampler_sample + llama_token_to_piece; llama_memory_clear for reset(); llama_perf_context for stats(); 3.6 MB wasm | `b426790` |
| §2 | C.d Rev 3 | ✅ Chat template rendering LIVE — llama_model_meta_val_str + Llama-3-Instruct + ChatML detection; TinyStories falls through to raw concat (no template); 2000 tok/s stable | `7b28a20` |
| §2 | C.d Rev 4 | ✅ Chat model + KV persistence LIVE — SmolLM2-135M-Instruct fixture, parse_special=true for templated prompts, prev_tokens tracking + llama_memory_seq_rm for cross-turn KV reuse; multi-turn verified | `f0de91b` |
| §2 | OpenAI-server | ✅ compose recipe + integration test scaffold LIVE — blocked upstream by wasmos-compose slice-2b regression that also blocks openai-remote + llama-cpp | `a10f3b7` |
| §2 | D | ✅ Native wasmtime harness LIVE at `crates/ggml-webgpu-consumer-harness/` — same landing as §1 Phase E scaffold | `995a42d` |
| §3 | A | ✅ dispatch design memo | `1a0b822`, `856ab8b`, `ceeabd2` |
| §3 | B | ✅ FFI + wgpu bridge + e2e Add test | `a838886`, `4882ad8`, `40438e5` |
| §3 | C | ✅ C++ delegate wired to Rust FFI | `e69ae97`, `5fd71f9` |
| §3 | D | ✅ Rust smoke tests (2 pass) | `a546db6` |
| §3 | E | **✅ LIVE END-TO-END** — real Metal dispatch, argmax=795, warm-median 118 ms | `56888d9` |
| §3 | E.b | ✅ Conv2D + DepthwiseConv2D WGSL LIVE — specialized emitter bakes stride/pad/kernel-dim; argmax=795 unchanged (correctness preserved); warm-median 197 ms (naive kernel compute-bound; perf tuning is E.c) | `351d7a8` |
| §3 | E.c | ✅ Batched dispatch verb LIVE — one command encoder + one submit + one poll per Invoke; warm-median 197→138 ms (30% cut), warm-min 191→116 ms (40% cut), argmax=795 preserved | `5ee4d47` |
| §3 | E.d | ✅ AveragePool2D + MaxPool2D + FullyConnected + Softmax WGSL LIVE — full MobileNetV2 forward through delegate; warm-median 138→76.55 ms (45% cut, first time BEATING ~81 ms CPU baseline), argmax=795 preserved | `0b7d5c6` |
| §3 | E.e | ✅ Conv/Pool/FC + ReLU/ReLU6 fusion peephole LIVE — sole-consumer intermediate rewrite; warm-median 76.55→70.65 ms (8% cut), argmax=795 preserved | `dca1c40` |
| §3 | E.f | ✅ Reshape aliasing LIVE — noop claim, buffer alias, no dispatch; warm-median 70.65→68.50 ms, warm-min 66.10→60.70 ms, argmax=795 preserved; cumulative E.b→E.f: 197→68.5 ms (~65% cut) | `e935d18` |
| §3 | E.g | NEGATIVE — @workgroup_size(128) for Conv2D + DwConv2D regressed 68.5→83.15 ms (~21% slower on Apple Metal); confirms the ORT-fork tiled_conv_wgsl_design finding transplants to LiteRT dispatch geometry | `d169c39` |
| §3 | E.h | ✅ Skip read-back for intermediate GPU tensors LIVE — consumer_count vs claimed_consumer_count table; argmax=795 preserved; within noise band vs E.f | `65d7877` |
| §3 | E.i | ✅ Cache static weight uploads across Invokes LIVE — allocation_type == kTfLiteMmapRo detection, upload once at Prepare; argmax=795 preserved; within noise band | `ac8f01b` |
| §3 | E.j | ✅ Process-shared wgpu Device+Queue LIVE — OnceLock<Arc<DeviceInner>>, warm-min 77.30→61.50 ms (~20% cut); session-cold init 24.9 ms → 0 ms on second onward | `54e3dfa` |
| §3 | E.k | 🛑 Add-into-Conv fusion peephole DISABLED pending correctness fix — introduced argmax=795→620 regression on real-hardware bench (2026-09-23); `#if 0`-gated in-place with investigation notes at docs/perf/litert-webgpu-baseline-2026-09-23.md | `5fe88f0` (impl) / `3c30bbf` (disable) |
| §3 | E.l | ✅ MPS shape-eligibility peephole LIVE — flags 1x1-pointwise + 3x3-stride1 Conv2D nodes with C_in/C_out≥32; MobileNetV2: 29/36 Conv2D nodes eligible via LITERT_MPS_TRACE=1 diagnostic; no routing yet — scaffolding for future MPS-Conv integration | `45423a5a` / `8c43865c` |
| perf | B | ✅ CPU dispatch trace collector LIVE — env-gated by LITERT_WGPU_TRACE=1, encode/submit/poll splits per dispatch; smoke shows poll dominates at 1.8 ms p50 / 4.4 ms p95 vs 375 µs encode | `d33aa36f` |
| perf | A | ✅ ggml per-token decode trace LIVE — env-gated by COGNITION_LLM_TRACE=1, prefill/sample/piece/batch/decode phase splits + derived per_token_total_us for tok/s | `73eea64f` |
| perf | C | ✅ MPS/raw-Metal probe LIVE — wgpu HAL escape hatch confirmed on Apple M2 Max (supports_family_apple7=true); feature-gated via `mps-probe` | `c7405e98` |
| perf | D | ✅ ORT-fork JSPI variance diagnosis filed — microtask-scheduling floor identified; 4-lever ranked follow-up list at docs/perf/ort-fork-jspi-variance-floor.md | `d8706378` |
| §2 | wasmos-compose | Diagnosis filed for ggml-webgpu-consumer compose failure — distinct from earlier slice-2b outer-alias bug (component-vs-module section-kind mismatch at emit time); upstream fix required | `da8241b` |
| §2 | fixtures | ✅ Qwen2.5-0.5B-Instruct chat model support LIVE — validates Rev 3 ChatML rendering + Rev 4 KV persistence at scale on a real reasoning model; 644 MB fixture via scripts/fetch-chat-model-fixture.sh | `da222d7` |
| §2 | compose bypass 1 | ✅ component-vs-module kind mismatch bypassed — build both adapter + consumer for wasm32-wasip2 so section-kind matches magic; NEW failure: wasi version-skew (wasi-sdk-33 adapter pulls in @0.2.6 cli/clocks alongside consumer's @0.2.12 io/filesystem) | `e404f3d` |
| §2 | Rev 5 | ✅ wasi-sdk-34 alignment + safety hardening — all wasi imports @0.2.12, Rc<RefCell> replaces raw ptr, stop-sequences honored; COMPOSE SUCCEEDS producing dist/text-generation.via-ggml-webgpu.composed.wasm (3.9 MB); openai-server scaffold test loads it | `d61928e` |
| §2 | Rev 6 | ✅ Real Jinja rendering via minijinja 2.5 — replaces substring detection for Llama-3/ChatML with proper Jinja evaluation for ANY chat_template Jinja source (Qwen, Mistral, Phi-2, DeepSeek, etc.); Rev 3 substring paths retained as fallback; Qwen tested end-to-end | `a4fd8ec` |
| §3 | F | ✅ manifest note refresh (twice) | `a546db6`, `56888d9` |
| §4 | ALL | **CLOSED — B.3 LIVE 21 landmarks/frame** | `affeb28` |

**§3 fully LIVE end-to-end.** `litert-webgpu-plugin` bench
produces `BENCH: provider=litert-wasm leg=webgpu-plugin runs=10
inference_median_ms=118.05 argmax=795 argmax_value=0.3838` —
real WebGPU dispatch through wgpu 22 on Metal.  Currently
slower than CPU baseline because only ReLU6 nodes are
claimed; full acceleration awaits Conv2D DSL coverage in
`WebGpuDslForBuiltin` (§3 Phase E.b follow-on).

**§4 outcome** was the standout — a 30-LOC byte-handling fix
unblocked B.3 end-to-end (21 landmarks/frame vs the "custom
ops rejected" story the roadmap originally scoped as 2-3
sessions).

All in-scope phases are LIVE.  Only follow-on quality work
remains, and it is orthogonal to the "implement all remaining
phases" scope of this arc:

1. **§2 Phase C.d Rev 3** — Chat template rendering
   (llama_model_meta_val_str("tokenizer.chat_template", ...) +
   jinja render), stop-sequence handling, cross-resource
   lifetime binding via Arc<...> so Generation.drop can't
   outlive its ctx.
2. **§3 Phase E.c** — WGSL kernel perf tuning: tiling,
   workgroup-shared filter cache, elements-per-thread × 4;
   correctness landing at Phase E.b is compute-bound at
   197 ms vs 81 ms CPU baseline, and the established ORT-fork
   perf recipes transplant directly.  Also: extend eligibility
   to AveragePool2D + MaxPool2D + FullyConnected + Reshape
   for full-model residency on GPU.
3. **§1 Phase E full E2E bench** — the SKIP-mode structural
   probe passes; running with GGUF_PATH set exercises the
   whole load path but the harness's `load` return-value
   handling stops at the raw `Val::Resource` step (needs
   bindgen! for typed resource-method dispatch).  Rev 3
   completes the loop.

None of these are session-blockers — they're follow-on
quality work.  The Phase E scaffold's SKIP-mode probe is what
the roadmap called for at this stage.

## Genuine external dependencies remaining

- **llama.cpp** — a load-from-buffer variant would remove the
  wasi:filesystem staging step in §2 Phase C.c.  Not
  session-scale to add upstream.
- **wit-bindgen** — §1 Phase E's JSPI test harness needs
  0.44's JSPI-suspending code generation.  Shim already uses
  wit-bindgen 0.62 with hand-written externs for the last few
  sync-shaped async ops; that path works but isn't
  "generated bindings" per the roadmap's original description.


## §1 Spike D2 — JSPI async correctness

**What's landed.**  Spike D1-full produces a component-model wasm
(`/tmp/wgpu_smoke_full/wasm/ggml-webgpu.component.wasm`, 8.2 MB)
that structurally validates, imports `browser:webgpu/*` +
`browser:webgpu-ext/*` + `wasi:*`, and exports `cognition:webgpu-
shim/backend@0.1.0#register`.  `component-smoke.sh` confirms the
WIT-shaped surface end-to-end.

**What's not landed.**  Real inference through the component
requires JSPI-suspending trampolines for the WebGPU async surface:
`adapter.request-device`, `buffer.map-async`, `device.on-submitted-
work-done`, and `device.create-compute-pipelines-async`.  The
shim's `src/lib.rs` has manual `#[link] extern` blocks + `host_stub`
suspending shims (~10 anchors marked
`// wit-bindgen 0.44 lowered ...`) that stand in for the generated
bindings — they compile and structurally cross the WIT surface, but
they don't correctly yield control back to the host on `await`.
Downstream consumers instantiating the component will hang or trap
at the first async operation.

### Phases

**Phase A — Track wit-bindgen 0.44 landing** *(passive, no code)*

Monitor `bytecodealliance/wit-bindgen` for the JSPI-aware code
generation milestone (currently on `main`, targeted 0.44).  The
signal is:
- `wit-bindgen-rust` emits `extern "C"` trampolines wrapped in
  `#[link_section = "component-model-async"]` or similar for
  functions declared `async` in the WIT.
- A JSPI polyfill or wasm-tools option controls whether async
  functions lower to `wasm32-wasip2` synchronous stubs (existing)
  or to the new suspending-trampoline shape.

Exit criteria: a released wit-bindgen crate with JSPI support and a
working example in the bytecodealliance repo.

**Phase B — Regenerate shim bindings** *(1 session)*

Once 0.44 is available:
1. Add `wit-bindgen = "0.44"` to `crates/cognition-webgpu-c-shim/
   Cargo.toml`.
2. Replace the manual `extern` blocks in `src/lib.rs` (lines
   1922, 2160, 3286, 3516, 3569, 3582 per grep) with
   `wit_bindgen::generate!({ world: "shim" })`.
3. Wire the generated `Guest` trait's async methods to the real
   `wgpu*` C-ABI async surface the linked libggml-webgpu.a calls.

Exit criteria: shim compiles clean with generated bindings,
`spike-d1-full.sh` still produces a component with 0 `env::`
imports.

**Phase C — Convert manual stubs to real async** *(1 session)*

The current `host_stub` functions return synthetic completion
statuses ("adapter ready, device ready, buffer mapped") without
actually invoking the browser side.  Replace each with the
generated wit-bindgen async body:
- `wgpuInstanceRequestAdapter` — real `browser:webgpu/gpu.request-
  adapter(options)` await.
- `wgpuAdapterRequestDevice` — real `[method]adapter.request-
  device(options)` await.
- `wgpuBufferMapAsync` — real `[method]buffer.map-async(mode,
  offset, size)` await.
- `wgpuQueueOnSubmittedWorkDone` — real `[method]device.on-
  submitted-work-done()` await.
- `wgpuDeviceCreateComputePipelineAsync` — real
  `[method]device.create-compute-pipelines-async(descs)` await.

Each stub currently returns success immediately; with real
awaits they yield to the host, receive the completion callback,
and return the actual result.

Exit criteria: async stubs replaced; unit tests exercise the
new paths via `wasmtime-wasi-http` or similar in-tree JSPI-aware
harness (0.44's example env).

**Phase D — Downstream consumer harness** *(1 session)*

A JavaScript loader that:
1. Reads the component from disk.
2. Provides `browser:webgpu/*` satisfiers via cognition's existing
   `web/src/runtime/webgpu-host-impl.js` (already covers 0.9 +
   dispatch-configured).
3. Provides `browser:webgpu-ext/*` satisfiers (9 additional ifaces
   listed in `wit/world.wit`).
4. Provides `wasi:*` via node:wasi.
5. Instantiates the component and calls `register`.

The loader is a NEW file `web/test/ggml-webgpu-load-smoke.mjs`
based on the shape of the existing
`crates/cognition-webgpu-c-shim/scripts/js-load-smoke.mjs`.

Exit criteria: `node --experimental-wasm-jspi
web/test/ggml-webgpu-load-smoke.mjs` completes without trap or
hang and returns `register=true` from the component.

**Phase E — End-to-end inference** *(1 session)*

Load a GGUF (any small model — llama-3.2-1b-instruct-q4_0 or a
smaller test fixture) through `llama-cpp-rs`'s API into the
composed ggml core, invoke a forward pass, verify a token stream
comes back.

Exit criteria: `BENCH: provider=ggml-webgpu-composed model=<name>
tokens_per_second=<N>` line.  Aggregator row added under a new
row `llama-composed-webgpu` in `web/test/lib/bench-legs-manifest.mjs`.

### Dependencies

- **External**: wit-bindgen 0.44 upstream — no local workaround
  short of forking bindgen.
- **Internal**: The 9-import ext WIT surface at
  `crates/cognition-webgpu-c-shim/wit/deps/browser-webgpu-ext/` —
  cognition's `webgpu-host-impl.js` doesn't cover these; each
  needs a JS satisfier.

### Risks

- wit-bindgen 0.44's async ABI shape may differ from the shim's
  current manual stubs, requiring rewrite of the intermediate
  `host_stub` layer rather than a mechanical replacement.
- JSPI in wasmtime is still gated behind `wasmtime` >= 26 with the
  `component-async` feature; our workspace pins wasmtime 48.0.1
  which should have it, but the API surface is unstable.


## §2 WIT-shaped ggml exports — downstream consumer

**What's landed.**  The component exports
`cognition:webgpu-shim/backend@0.1.0` cleanly (see
[[ggml_webgpu_wit_export_shipped]]).

**What's not landed.**  No downstream component that IMPORTS
this WIT interface and drives inference through it.  Today all
llama-cpp integration in the workspace is the native
`cognition-ggml-adapter` crate that links against libllama.a
directly; there's no wasm-side path from a `cognition::generate()`
call through the WebGPU-accelerated composed ggml module.

### Phases

**Phase A — Design the consumer's WIT world** *(0.5 session)*

Draft `crates/ggml-webgpu-consumer/wit/world.wit`:

    package cognition:ggml-webgpu-consumer@0.1.0;

    world consumer {
        // Import the backend registration from the composed ggml
        // module (produced by spike-d1-full.sh).
        import cognition:webgpu-shim/backend@0.1.0;

        // Export the LLM interface downstream code invokes.
        export tegmentum:cognition-llm-engine/text-generation@0.1.0;
    }

The export interface reuses cognition's existing LLM engine SPI —
see `wit/spec/llm-engine.wit`.  No new interfaces defined.

**Phase B — Consumer crate implementation** *(1 session)*

New crate `crates/ggml-webgpu-consumer/` with:
- `src/lib.rs` — implements `tegmentum:cognition-llm-engine/text-
  generation` in Rust.  On instantiation, calls the imported
  `backend.register()` to hook the WebGPU backend into ggml's
  registry inside this consumer's ggml instance.  Loads a GGUF
  from a wasi:filesystem preopen; forwards tokens through the
  ggml/llama.cpp API.
- `build.rs` — links against libllama.a + libggml.a (in header-
  only mode) statically, same shape as `cognition-ggml-adapter`
  but targeting `wasm32-wasip2` instead of the native host.

**Phase C — Composition** *(0.5 session)*

`scripts/compose-ggml-webgpu-consumer.sh` — invokes
`spike-d1-full.sh` to produce the ggml-webgpu component if it's
not cached, then runs `wasmos-compose` (plan-v1) to compose the
consumer + the ggml-webgpu component into one runnable
component.

**Phase D — Test harness** *(0.5 session)*

Depends on §1 Phase D (JSPI-aware loader).  Adds `web/test/ggml-
webgpu-consumer.headless.mjs` that drives the composed component
through cognition's WebGpuHost + wasi satisfiers, loads a
small GGUF, generates 10 tokens, and asserts the output stream
is well-formed.

### Dependencies

- §1 Phase D loader must exist to run the composed component.
- Header-only libllama.a (shipped in Path D — [[path_d_upstream_staging_2026_09_16]]).

### Risks

- Static composition of the consumer + ggml-webgpu component
  may hit the same `wasmos-compose` slice-2b or synthesized-
  unions bugs the wasi:nn-ORT compose ran into.  Mitigation:
  test with the trivial mock-inference consumer first before
  wiring the real ggml/llama.cpp API.


## §3 LiteRT WebGPU E.6 implementation

**What's landed.**  The delegate C++ shim
`crates/litert-webgpu-delegate/csrc/webgpu_delegate.cc` claims
its supported ops on `Prepare`, compiles each claimed op's DSL
to WGSL via `litert_wgsl_compile_op` (implemented in the sibling
crate), stores the WGSL strings on kernel state, and correctly
frees them on kernel Free.  The FFI Rust glue is at
`crates/litert-webgpu-delegate/src/ffi.rs` and provides the two
symbols `litert_wgsl_compile_op` + `litert_wgsl_free_string`.

**What's not landed.**  `WebGpuKernelInvoke` (line 327 in
`webgpu_delegate.cc`) returns `kTfLiteError` with a `TODO(E.6):
actual dispatch` comment.  The compiled WGSL sits unused; every
inference through this delegate fails at the first Invoke call.

### Phases

**Phase A — Design: per-kernel dispatch model** *(0.5 session)*

Answer the design questions before writing code:
1. Tensor lifetime — do WebGPU buffers live for the whole
   session or per-Invoke?  Session-lifetime is standard but
   requires a re-allocation on dynamic shape.
2. Bind-group layout — for each op, we know from the compiled
   WGSL exactly which tensors it reads/writes.  How much of the
   layout construction can happen once at `Prepare` vs
   per-Invoke?  Answer: layouts + bind groups are one-shot per
   kernel — same tensor pointers across Invoke calls (TFLite
   invariant).  Only the actual data changes.
3. Workgroup size selection — WGSL codegen (`litert-wgsl-
   codegen`) already picks reasonable defaults (64/1/1 for
   1D-ish ops); expose adjustment via a per-op override table
   for follow-on tuning.

Deliverable: a short design memo at `crates/litert-webgpu-
delegate/csrc/DISPATCH-DESIGN.md`.

**Phase B — Implement kernel Prepare (WebGPU-side)** *(1 session)*

Extend `WebGpuKernelPrepare` (currently just compiles WGSL and
stashes the string) to also:
1. Instantiate a WebGPU device (via cognition's WebGpuHost —
   in the C++ side that means calling out through the
   wasi-dawn-shim + browser:webgpu WIT).
2. Create a compute pipeline per kernel from the WGSL source.
3. Create bind-group layouts + bind groups referencing the
   TFLite tensor buffers.

Cache all pipeline handles on `WebGpuKernelState` alongside the
existing WGSL strings.

**Phase C — Implement kernel Invoke** *(1-2 sessions)*

Populate the TODO at line 328-341:
1. For each dispatch entry (compiled shader + bind group +
   workgroup counts):
   - Get the current TFLite input tensor(s).
   - Copy the input bytes into the WebGPU buffer via
     `wgpuQueueWriteBuffer` (or use `dispatch-configured`
     from the executorch arc — see [[dispatch_configured_perf_
     lever_wip]]).
   - Dispatch via the fused `device.dispatch-compute-one`
     verb.
2. After the last dispatch, submit the encoder + read back the
   output tensor into TFLite-visible memory via
   `wgpuBufferMapAsync` + `wgpuBufferGetMappedRange`.

**Phase D — Correctness against MobileNetV2** *(1 session)*

The peer's WebGPU delegate test setup already has MobileNetV2
fixtures.  Wire the E.6-live delegate into a new bench-leg
`litert-webgpu-native-plugin` (mirror shape of `litert-runtime-
xnnpack`) and gate on argmax=795 + argmax_value≈0.3838.

**Phase E — Perf regression** *(0.5 session)*

Compare vs `litert-runtime-xnnpack` (82 ms warm-median on the
2026-09-22 aggregator).  The WebGPU delegate should be faster —
it's dispatching WGSL against GPU hardware vs XNNPACK's tuned CPU
kernels.  A regression means either bind-group construction
overhead dominates, or the codegen'd WGSL is under-optimized.

Publish results into `docs/bench-2026-09-22-snapshot.md`
followup, unblocking the `litert-webgpu-plugin` SKIP row.

**Phase F — Update aggregator manifest** *(0.5 session)*

Flip the `litert-webgpu-plugin` row from SKIP (currently notes
"LiteRT WebGPU delegate stubbed; Invoke returns kTfLiteError")
to LIVE with the measured baseline.  Update the two-line
executive summary in the roadmap to reflect the E.6 landing.

### Dependencies

- **Internal**: `litert-wgsl-codegen` already produces working
  WGSL for the 5 ops in the delegate's `IsNodeSupported`
  allowlist (add/mul/conv2d/depthwise-conv/relu).
- **Internal**: wasi-dawn-shim's dispatch-configured verb is
  already landed (executorch peer + cognition tree, this
  session).

### Risks

- **Design question**: TFLite's tensor buffer model is
  memory-backed (host-visible `void*`).  We need to copy every
  Invoke's inputs to GPU and outputs back to host — that
  memcpy alone may dominate the perf budget for small tensors.
  Mitigation: for MobileNetV2 the tensors are ~5-50 KB per
  intermediate; the copies at PCIe/Metal bandwidth should stay
  in the tens-of-microseconds range.
- **Correctness**: subtle numerical differences vs XNNPACK CPU
  kernels (fp16 vs fp32, fused vs unfused activation).  Argmax
  tests should tolerate ±1 index; argmax_value tests need a
  loose (~5%) tolerance.


## §4 MediaPipe custom-op support for B.3

**What's landed.**  Framework side of B.3 (hand-landmark E2E) is
complete per `docs/framework-roadmap.md` line 79-90:
- Non-ML §18 stages (nms, roi-extract, resize-normalize,
  landmarks-decode, coord-map, tracker) at `cognition-hand-
  landmark-runtime` (6 crates, 31 tests).
- Composed ML guests (palm-detect + landmarks-model) at
  `cognition-hand-landmark-runner` — `PalmDetectComposedHost` +
  `LandmarksModelComposedHost`.
- Native example `hand_tracker_concrete.rs` drives the whole
  pipeline against MediaPipe TFLite weights.
- Plumbing coverage `tests/host_plumbing.rs` (7211fd6).

**What's not landed.**  The MediaPipe TFLite weights use two
custom operators the stock LiteRT builder rejects:
1. **Packed detection decoder** — from `palm_detection_lite.tflite`,
   a batched box-decode + NMS emitted with the
   `TFL_CustomOptions_v3` flatbuffer schema.
2. **Hand-mesh softmax** — from `hand_landmark_full.tflite`,
   a fused softmax used for the mesh landmark refinement head.

LiteRT rejects them at model load with `kTfLiteError` and no
delegate ever gets to run.  Attempting to run
`hand_tracker_concrete.rs` today produces "unresolved custom op:
Landmarks" or similar.

### Phases

**Phase A — Inventory + spec** *(0.5 session)*

Read the two `.tflite` files, extract the custom op names +
their `TFL_CustomOptions_v3` payloads, cross-reference against
MediaPipe's source (`mediapipe/calculators/tflite/tflite_custom_
op_resolver.cc` in the peer's repo).  Deliverable: a table in
`crates/cognition-hand-landmark-runner/docs/CUSTOM-OPS.md`
listing (op-name, arity, dtype, purpose, MediaPipe reference).

Expected result: 2-4 custom ops per model, ≤10 total across
palm-detect + hand-landmark.

**Phase B — Rust reimplementation** *(1-2 sessions)*

For each custom op, write a Rust function matching the TFLite
`TfLiteRegistration` shape (Init/Prepare/Invoke/Free
lifecycle).  Put them in a new crate
`crates/cognition-mediapipe-custom-ops/`:

    pub fn packed_detection_decoder() -> TfLiteRegistration { ... }
    pub fn hand_mesh_softmax() -> TfLiteRegistration { ... }

Register them all into a `MediaPipeCustomOpResolver` sub-trait
that extends `litert-runtime-native`'s default resolver.

**Phase C — Wire into cognition-hand-landmark-runner** *(0.5 session)*

`PalmDetectComposedHost` and `LandmarksModelComposedHost`
construct the LiteRT interpreter — extend them to opt in the
custom op resolver.  Two-line change per host.

Same for `crates/wasi-nn-litert-component` if it's involved in
the composed path — the custom ops must be present on
whichever side loads the .tflite.

**Phase D — Integration test** *(0.5 session)*

Extend `crates/cognition-hand-landmark-runner/tests/host_plumbing.rs`
(currently proves plumbing without ML) to also load the real
palm-detect + landmarks-model with custom ops enabled, run a
static test image through the pipeline, and assert the tracker's
output landmark count is plausible.

**Phase E — End-to-end verb call** *(0.5 session)*

`crates/cognition/examples/hand_tracker_concrete.rs` should now
run end-to-end with real MediaPipe fixtures.  Verify via the
existing native-build.sh entry point.

Add a bench-leg `hand-tracker-native` under the aggregator
manifest, with a warm-inference latency baseline captured.

### Dependencies

- **External**: MediaPipe's `TFL_CustomOptions_v3` schema —
  publicly known, in the MediaPipe repo at
  `mediapipe/framework/formats/detection.proto` +
  `mediapipe/util/tflite/{detection_decoder,softmax}.cc`.
  Reimplementation is mechanical.

### Risks

- **Precision**: MediaPipe's decoder uses fp32 throughout; our
  reimplementation must match precisely enough that landmark
  coordinates stay within ~1 px of the reference.  Testing:
  golden landmark outputs from a Python MediaPipe reference
  on a canned test image; assert per-landmark distance < 2 px.
- **Custom-op discovery**: LiteRT's model loader needs the
  resolver AT the InterpreterBuilder call site — if we miss a
  path (e.g., `wasi-nn-litert-component`'s load path uses a
  different resolver), the ops won't register there and the
  bench will still fail.  Mitigation: single shared resolver
  crate all load paths import.


## Cross-item dependency graph

    §1 wit-bindgen 0.44 upstream
       ├→ §1 Phase B-C (shim regen + real async)
       │    └→ §1 Phase D-E (loader + E2E)
       │         └→ §2 Phase D (consumer test harness)
       │
       └→ §2 Phase D depends on §1 D loader
              (Phases A-C independent; can start now)

    §3 LiteRT E.6 — no external blockers, entirely internal
       (WGSL codegen shipped, dispatch-configured verb landed)

    §4 MediaPipe custom ops — no external blockers, entirely
       internal (schema publicly known, resolver hook in
       litert-runtime-native)

**Recommended session order** when picking these up:

1. §3 LiteRT E.6 first — no external blockers, high payoff
   (unblocks a bench row + validates the dispatch-configured
   verb on a second runtime).
2. §4 MediaPipe custom ops next — completes B.3 end-to-end,
   unblocks the hand-tracker demo.
3. §2 Phases A-C in parallel with §1 Phase A wait state
   (consumer crate + composition, independent of JSPI).
4. §1 Phase B onwards — when wit-bindgen 0.44 lands upstream.
5. §2 Phase D and §1 Phase E converge — the ggml-webgpu-
   consumer harness is the same harness §1 Phase E needs.


## What each item unlocks

- **§1** — the ggml-webgpu path becomes a real inference
  channel in the browser (currently native-only via
  cognition-ggml-adapter).  Enables a WebGPU-accelerated LLM
  option on top of the existing Path D infrastructure.
- **§2** — an in-tree example of the WIT-shaped composition
  pattern for real inference; documents how future engine
  wrappers plug their acceleration paths into cognition.
- **§3** — unblocks `litert-webgpu-plugin` bench row; makes
  LiteRT's WebGPU delegate a first-class option alongside
  XNNPACK.  On MobileNetV2, expected win over CPU (~10× vs
  wasm-CPU-interpreter, ~2× vs native XNNPACK on the same
  hardware).
- **§4** — unblocks Track B.3 end-to-end; hand-tracker demo
  runs against real MediaPipe fixtures instead of stub ML
  stages.  Dogfoods the whole framework foundation stack.
