# Cactus-Compute Needle: upstream requests for Whistle browser lane

Draft text for an upstream community-tab post on
[`Cactus-Compute/needle3`](https://huggingface.co/Cactus-Compute/needle3)
or an issue on [`cactus-compute/cactus`](https://github.com/cactus-compute/cactus)
(the engine repo — `cactus-compute/needle` is only the Python wrapper).

Each ask is self-contained; pick whichever the Cactus team finds
easiest to action.

**Source-availability note (2026-10-09 investigation):**

The engine is open-source at
[`cactus-compute/cactus`](https://github.com/cactus-compute/cactus)
under a custom MIT-style license (free for individuals, research,
non-profits, and orgs < $2M; commercial license otherwise).  Tree
has `cactus-engine/`, `cactus-graph/`, `cactus-kernels/`, with
`transcribe.cpp` + public C API in `cactus-engine/cactus_engine.h`.

HOWEVER, the kernels (`cactus-kernels/src/*.cpp`) hardcode
`#include <arm_neon.h>` and use NEON intrinsics (`float16x8_t`,
`vaddq_f16`, …) directly without conditional guards or scalar
fallbacks.  CMake target hardcodes
`-march=armv8.2-a+fp16+simd+dotprod+i8mm`.  The repo's `cactus build`
CLI only lists `--apple`, `--android`, `--python` targets — no WASI,
no Emscripten.  The two wasm artifacts in the HF model repo
(`wasm/needle.wasm` Emscripten + `wasm-component/needle.component.wasm`
WIT) are prebuilt internally, origin not reproducible from the public
source tree.

Verdict: a direct wasi-sdk build of the engine as-is would hit the
NEON hardcode on the first kernel compilation.  Adding wasm support
requires either (a) upstream kernel-portability work (adding
scalar/wasm_simd128 fallbacks across ~20 kernel files, matching the
discipline llama.cpp and ggml use for their GGML_WASM_SIMD paths) or
(b) Cactus publishing the Emscripten build recipe.

---

## Context

We're integrating Whistle into [cognition](https://github.com/<org>/cognition),
a wasm-component-model demo of a semantic ML substrate.  We need
Whistle's audio transcribe path reachable from a browser-composed
`.wasm` artifact without a JS runtime (specifically: no Emscripten
MODULARIZE glue, no `createNeedle()` factory).  The browser lane
composes components via `wasmos-compose` / `wac`; every runtime
imports resolve into `wasmos:browser/*` satisfiers that implement
`wasi:filesystem` + friends against OPFS + fetch.

Needle's text completion is already live through this lane:

```
needle-text-component.wasm            imports cactus:needle/engine@3.0.0
                                      exports tegmentum:ai/text-generation
  wac plug ← wasm-component/needle.component.wasm
    (Cactus's prebuilt, 4.25 MB, WIT-shaped, Apache-2.0)
  cognitionc plan + submit-plan ← wasmos-compose
                                   wasi-browser-{io,cli,clocks,fs}
    = needle-text.wit-composed.wasm (8.7 MB, imports only wasmos:browser/*)
```

Whistle hits a wall at step 1 because `cactus:needle/engine@3.0.0`
in the current wasm-component build exposes only text verbs:

```wit
load:     func(model: list<u8>) -> result<_, failure>;
init:     func(sp?: string, tools?: string, index?: string) -> result<u32, failure>;
complete: func(input: string, max-new-tokens: u32) -> result<string, failure>;
embed:    func(input: string) -> result<list<f32>, failure>;
reset:    func();
```

`complete` only takes `input: string`; there's no path to pass PCM
through this WIT.  The C header (`wasm/needle.h`, `macos-arm64/needle.h`)
exposes the full audio API (`needle_transcribe`,
`needle_stream_transcribe_process`, `needle_set_audio`,
`needle_embed(_, pcm, samples, …)`), but those symbols aren't lifted
to the component's exports.

## Three concrete asks (any one unblocks us)

### Ask A — Extend the WIT with audio verbs (smallest change)

Add to `cactus:needle/engine@3.0.0` (or bump to `@3.1.0`):

```wit
record word {
    text: string,
    start-ms: u32,
    end-ms: u32,
    probability: f32,
}

record transcription {
    text: string,
    language: string,
    words: list<word>,                 // empty when word-timestamps=false
    ttft-ms: u32,
    decode-tps: f32,
}

record transcribe-options {
    language: option<string>,          // 2-letter, "" or absent = auto-detect
    keywords: list<string>,            // empty = no biasing
    word-timestamps: bool,
}

transcribe: func(
    pcm: list<f32>,
    opts: transcribe-options,
) -> result<transcription, failure>;

embed-audio: func(pcm: list<f32>) -> result<list<f32>, failure>;

// Optional — matches the C `needle_stream_transcribe_process`:
resource streaming-transcriber {
    constructor(opts: transcribe-options);
    push: func(pcm: list<f32>) -> result<stream-chunk, failure>;
    stop: func() -> result<transcription, failure>;
}

record stream-chunk {
    committed-words: list<word>,
    pending: string,
    language: string,
    received-seconds: f32,
    pass-ms: f32,
}
```

The audio-via-`complete` shape in the C API (`needle_complete`
with pcm + text merged) is less important than first-class
`transcribe`.

### Ask B — Ship a wasm-component for Whistle alongside the Emscripten one

Alongside `wasm/needle.{wasm,js}` (Emscripten) and
`wasm-component/needle.component.wasm` (WIT), publish a second
WIT component that wraps the audio C API:

```
wasm-component/
├── needle.component.wasm        # existing, text-only
├── needle.wit                   # existing
└── whistle.component.wasm       # NEW — exports cactus:whistle/transcriber
    └── whistle.wit              # NEW
```

This leaves `needle.component.wasm` unchanged and gives downstream
browsers a drop-in component for the audio side.

### Ask C — Publish the Emscripten/WIT build recipe

The engine source is already open at `cactus-compute/cactus`.
What's missing is a reproducible recipe for the two wasm builds
Cactus ships via HF (`wasm/needle.{wasm,js,h}` and
`wasm-component/needle.component.wasm`).  Publishing a
`cactus build --wasi-sdk` + `cactus build --emscripten` target —
even in draft form, pointing at whatever internal toolchain
produces today's artifacts — would let downstream rebuild without
Cactus shipping new WIT.

### Ask D — Accept kernel-portability PRs

The engine kernels (`cactus-kernels/src/*.cpp`) currently assume
NEON unconditionally.  Downstream contributors are willing to add
`#if defined(__wasm__) + wasm_simd128 fallback` paths matching the
discipline llama.cpp / ggml use for their GGML_WASM_SIMD arm.  Would
Cactus accept such PRs?  (Scope: ~20 kernel files; wasm_simd128
coverage is adequate for f32/f16/int8 paths that transcribe.cpp
actually hits.)

---

## Why not Emscripten?

The cognition demo bans Emscripten per `[[openvino-no-emscripten]]`
in its internal design memory: every C/C++ engine integration (ggml-
webgpu, LiteRT, ExecuTorch, OpenVINO) uses wasi-sdk + C shim →
wasm-component.  Emscripten's JS runtime glue breaks the component-
model composition story — the browser lane composes WIT components,
not script-tag factories.

## Who's asking

cognition browser demo integration.  Any of asks A/B/C above lands
Whistle in `web/public/runtime/whistle.wit-composed.wasm` with:
- rich transcription output (word timestamps + language + decode telemetry)
- streaming mic path via the composed-pipeline voice-tool recipes
  (`whistle → zero-shot classify`, `whistle → sentiment`, etc.)

Thanks for shipping Whistle — the model's size + latency profile is
exactly the right fit for the browser substrate.
