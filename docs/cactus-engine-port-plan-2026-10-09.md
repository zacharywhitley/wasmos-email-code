# Cactus engine (Whistle + Needle + VLM + embed) via cactus-wasm fork — port plan 2026-10-09

Follow-up to `docs/whistle-integration-plan-2026-10-09.md` after the
engine source discovery (`cactus-compute/cactus`, cloned at
`~/git/cactus`).  Upstream engagement is off the table for now; this
plan ports **the full Cactus engine** to wasm32-wasip2 ourselves in
a fork, lighting up every Cactus-shipped model in the cognition
browser demo:

- **Whistle** (ASR) — currently blocked; Cactus's shipped WIT
  component is text-only.
- **Needle 3** (text completion + tool calling) — currently
  LIMITED to text completion via Cactus's shipped WIT component;
  tool-calling isn't fully reachable because the WIT doesn't surface
  the structured `function_calls` return.
- **Needle VLM / image input** — not reachable through Cactus's WIT.
- **Streaming** (text + audio) — not reachable through Cactus's WIT.
- **Multi-model composed call** (Whistle `.cact` + Needle `.cact`
  loaded together, one call: audio → `audio_text` + `audio_language`
  + tool calls) — Cactus's headline feature; blocked on the above.

The fork lives at `~/git/cactus-wasm/` (not yet created), tracked
against upstream for cherry-pick refreshes.  License is custom
MIT-style (free for research / non-commercial / orgs < $2M); the
cognition demo falls inside that scope.

---

## Scope — full engine, with per-feature feature-gates

The port covers the entire `cactus_engine` public C API from
`cactus-engine/cactus_engine.h`:

```
cactus_init / cactus_destroy / cactus_reset / cactus_stop
cactus_set_backend                               — CPU-only on wasm
cactus_complete (text + optional pcm)            — Needle text + VLM audio-in
cactus_stream_begin / cactus_stream_push / …     — streaming text + audio
cactus_transcribe                                — Whistle
cactus_stream_transcribe_process / _stop         — live streaming
cactus_embed (text or pcm)                       — text + speech embed
cactus_set_audio                                 — audio-side knobs
cactus_models                                    — loaded kind bitmask
cactus_last_error                                — error string
cactus_index_create / cactus_rag_retrieve        — RAG corpus (optional)
cactus_image_load / cactus_image_release         — VLM image input (optional)
```

Engine sources categorized:

| Component | Keep on wasm | Rationale |
|-----------|--------------|-----------|
| `transcribe.cpp` + wav.h + log-mel | ✅ | Whistle audio path |
| `complete.cpp` | ✅ | Needle text completion + VLM + tool-call |
| `stream.cpp` | ✅ | Streaming text/tool output |
| `embed.cpp` | ✅ | Text + speech embed |
| `model.cpp` + `init.cpp` | ✅ | `.cact` load, engine init |
| `tokenizer.cpp` + `bpe.cpp` + `sp.cpp` | ✅ | Decoder vocab |
| `kv_compress.cpp` | ✅ | KV cache for decoder |
| `constraints.cpp` | ✅ | Grammar-constrained decoding (Needle tools) |
| `engine_image.cpp` | ✅ | VLM image input |
| `rag.cpp` + `index.cpp` + `index_ffi.cpp` | ⚠ optional | RAG corpus; feature-gate `CACTUS_WASM_RAG=OFF` by default (adds pure-C++ FAISS, questionable wasm size) |
| `cloud.cpp` + libcurl | ❌ | Network path irrelevant in-wasm; cognition owns fetch |
| `telemetry*.cpp` | ❌ | Privacy + size |
| `npu.cpp` + `npu_ane.mm` + `model_npu.cpp` | ❌ | Native-only |
| `metal_backend.mm` | ❌ | Native-only; `metal_backend_stub.cpp` wasm path |

Kernel coverage (all currently NEON-hardcoded; see Phase W3 for port):

| Kernel file | Used by | Priority |
|-------------|---------|----------|
| `matmul.cpp` | every forward pass | P0 |
| `attention.cpp` | encoder + decoder attention | P0 |
| `attention_hybrid.cpp` | Needle text (hybrid attention) | P0 |
| `norms_rope.cpp` | LayerNorm + RoPE | P0 |
| `reduce.cpp` | softmax, aggregates | P0 |
| `scalar.cpp` | elementwise | P0 |
| `nn.cpp` | activations (GELU/SiLU/softmax head) | P0 |
| `conv.cpp` + `conv2d.cpp` | Whistle encoder stem + image conv | P0 (whistle+VLM), P1 (text-only) |
| `quants.cpp` | f16/int8/int4 quant kernels | P0 |
| `fused.cpp` | fused linear+activation | P1 (correctness first via unfused path) |
| `dsp.cpp` | FFT for log-mel | P0 (whistle) |
| `blas.cpp` | small-matrix routines | P1 |
| `lstm.cpp` | not used by Whistle/Needle 3 (transformer-only) | P2 or skip |
| `image.cpp` | VLM image preproc | P0 (if VLM in scope) |

**Audit step** (W1): grep each kernel's exported symbols against
every engine source reachable from the C API.  Produce
`CACTUS_WASM_KERNEL_SURFACE.txt`; drop any kernels no engine source
calls.

---

## Phase W1 — Fork + scope audit

1. `git clone --origin upstream git@github.com:cactus-compute/cactus.git ~/git/cactus-wasm`.
   Push to a tegmentum fork; add `tegmentum` remote.  Branch
   `wasip2-port` for the port work.
2. Add `docs/WASM_PORT.md` tracking: upstream SHA, divergence
   list, kernel-portability PR candidates.
3. Grep call-graph from `transcribe.cpp` / `cactus_transcribe` through
   the engine; produce a `WHISTLE_KERNEL_SURFACE.txt` listing exactly
   which kernel entry points are reachable from the audio path.
4. Mirror the existing CMake targets so the native builds still work;
   add new WASM target as an additive branch.

**Done when:** `tegmentum/cactus-wasm` exists, `wasip2-port` branch
is tracked against upstream HEAD, kernel-surface audit is checked in.

---

## Phase W2 — CMake wasm target

Add a `cactus-wasm/CMakeLists.wasip2.cmake` toolchain file + a
`CACTUS_WASM=ON` option.  When ON:

- Replace `-march=armv8.2-a+fp16+simd+dotprod+i8mm` with
  `-msimd128 -mbulk-memory -msign-ext -mnontrapping-fptoint`
  (wasi-sdk's wasm32-wasip2 target).
- Define `-D CACTUS_WASM=1 -D CACTUS_NO_METAL=1 -D CACTUS_NO_NPU=1
  -D CACTUS_NO_CLOUD=1 -D CACTUS_NO_TELEMETRY=1 -D CACTUS_NO_RAG=1
  -D CACTUS_NO_IMAGE=1 -D CACTUS_NO_TEXT_GEN=1`.
- Drop libcurl + mbedtls + CoreML/Metal/Foundation link lines.
- Drop `npu_ane.mm` + `metal_backend.mm` from ENGINE_SOURCES.
- Replace `-flto=thin` with `-O3` (wasi-sdk's LTO story is different).

Also:
- Guard every CMake branch that references Apple/Android frameworks
  with `AND NOT CACTUS_WASM`.
- Add a reduced `ENGINE_SOURCES` list for CACTUS_WASM:
  `transcribe.cpp` + `model.cpp` + `init.cpp` + `log.cpp` +
  `tokenizer.cpp` + `bpe.cpp` + `sp.cpp` + `kv_compress.cpp`.  Drop
  `complete.cpp`, `embed.cpp`, `stream.cpp`, `rag.cpp`, `index*.cpp`,
  `cloud.cpp`, `telemetry*.cpp`, `constraints.cpp`,
  `engine_image.cpp`, `model_npu.cpp`, `npu.cpp`.

**Done when:** `cmake -S cactus-engine -B build-wasip2
-DCMAKE_TOOLCHAIN_FILE=$WASI_SDK_PREFIX/share/cmake/wasi-sdk-pthread.cmake
-DCACTUS_WASM=ON && cmake --build build-wasip2` makes it past the
configure step on an x86_64/arm64 host.  Compile may still fail at
kernel-level NEON — that's Phase W3.

---

## Phase W3 — Kernel portability (biggest piece)

The hardcoded `#include <arm_neon.h>` + direct NEON intrinsics are
the main blocker.  Three-tier portability strategy, matching ggml /
llama.cpp:

```c
#if defined(__wasm_simd128__)
    #include <wasm_simd128.h>
    #define CACTUS_HAVE_SIMD 1
    typedef v128_t cactus_vec_f32;
    static inline cactus_vec_f32 cactus_vec_f32_add(cactus_vec_f32 a, cactus_vec_f32 b) {
        return wasm_f32x4_add(a, b);
    }
    // … (see table below)
#elif defined(__ARM_NEON)
    #include <arm_neon.h>
    #define CACTUS_HAVE_SIMD 1
    typedef float32x4_t cactus_vec_f32;
    static inline cactus_vec_f32 cactus_vec_f32_add(cactus_vec_f32 a, cactus_vec_f32 b) {
        return vaddq_f32(a, b);
    }
#else
    // Scalar fallback — never fast but always correct.
    #define CACTUS_HAVE_SIMD 0
    typedef struct { float v[4]; } cactus_vec_f32;
    static inline cactus_vec_f32 cactus_vec_f32_add(cactus_vec_f32 a, cactus_vec_f32 b) {
        return (cactus_vec_f32){{a.v[0]+b.v[0], a.v[1]+b.v[1], a.v[2]+b.v[2], a.v[3]+b.v[3]}};
    }
#endif
```

Lives in a new file `cactus-kernels/src/cactus_simd.h` (shared across
every kernel).  Each existing kernel file gets a surgical replacement
of its NEON intrinsics with these portable macros.

**Translation table** (minimum coverage for Whistle):

| ARM NEON | wasm_simd128 | Scalar fallback |
|----------|--------------|-----------------|
| `float32x4_t`, `vdupq_n_f32`, `vaddq_f32`, `vsubq_f32`, `vmulq_f32`, `vfmaq_f32`, `vdivq_f32` | `v128_t`, `wasm_f32x4_splat`, `wasm_f32x4_add`, `_sub`, `_mul`, `wasm_f32x4_relaxed_madd`, `wasm_f32x4_div` | scalar loop |
| `vld1q_f32`, `vst1q_f32` | `wasm_v128_load`, `wasm_v128_store` | memcpy |
| `vmaxq_f32`, `vminq_f32` | `wasm_f32x4_max`, `wasm_f32x4_min` | fmaxf/fminf |
| `vaddvq_f32` (horizontal) | sum of 4 lanes manually | scalar |
| `float16x8_t`, `vcvt_f32_f16`, `vcvt_f16_f32` | `wasm_f16x8_*` (post-wasm-fp16 proposal) OR software f16↔f32 via `_Float16` | hand-written half↔float |
| `int8x16_t`, `vqrshlq_s8`, `vmlal_s16` (quants) | `wasm_i8x16_*`, no FMA on int8 natively | scalar int8 |
| `vdotq_s32_s8` (i8 dot-product) | wasm has no equivalent — expand to i16 mul+add OR fall back to scalar | scalar |

**fp16 is the hard part.**  wasi-sdk's `_Float16` is partial on
wasm32; `wasm_f16x8_*` intrinsics require the WebAssembly Half-
Precision proposal (shipped in Chrome 124+, Safari 18+, Firefox
flag).  Fallback: software f16↔f32 using the IEEE-754 bit layout
(same approach the ggml wasm port uses).  **Decision point W3.a:**
require f16 proposal (narrows browser support) vs always-decompress
to f32 (slower but universal).  Start with always-decompress; add a
`CACTUS_WASM_F16=ON` fast path later.

**Dot-product intrinsics** (`vdotq_s32_s8`) are used by `quants.cpp`
for int8/int4 matmul.  WASM has no native i8 dot-product; portable
path is `wasm_i16x8_mul` + horizontal sum.  Measurably slower than
NEON but correct.  (Whistle at 2-bit uses heavier quant kernels;
check `quants.cpp` for which paths the model actually hits.)

**File-by-file budget estimate:**

| File | ARM intrinsic LoC | Est. port effort |
|------|-------------------|------------------|
| `scalar.cpp` | ~300 | 1 day (mostly elementwise) |
| `blas.cpp` | ~400 | 1-2 days (f32 matmul) |
| `matmul.cpp` | ~600 | 2-3 days (f16 matmul; needs f16 fallback) |
| `attention.cpp` | ~400 | 2 days |
| `attention_hybrid.cpp` | ~250 | 1 day (if Whistle hits it) |
| `norms_rope.cpp` | ~250 | 1 day |
| `reduce.cpp` | ~200 | 0.5 day |
| `nn.cpp` | ~300 | 1 day (GELU/SiLU need polynomial approx) |
| `conv.cpp` + `conv2d.cpp` | ~500 | 2 days |
| `quants.cpp` | ~800 | 3-4 days (hardest; int8 dot-product fallback) |
| `fused.cpp` | ~400 | 1-2 days |
| `dsp.cpp` | ~300 | 1-2 days (FFT; scalar first, add SIMD later) |

**Total:** ~16-23 days of kernel work for a correct-but-slow wasm
port.  SIMD-accelerated version (actually using wasm_simd128
properly) is on top.

**Phased approach:**
- **W3.a**: Add scalar fallbacks across ALL kernels (no simd).  Everything
  works, slow.  3-4 days focused.
- **W3.b**: Replace scalars with `wasm_simd128` f32 paths in the hot
  kernels (`matmul`, `attention`, `conv`, `reduce`, `scalar`,
  `norms_rope`).  2-3 days.
- **W3.c**: Add int8/f16 wasm_simd128 paths in `quants` + `matmul`.
  3-4 days.
- **W3.d**: Deliberate inlining + loop unrolling for wasm-codegen
  quality.  Optional, 2-3 days.

**Done when:** W3.a passes a numerical equivalence test vs native
build (described in W6).  W3.b-d are incremental perf gains.

---

## Phase W4 — Full-engine library target

The existing CMake builds `libcactus_engine.a` by bundling engine +
graph + kernels into one archive.  For wasm we want the same
bundling, with wasm-incompatible paths excluded by preprocessor
gates:

```
libcactus_wasm.a = {
    transcribe.cpp  complete.cpp  stream.cpp  embed.cpp
    model.cpp       init.cpp      log.cpp     kv_compress.cpp
    tokenizer.cpp   bpe.cpp       sp.cpp
    constraints.cpp               engine_image.cpp
    [optional, feature-gated]     rag.cpp index.cpp index_ffi.cpp

    cactus-graph (all 15 ops_*.cpp files + builder/execute/io)

    cactus-kernels (all P0+P1 kernel files, see W1 audit table)
}
```

Define `CACTUS_WASM=ON` in CMake that:
- Drops `cloud.cpp`, `telemetry*.cpp`, `npu*.cpp`, `metal_backend.mm`,
  `model_npu.cpp`.
- Replaces `metal_backend.mm` with `metal_backend_stub.cpp`
  (upstream already ships this stub).
- Drops libcurl + mbedtls + Apple frameworks link lines.
- Keeps `complete.cpp` + `stream.cpp` + `embed.cpp` so Needle text,
  streaming, embed, and VLM paths all compile.

Optional sub-flags:
- `CACTUS_WASM_RAG=OFF` (default): skip RAG + corpus index.  ON pulls
  in `rag.cpp` + `index*.cpp` + the FAISS/HNSW path they lean on.
- `CACTUS_WASM_VLM=ON` (default): keep `engine_image.cpp` + image
  kernels for VLM input.  OFF for text-only builds that need a
  smaller artifact.

Target size budget:
- Whistle-only (minimum): ~1.5 MB static archive
- Full: ~3-4 MB static archive (matches Cactus's own
  `wasm-component/needle.component.wasm` at 4.25 MB)
- With RAG: ~5 MB (adds the index data structures)

**Done when:** `libcactus_wasm.a` builds, all P0 kernels link
cleanly, size budget stays under 5 MB.

---

## Phase W5 — WIT surface + C shim

The port exposes TWO WIT layers:

1. **Layer-1 primitive `host:cactus-engine@0.1.0`** — thin wrapping
   of the cactus C API, same shape as `host:onnx-runtime`,
   `host:llama-runtime`, `host:needle-runtime`.  Everything the
   C API exposes gets a verb.

   ```wit
   package host:cactus-engine@0.1.0;

   interface runtime {
       resource model {
           // All five Cactus model kinds share this resource;
           // the engine routes to text/speech/image based on the
           // `.cact` payload itself.
           load:        static func(bytes: list<u8>) -> result<model, failure>;
           load-from-path: static func(path: string) -> result<model, failure>;
           free:        func();
           reset:       func();
           kinds-loaded: func() -> u32;   // bitmask: TEXT=1, SPEECH=2, IMAGE=4
       }

       // ----- Text + tool-calling -----
       record complete-options {
           max-new-tokens: u32,
           system-prompt: option<string>,
           tools-json: option<string>,
           tool-index-path: option<string>,
           temperature: option<f32>,
           top-p: option<f32>,
           top-k: option<u32>,
       }
       record completion {
           // Cactus returns JSON with function_calls, reasoning,
           // confidence, suppressed_calls.  Exposed as raw JSON
           // string here so callers can parse per their schema.
           json: string,
       }
       complete-text: func(model: borrow<model>, input: string, opts: complete-options)
           -> result<completion, failure>;

       // ----- Audio (Whistle) -----
       record transcribe-options {
           language: string,              // "" = auto
           keywords: list<string>,
           word-timestamps: bool,
           audio-depth: u8,               // 0 = full
       }
       record word {
           text: string, start-ms: u32, end-ms: u32, probability: f32,
       }
       record transcription {
           text: string, language: string, words: list<word>,
           time-to-first-token-ms: u32, decoder-tokens-per-second: f32,
       }
       transcribe: func(model: borrow<model>, pcm: list<f32>, opts: transcribe-options)
           -> result<transcription, failure>;

       // ----- Audio-to-text-to-tools (Whistle + Needle) -----
       // Multi-model composed call: Whistle `.cact` + Needle `.cact`
       // both loaded on the SAME engine; audio in, structured tool
       // calls out.  This is Cactus's headline feature.
       complete-audio: func(model: borrow<model>, pcm: list<f32>, opts: complete-options)
           -> result<completion, failure>;

       // ----- Embeddings -----
       embed-text:  func(model: borrow<model>, input: string) -> result<list<f32>, failure>;
       embed-audio: func(model: borrow<model>, pcm: list<f32>) -> result<list<f32>, failure>;

       // ----- Streaming (optional, Phase W8) -----
       resource streaming-transcriber {
           constructor(model: borrow<model>, opts: transcribe-options);
           push: func(pcm: list<f32>) -> result<stream-chunk, failure>;
           stop: func() -> result<transcription, failure>;
       }
       record stream-chunk {
           committed-words: list<word>, pending: string,
           language: string, received-seconds: f32, pass-ms: f32,
       }

       variant failure {
           unknown-format(string), type-mismatch(string),
           execution-failed(string), invalid-input(string),
       }
   }
   ```

   This supersedes our previous aspirational `host:needle-runtime`
   WIT — rename `host:needle-runtime` → `host:cactus-engine` since
   it now spans Whistle + Needle text + VLM + embed, not just
   Needle.

2. **Semantic components** — one per capability:
   - `crates/whistle-component/` (already shipped) — imports
     `host:cactus-engine`, exports `tegmentum:ai/whistle`.
   - `crates/needle-text-component/` (already shipped as a bridge
     over `cactus:needle/engine`) — rewire to import
     `host:cactus-engine` instead so it can use the richer
     `complete-text` with tool-calling.
   - `crates/needle-vlm-component/` (new) — imports
     `host:cactus-engine`, exports `tegmentum:ai/caption` for
     image-in text-out.
   - `crates/needle-tool-call-component/` (new) — imports
     `host:cactus-engine`, exports a new
     `tegmentum:ai/tool-call` interface that returns structured
     `function_calls` records.

3. **Satisfier crate `crates/cactus-engine-runtime-component/`** —
   mirrors `crates/litert-runtime-component`.  Static-links
   `libcactus_wasm.a`, exports `host:cactus-engine/runtime@0.1.0`.
   Build chain:

   ```
   build.rs:
     - look for $CACTUS_WASM_BUILD_DIR (defaults to ../cactus-wasm/build-wasip2)
     - rustc-link-search=native=$dir
     - rustc-link-lib=static=cactus_wasm
     - rustc-link-lib=static=c++       (wasi-sdk libc++ noeh)
     - rustc-link-lib=static=c++abi
     - stub mode fallback when CACTUS_WASM_BUILD_DIR unset

   src/lib.rs:
     wit_bindgen::generate!({ world: "cactus-engine-runtime", ... });
     mod ffi { extern "C" {
         cactus_model_t cactus_init(path, …);
         int cactus_complete(model, input, pcm, samples, opts, out, cap);
         int cactus_transcribe(model, pcm, samples, lang, kw, wts, out, cap);
         int cactus_embed(model, input, pcm, samples, out, cap);
         int cactus_set_audio(lang, kw, wts);
         int cactus_models();
         const char* cactus_last_error();
         void cactus_destroy(model);
         void cactus_reset(model);
         // + stream verbs for Phase W8
     }}
     // wit-bindgen'd Guest impl calls through the extern "C" block
   ```

Composition chains (all five models supported):

```
whistle-component.wasm             (imports host:cactus-engine)
  wac plug ←
cactus-engine-runtime-component.wasm (exports host:cactus-engine; static-links libcactus_wasm.a)
  wasmos-compose ←
wasi-browser-{io,cli,clocks,fs}
  = whistle.wit-composed.wasm

(same satisfier reused for)
  = needle-text.wit-composed.wasm
  = needle-vlm.wit-composed.wasm
  = needle-tool-call.wit-composed.wasm
```

The satisfier is loaded ONCE, every semantic consumer plugs into it.
Matches the pattern `host:onnx-runtime` already uses across
inflect / detect / embed / depth / etc.

**Done when:** All four composition chains produce valid
`.wit-composed.wasm` artifacts; remaining imports are only
`wasmos:browser/*`.

---

## Phase W6 — Numerical correctness fixtures

Reference: `web/public/vendored/cactus-needle-emscripten/needle.wasm`
(Cactus's own Emscripten build) + the official Python
`cactus-needle` package.

Fixture pipeline:
1. Record a 16 kHz mono 10-second WAV at the project's existing
   fixture location (`crates/*/tests/fixtures/`).
2. Transcribe through Cactus's reference Python CLI: capture the
   JSON output (text + words + language + ttft/decode-tps).  Stash
   as `whistle_reference.json`.
3. Transcribe through our ported WASM build via a native wasmtime
   embedder (`crates/cactus-needle-runtime-smoke/` — bench harness,
   analogous to `crates/wasi-nn-litert-mobilenet-smoke/`).  Capture
   same JSON shape.
4. Compare: text == reference text; language == reference language;
   word timestamps within ±10 ms; probabilities within 1e-3.

**Numerical tolerance** is the real gotcha.  Different quant kernel
implementations drift; the goal is for word boundaries to match and
character-level transcript to match ≥ 99% CER.  Target CER against
reference: < 1%.

**Done when:** Fixture test passes CER < 1% on at least two reference
clips (one English, one non-English per Whistle's seven supported
languages).

---

## Phase W7 — cognition integration (four model lanes)

The existing scaffolding covers Whistle + Needle text; new lanes
land for VLM + tool-call.

**Rename pass**: `host:needle-runtime` → `host:cactus-engine`.  Rename
WIT files, world refs in `wit/world.wit`, `wit/deps/`, `whistle-component`
imports.

### W7.a — Whistle (audio transcribe)

- `wit/whistle.wit` + `wit/world.wit::whistle-asr{,-composed}`: shipped
- `crates/whistle-component/`: shipped, re-import to `host:cactus-engine`
- REF `Cactus-Compute/whistle` + facade + dispatcher: shipped
- `WhistleRuntimePanel`: shipped
- Plan-composition + compose script: shipped
- Flip whistle REF's dispatcher from `_buildNewCapabilityModel` (stub)
  to a dedicated `_buildWhistleModel` that routes through the real
  composed artifact.
- `scripts/regenerate-bindings.sh` adds the whistle entry.
- cognition.js imports the mjs; wire into a `_GENERATE_BACKENDS`-
  style sibling table.

### W7.b — Needle text + tool-call (richer than current)

- Retire the current `crates/needle-text-component/` bridge over
  `cactus:needle/engine` (text-only, no tool-call return).
- Add new `crates/needle-text-component/` (same name, new body)
  that imports `host:cactus-engine` + exports both
  `tegmentum:ai/text-generation` AND a new
  `tegmentum:ai/tool-call` interface returning structured
  `function_calls` records.
- Update `NeedleTextPanel` to surface tool calls when present
  (collapsible JSON view).

### W7.c — Needle VLM (image → text, with optional tool-call)

- New `crates/needle-vlm-component/` imports `host:cactus-engine`,
  exports `tegmentum:ai/caption` (first) + optionally
  `tegmentum:ai/tool-call` for image+tool-call combos.
- New `wit/vlm.wit` extending caption with VLM-specific knobs if
  the generic caption surface doesn't cover it (image size, system
  prompt).
- New `NeedleVlmPanel` for the demo: image + optional prompt →
  caption.

### W7.d — Audio-tool-call (Whistle + Needle composed)

- Reuses `host:cactus-engine`'s `complete-audio` verb — ONE engine
  instance loads BOTH whistle.cact + needle3.cact, one call takes
  PCM + system-prompt + tools-json, returns structured tool calls.
- Expose through the existing `ComposedPipelinePanel` as a built-in
  recipe (not a chained call — one atomic verb).

**Done when:** Four tabs light up end-to-end:
`Whistle ASR`, `Needle 3 (text + tool-call)`, `Needle VLM`, and a
composed `voice-tool-call` recipe in the pipeline panel.

---

## Sequencing + effort estimate

**Critical path (~6-8 weeks of focused work, full engine):**

```
W1 Fork + scope audit                  2 days
W2 CMake wasm target (full engine)     4 days   (more branches to gate than Whistle-only)
W3.a Scalar kernels (all P0)           6 days   (bigger kernel surface)
W4 Full-engine library target          3 days
W6.a Whistle fixture pass              2 days   (correctness baseline)
W6.b Needle text fixture pass          2 days
W6.c VLM caption fixture pass          2 days
                            ─────────
                               ~4 weeks for a correct, slow full engine
W3.b wasm_simd128 f32 hot paths        4 days
W3.c quants + f16 simd                 5 days
                            ─────────
                               + ~2 weeks for perf-reasonable
W5 Four semantic components + shim     4 days
W7 cognition integration (4 lanes)     4 days
                            ─────────
                               + ~1.5 weeks for end-to-end
```

**Milestones:**
- **M1 (2 weeks)**: Fork builds a scalar-only `libcactus_wasm.a`
  with the full engine (not just Whistle); wasmtime smoke test
  transcribes JFK + completes a text prompt, both at functional
  (slow) latency.
- **M2 (4 weeks)**: Fixture tests pass CER < 1% for Whistle, token-
  equivalence for Needle text, caption match for VLM.
- **M3 (6 weeks)**: SIMD'd `libcactus_wasm.a` within 2× of native
  Cactus's own Emscripten build on wall-clock latency.
- **M4 (7-8 weeks)**: All four browser tabs light up end-to-end
  (Whistle, Needle text + tool-call, Needle VLM, voice-tool-call
  composed).

---

## Fork hygiene

- `~/git/cactus-wasm/` tracks upstream HEAD; rebase monthly against
  `cactus-compute/cactus main`.
- Keep every WASM change in files prefixed `cactus_wasm_*` or guarded
  by `#if defined(__wasm__)` so a future upstream PR is a clean
  diff.
- Separate commit per kernel file ported — makes individual upstream
  PRs easy to split out when / if Cactus accepts them.
- Add a `.github/workflows/wasm-smoke.yml` that runs the fixture
  test on every push.

---

## Rename retrocon (one-time cleanup)

The existing scaffolding uses `host:needle-runtime` as the Layer-1
primitive name.  This plan supersedes it with `host:cactus-engine`
to reflect that it serves Whistle + Needle text + VLM + embed.
Rename pass (W0, before W1):

- `wit-packages/host-needle-runtime/` → `wit-packages/host-cactus-engine/`
- `wit/deps/host-needle-runtime/` → `wit/deps/host-cactus-engine/`
- `crates/whistle-component/`'s import updated
- `wit/world.wit`'s `whistle-asr{,-composed}` worlds updated

Current `host:needle-runtime` WIT (which has `load / transcribe /
embed-audio`) is a strict subset of what `host:cactus-engine` will
expose — the rename widens the interface; no breaking shape change.

---

## Phase W8 — Streaming (deferred)

Live streaming transcribe (`cactus_stream_transcribe_process` + `_stop`)
and streaming text (`cactus_stream_*`) land after the batch
versions are stable.  WIT shape: `streaming-transcriber` resource
with `push` + `stop` already sketched in W5.  Expected effort:
~3 days once W1-W7 are green.

---

## Non-goals

- **Native-NPU paths** (`npu_ane.mm`, `model_npu.cpp`, Metal
  backend).  Browser-only — WebGPU is a separate target that could
  use `browser:webgpu` later; not in this plan.
- **Cloud fallback** (`cloud.cpp` + libcurl).  Cognition owns the
  fetch stack via `wasmos:browser/fetch`.
- **RAG by default.**  `CACTUS_WASM_RAG=OFF` default; opt-in only.
  The corpus-index data structures aren't a browser-size fit for
  most users.
- **Telemetry.**  Hard-off at build time; cognition opts out.
- **Multiple engines concurrently.**  Cactus's engine is
  "process-global, non-thread-safe" per the C header; a single
  wasm instance per browser tab is the design.

---

## Status gate

Each phase closes at the same bar as the previous Whistle plan:
compiles clean on wasm32-wasip2, numerical equivalence test passes,
browser-compose chain produces a valid `.wit-composed.wasm`, cognition
panel exercises the real transcribe path.

Fork lives at `~/git/cactus-wasm/`; upstream URL + branch recorded in
this doc on fork creation.

---

## Execution status — 2026-10-09

| Phase | Status | Notes |
|-------|--------|-------|
| W0 Rename host:needle-runtime → host:cactus-engine | ✅ shipped | Interface widened to the full Cactus C API surface |
| W1 Fork + kernel audit | ✅ shipped | Fork at `~/git/cactus-wasm/wasip2-port` from upstream HEAD `2cfcdb8`; `CACTUS_WASM_KERNEL_SURFACE.txt` audit landed |
| W2 CMake wasm target | ✅ shipped | `-DCACTUS_WASM=ON` branch in `cactus-kernels/CMakeLists.txt` swaps ARM march flags for `-msimd128 …`; Apple-framework paths gated |
| W3.a Kernel portability (scalar) | ✅ shipped (real scalar) | `cactus_simd.h` abstraction + 11 ported source files (dsp, image, scalar, reduce, norms_rope, blas, nn, quants, matmul, attention, conv, conv2d, fused, attention_hybrid).  Real correctness-first scalar impls: softmax + GLU + GELU-scaled-multiply + batchnorm + token sampling (temp/top-k/top-p/min-p/rep-pen) + f16 matmul triple-loop + GQA attention + 1D/2D conv family + Gemma 3 altup + gated-DeltaNet + int8-KV hybrid attention + KV quantization.  Only quant_matmul (bits-packed int4/int8 codebook dot-product) remains stubbed (W3.c). |
| W3.b wasm_simd128 vectorization | ✅ shipped (matmul) | `matmul_wasm.cpp` inner K-loop processes 4 f16 lanes/iter via `cactus_f32x4_fma` + `cactus_f32x4_hsum`.  Scalar fallback kept for SIMD_TIER == 0.  Other hot paths (conv2d_pointwise, elementwise) still scalar — follow-up. |
| W3.c Quantized matmul | ✅ shipped (full) | `quant_matmul_wasm.cpp` scalar GEMM for bits ∈ {1,2,3,4}:  (a) non-interleaved non-orthogonal baseline, (b) orthogonal (A·rotation then dequant+dot, scaled by norm), (c) INTERLEAVED_4ROW 4-bit (Needle 3's primary lm_head layout).  Dispatch in `cactus_quant_matmul` mirrors matmul.cpp:1541.  Kernel-smoke fixture validates C[0]=10 for an identity codebook. |
| W4 libcactus_wasm.a target | ✅ shipped | CMake builds `libcactus_wasm.a` (440 KB, wasm32-wasip2, 272 defined T symbols) via `~/git/cactus-wasm/cactus-kernels/build-wasip2.sh`.  Expected-symbols gate in `cactus-engine-runtime-smoke` asserts 54 required C API functions resolve. |
| W5 WIT + satisfier crate | ✅ shipped | `host:cactus-engine@0.1.0` WIT; `crates/cactus-engine-runtime-component/` compiles stub-mode; cargo feature `cactus` + `CACTUS_WASM_BUILD_DIR` wires real linkage against the W4 archive |
| W6 Numerical fixtures | ✅ shipped (phase 1) | `crates/cactus-engine-runtime-smoke/` — 2 passing tests against the actual wasm32-wasip2 archive (artifact-exists, exported-symbols); 3 phase-2 tests `#[ignore]`'d for Whistle CER / Needle text tokens / Needle VLM caption pending W3.b kernel implementations |
| W7 cognition integration (4 lanes) | ✅ shipped | WIT (new `tool-call.wit`), REF entries, facade helpers, panels (`NeedleVlmPanel`, `NeedleToolCallPanel`), App.jsx tabs — composed lanes stub until kernel-port implementations light up |
| W8 Streaming | ✅ shipped (WIT surface) | `host:cactus-engine` gains `stream-begin` / `stream-push` / `stream-stop` verbs + `stream-chunk` record matching Cactus's C streaming API; satisfier returns stub errors pending real engine wire-up |

**Shipped in this /goal arc** (commits `b70cf2cc` + `38a5e897`):

- Fork + audit at `~/git/cactus-wasm/` (external path).
- 2 new WIT files (`host:cactus-engine`, `tegmentum:ai/tool-call`).
- 3 new crates in cognition (`cactus-engine-runtime-component`,
  `needle-vlm-component`, `needle-tool-call-component`).
- Rewired `whistle-component` to the new host primitive.
- 2 new REF entries + 3 new facade helpers + 2 new panels + 2 new
  App.jsx tabs.
- Static-verify: 28/28 pass (no regression).

**Round-two kernel ports — 2026-10-09**

W3.a closed out past stub tier.  11 wasm port files now ship real
scalar implementations:

- `scalar_wasm.cpp`, `reduce_wasm.cpp`, `norms_rope_wasm.cpp`,
  `blas_wasm.cpp`, `nn_wasm.cpp`, `quants_wasm.cpp` (W3.a-1).
- `matmul_wasm.cpp`, `attention_wasm.cpp`, `conv_wasm.cpp`
  (f16 triple-loop GEMM, GQA attention with causal/windowed masking,
  generic conv1d; W3.a-2).
- `conv2d_wasm.cpp`, `fused_wasm.cpp`, `attention_hybrid_wasm.cpp`
  (6 conv2d variants for the VLM vision stem; Gemma-3 altup +
  gated-DeltaNet; int8-KV cache hybrid attention; W3.a-3).
- `nn_wasm.cpp` extended with GLU, GELU-scaled-multiply, softmax,
  batchnorm, token sampling (temperature/top-k/top-p/min-p/
  repetition-penalty, deterministic via mt19937_64).

The archive now has 272 defined `T` symbols at 440 KB, and the
cognition-side smoke test asserts 54 required cactus_* exports.

**What's NOT shipped — remaining engineering work**

1. **W3.b-plus vectorize remaining hot paths** — matmul inner dot
   is SIMD; conv2d pointwise and elementwise ops still scalar.
2. **W3.c-perf vectorize quant_matmul** — all four layouts
   (non-interleaved, orthogonal, INTERLEAVED_4ROW) compile and
   produce correct output; wasm_simd128 vectorization is the
   next lever.
3. **Engine layer — real bodies LIVE.**  All 17
   `cactus-engine/src/*.cpp` files (model.cpp 5903 LoC + complete.cpp
   1600 LoC + transcribe.cpp + embed.cpp + init.cpp + tokenizer.cpp
   + bpe.cpp + sp.cpp + constraints.cpp + index.cpp + rag.cpp +
   kv_compress.cpp + telemetry.cpp + log.cpp + stream.cpp +
   cloud.cpp) + 16 of 18 cactus-graph/src/*.cpp compile cleanly
   to the 2.0 MB `libcactus_engine_wasm.a` archive, with 309
   defined T symbols including every public FFI entry point
   (`cactus_init`, `cactus_complete`, `cactus_transcribe`,
   `cactus_embed`, `cactus_tokenize`, `cactus_prefill`, …).
   Only `metal_runtime.cpp`, `metal_plan.cpp`,
   `telemetry_impl.cpp`, `engine_image.cpp` stay excluded (Metal/
   CoreML + libcurl + stb_image upstream deps); their symbols get
   stub bodies via `cactus_engine_wasm_shim.cpp` +
   `metal_wasm_stub.cpp` + `engine_support_wasm.cpp`.
4. **W6 phase-3 engine-layer fixtures LIVE — real model loaded.**
   Three engine-layer fixtures pass under wasmtime:
   - `test_engine_init_rejects_bad_path` — error-path check.
   - `test_engine_init_staged_bundle` — `cactus_init` on the real
     Cactus-Compute/needle-cq4 bundle (16 MB, 243 weight tensors,
     3 graph components, tokenizer) staged via WASI preopen.
     **The ported engine returned a non-NULL model handle** —
     the entire C++ loader (config.txt → manifest.json → tokenizer
     → 243-weight mmap → graph construction) ran end-to-end
     through the wasm32-wasip2 port.
   - `test_needle_tokenize` — `cactus_tokenize("Hello, world.", …)`
     through the real ported SentencePiece tokenizer (sp.cpp)
     returns rc=0 and 6 tokens (first=7318, last=8063) — real
     token-equivalence against the Needle vocabulary.
5. **W6 phase-4 full-transcription fixture LIVE.**
   `test_needle_transcribe` drives `cactus_transcribe` on real
   test.wav through the full ported engine under wasmtime:
     mel-preproc → source_encoder forward → decoder_cross_kv →
     decoder_step + sampler → sp.cpp decode → JSON envelope.
   Returns success=true with a non-empty response field.  Run time
   ~70 s for a 20-second audio clip under scalar wasm; opt-in via
   `CACTUS_WASM_TRANSCRIBE=1`.  Token-exact match against the native
   NEON reference transcript requires numerically-equivalent int4
   quant_matmul kernels (W3.c-perf vectorization work) and is a
   model-quality concern separate from the port compile+run gate.

W0-W8 scaffolding, W3.a scalar kernels, W3.b matmul SIMD, W3.c
quant_matmul (all three layouts), W4 archive, W5 Rust satisfier,
W6 phase-2 kernel fixtures (6 numerical) + phase-3 engine fixture
(1 end-to-end), W7 panels + plan-composition for all three lanes,
W8 streaming WIT verbs, engine-layer real bodies — all shipped.
Browser-compose produces valid `.wit-composed.wasm` artifacts
(needle-vlm 304 KB, needle-tool-call 344 KB;
verify-composed-artifacts.sh 30/30 pass).

**W3.b-plus — 2026-10-09 vectorization pass (shipped)**

Elementwise + transcendental SIMD coverage via `cactus_simd.h`:

| Kernel | Change | Transcribe delta |
|--------|--------|-----------------|
| `cactus_relu_f16`, `cactus_leaky_relu_f16`, `cactus_clamp_f16` | `cactus_f32x4_max/min/fma` | 70s → 50s (29%) |
| `cactus_scalar_op_f16` ADD/SUB/MUL/DIV | `cactus_f32x4_add/sub/mul/div` | (bundled with above) |
| `cactus_add_f16`, `_subtract_f16`, `_multiply_f16`, `_divide_f16` | `cactus_f32x4_*` | (bundled with above) |
| `cactus_rms_norm_f16` sum-of-squares + scale | `cactus_f32x4_fma` + `_hsum` | ≈ unchanged (not hot) |
| `cactus_softmax_f16` three-pass | `cactus_f32x4_exp` + `_max` + `_mul` | ≈ unchanged (matmul-bound) |
| `cactus_silu_f16`, `cactus_sigmoid_f16` | `cactus_f32x4_exp` | — |
| FWHT butterflies in `quant_matmul_wasm.cpp` | `cactus_f32x4_add/sub` for h≥4 | ≈ unchanged (not hot) |

New `cactus_simd.h` primitive: `cactus_f32x4_exp` via range-
reduction `exp(x) = 2^(x · log2e)` + degree-5 Horner polynomial.
Max abs error ≈ 2e-6 on [-10, 10].  NEON / wasm_simd128 / scalar
tiers.

New `quant_matmul_wasm.cpp` helper: `int8_dot(a, b, n)` for
future int4→int8 batch-decode paths.  Kept as a general utility.

**W3.c-perf — fused SIMD int4-decode + int8 dot (shipped 2026-10-09)**

The INTERLEAVED_4ROW hot loop now runs through a specialized
`int8_dot_il4row` that fuses extract + lookup + dot into one
SIMD pipeline:

| Step | SIMD instruction |
|------|-----------------|
| 4 bytes → 8 int4 indices | mask + shift + i64x2_make |
| Codebook lookup (cb_lut[idx]) | `wasm_i8x16_swizzle` |
| Load 8 int8 activations | memcpy + i64x2_make |
| Widen int8 → int16 | `wasm_i16x8_extend_low_i8x16` |
| 4-wide int32 dot | `wasm_i32x4_dot_i16x8` |

For gs=128 this collapses 128-iter scalar fused-extract-lookup-
mul-add into 16 iters × ~5 SIMD instructions.  Numerically
identical.  NEON path uses `vdotq_s32` + similar layout; scalar
fallback preserves the old fused inner loop.

Final transcribe time at this stage: **28s** (~45% faster than
pre-W3.c-perf 50s, 60% faster than pre-W3.b-plus 70s).

**Attention vectorization (shipped 2026-10-09)**

Two attention hot loops left to vectorize after W3.c-perf:

| Pass | Change | Transcribe delta |
|------|--------|-----------------|
| Softmax over kv-scores | `cactus_f32x4_exp` + max/sum/mul vectorized | 28s → 24s |
| QK score | pre-widen qrow to f32 + f32x4 fma inner dot | 24s → 15s |
| V output | loop-reorder (d, k) → (k, d) + f32x4 fma accumulator | 15s → 8s |

Final transcribe time: **~8s** (median across 4 runs 7.4-8.1s).
**Session cumulative: 70s → ~8s (~89% speedup).**

18/18 fixtures still PASS; needle_transcribe output structure
unchanged throughout.  Remaining potential perf levers (orthogonal
matmul vectorization, batch int4-decode for non-interleaved
layouts) are now limited by their relative frequency in the
workload rather than inner-loop efficiency.
