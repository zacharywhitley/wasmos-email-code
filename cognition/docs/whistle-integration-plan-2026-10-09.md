# Whistle integration plan — 2026-10-09

Integrate [Cactus Compute's Whistle](https://cactuscompute.com/blog/whistle)
(released 2026-10-02): a 16.9 MB CPU-only ASR model.  HF repo:
[`Cactus-Compute/whistle`](https://huggingface.co/Cactus-Compute/whistle).
Shares the Needle C++ engine with Cactus's text tool-calling model
(same `.cact` container format).

---

## Why this is worth doing

- **9× smaller than Whisper base** (16.9 MB vs 145.3 MB).
- **~7× lower first-token latency** (11.1 ms vs 73.2 ms on M4 Pro CPU).
- **~5× faster decode** (1,319 tok/s vs 266 tok/s).
- **Richer output than our existing transcribe**: word timestamps,
  detected language, speech embedding, keyword biasing.
- **Combined speech-to-tools** with Needle: audio → `audio_text` +
  `audio_language` + tool-call arguments in one call.  Enables an
  entirely new demo panel (voice-driven tool invocation).

---

## Architectural challenge: new runtime

Our existing inference-provider lanes cover ORT / LiteRT / TVM /
ExecuTorch / OpenVINO.  Needle's `.cact` format isn't any of these.
Needle has its own C++ engine (`libneedle.a`, `needle.h`, prebuilt
for 17 targets including WASI).

The right ADR-0004 shape is to introduce a new Layer-1 host primitive
alongside the existing five:

```
host:onnx-runtime      → inference-provider-ort      → ORT models
host:litert-runtime    → inference-provider-litert   → .tflite models
host:tvm-runtime       → inference-provider-tvm      → Relax-VM models
host:executorch-runtime → inference-provider-executorch → .pte models
host:openvino-runtime  → inference-provider-openvino → OpenVINO IRs
host:needle-runtime    → inference-provider-needle   → .cact models   ← NEW
```

The semantic layer stays the same: `whistle-component` exports
`tegmentum:ai/transcribe` and (optionally) a bespoke
`tegmentum:ai/whistle` interface for Whistle-specific knobs
(keyword biasing, speech embeddings, audio-depth control).

---

## Sequencing (ship incrementally)

Each stage ships end-to-end at the same close bar as previous batches
(compiles clean, WIT round-trips, panel wires through facade).  The
native-satisfier side (`libneedle.a` linkage) is the only part that
can't finish in a single pass; same deferral as the Tier T browser-
compose gap in previous batches.

### W1 — Transcribe WIT extension (backwards-compat)

Extend `wit/transcribe.wit`:

```wit
record word-span {
    text: string,
    start-ms: u32,
    end-ms: u32,
    probability: f32,
}

record transcription {
    text: string,
    // All optional — pre-existing callers ignore unseen fields.
    detected-language: option<string>,
    words: option<list<word-span>>,
    time-to-first-token-ms: option<u32>,
    decoder-tokens-per-second: option<f32>,
}

record transcribe-options {
    // ...existing fields unchanged...
    word-timestamps: option<bool>,
    keywords: option<list<string>>,
}
```

Pre-existing panels (Whisper) ignore the new fields.  Panel for
Whistle reads them.

### W2 — Whistle-specific interface

New `wit/whistle.wit`:

```wit
package tegmentum:ai;

interface whistle {
    use speech.{audio};
    use transcribe.{transcription, transcribe-error};

    /// Dense per-frame speech embedding without decoding a transcript.
    /// Output: one row per 80 ms frame, matching the model's encoder output.
    embed-speech: func(input: audio) -> result<list<f32>, transcribe-error>;

    /// Keyword-biased transcription using an Aho-Corasick automaton
    /// over user phrases.
    record biased-options {
        keywords: list<string>,
        /// Boost added to the log-prob of hypotheses matching a keyword.
        boost: option<f32>,
    }

    transcribe-biased: func(
        input: audio,
        options: biased-options,
    ) -> result<transcription, transcribe-error>;
}
```

### W3 — `host:needle-runtime` Layer-1 primitive

New wit-package at `wit-packages/host-needle-runtime/`:

```wit
package host:needle-runtime@0.1.0;

interface runtime {
    resource model {
        /// Load a .cact bundle by filesystem path (host-resolved).
        load: static func(path: string) -> result<model, string>;

        /// Transcribe 16kHz mono f32 PCM.
        transcribe: func(
            pcm: list<f32>,
            language: option<string>,
            keywords: option<list<string>>,
            audio-depth: option<u8>,
            word-timestamps: bool,
        ) -> result<transcribe-result, string>;

        /// Encode audio to the model's frame embedding without decoding.
        embed: func(pcm: list<f32>) -> result<list<f32>, string>;
    }

    record word {
        text: string,
        start-ms: u32,
        end-ms: u32,
        probability: f32,
    }

    record transcribe-result {
        text: string,
        language: string,
        words: list<word>,
        time-to-first-token-ms: u32,
        decoder-tokens-per-second: f32,
    }
}
```

### W4 — `inference-provider-needle` component

New crate `crates/inference-provider-needle/`.  Imports
`host:needle-runtime/runtime@0.1.0` and exports
`tegmentum:ai/inference` (generic seam) + the Needle-specific verbs
pass through.  Same shape as `inference-provider-ort`.

### W5 — `whistle-component`

New crate `crates/whistle-component/`.  Exports
`tegmentum:ai/transcribe` and `tegmentum:ai/whistle`.  Imports
`host:needle-runtime/runtime` directly (not the generic inference
seam — the Needle engine is a complete transcription pipeline, not
a generic inference primitive).  Analogous to how
`decision-composed-llama` imports `host:llama-runtime` directly.

### W6 — `needle-runtime-native` + `needle-runtime-wasm`

Native satisfier for the host primitive.  Wraps `libneedle.a` from
Cactus's prebuilt WASI artifacts.  Two crates to keep the pattern
consistent with ORT/LiteRT:

- `crates/needle-runtime-native/` — host-side, links `libneedle.a`
  from the OS-native build.  Used by wasmtime-based embedders.
- `crates/cognition-needle-wasmos-satisfier/` — wasm-side, wraps the
  WASI build of `libneedle.a`.  Used by browser-compose.

Native satisfier for first-cut: pull Cactus's prebuilt library + headers
from HF `Cactus-Compute/needle3` and bindgen the C API.

### W7 — REF entry + facade helper

```javascript
// web/src/runtime/cognition.js REF_REGISTRY addition
'Cactus-Compute/whistle': {
    capability: 'whistle',
    namespace: 'cognition-cactus-whistle',
    hfRepo: 'Cactus-Compute/whistle',
    modelRef: { namespace: 'Cactus-Compute', name: 'whistle', revision: 'main' },
    artifacts: [
        { runtime: 'cact', path: 'whistle.cact' },
    ],
    modelName: 'whistle',
    composedUrl: '/runtime/whistle.wit-composed.wasm',
    staging: 'opfs',
},
```

Facade:

```javascript
async function whistleTranscribe(audio, { language, keywords, wordTimestamps, modelRef } = {}) {
    const model = await load({ ref: modelRef ?? 'Cactus-Compute/whistle' });
    return model.transcribe(audio, { language, keywords, wordTimestamps });
}

async function whistleEmbedSpeech(audio, { modelRef } = {}) {
    const model = await load({ ref: modelRef ?? 'Cactus-Compute/whistle' });
    return model.embedSpeech(audio);
}
```

### W8 — `WhistlePanel`

Dedicated panel with:
- Mic record (5-30 s) or audio-file upload.
- Language override dropdown (auto / en / de / fr / es / it / nl / pl).
- Keyword biasing textarea.
- Word-timestamps toggle.
- Output: transcript, detected language, time-to-first-token, decode
  tok/s, per-word highlighted spans with hover timing.

### W9 — Composed-pipeline recipe: speech → tools

Future stretch: add a `voice-tool-call` recipe to
`ComposedPipelinePanel` that chains Whistle + Needle:
audio → `cognition.whistleTranscribe` → `cognition.needleToolCall(transcript, tools)`.
Needs Needle text-generation integration first (separate plan).

### W10 — Plan-composition + compose script

Same pattern as every other third-batch item.

---

## Status gate

- **W1-W2 (WIT extensions + new whistle interface)**: ships in one commit.
- **W3-W4 (host primitive + inference-provider)**: ships in one commit.
- **W5 (whistle-component crate)**: compiles clean on wasm32-wasip1;
  ships in one commit.
- **W6 (native satisfier)**: deferred first cut — needs Cactus's
  `libneedle.a` fetched + linked.  Panel surfaces
  `composed-artifact-pending` until this lands.
- **W7-W8 (REF + facade + panel)**: ships in one commit.
- **W9 (composed voice-tool recipe)**: deferred until Needle text-gen
  integration.
- **W10 (plan-composition)**: ships alongside W5.

Browser-side composed `.wasm` artifact pending the sibling wasmos
repo adding a Needle wac file + the native satisfier building clean.
Same deferral pattern as the Tier T items in previous batches.

---

## Non-goals

- Needle text-generation integration (`.cact` text model for tool
  calls).  Needs its own plan + Needle's text-side WIT shape.
  Natural follow-up once Whistle lands.
- GGUF / ONNX export of Whistle.  The point of Whistle is the
  Cactus engine's size + latency; an ONNX re-export loses that
  advantage.
- Multi-channel audio.  Whistle takes 16 kHz mono f32 only.
- Streaming transcription.  Same v0.2 deferral as the existing
  Whisper lane.

---

## Open questions

1. **License on `Cactus-Compute/whistle`?** The blog post doesn't
   name one.  Need to check the HF repo before shipping production
   deps.
2. **`.cact` format spec?** Not public.  Can we load `.cact` outside
   the Needle engine, or is the engine mandatory?  (If latter, our
   `host:needle-runtime` abstraction is the right shape.)
3. **WASI build of `libneedle.a`**: does it work under wasmtime
   with just wasi:filesystem + wasi:random, or does it need custom
   host primitives?  Needle's blog says "no dependencies" + the WASI
   target is in the 17 prebuilts.

Answers to 1-3 land in the first execution commit as a status note.

---

## Status — 2026-10-09 (first execution pass)

**Shipped in commits `4098b32a` (first pass) + this follow-up:**

| Stage | Deliverable | Status |
|-------|-------------|--------|
| W1 | Transcribe WIT extension | Skipped — we don't widen the existing `transcription` record (ABI break for Whisper lane consumers).  Rich fields live in the new `tegmentum:ai/whistle` interface instead. |
| W2 | `wit/whistle.wit` | ✅ shipped — defines `whistle` interface with `transcribe` + `embed-speech` verbs, `transcription` record with word timestamps + language + decode telemetry. |
| W3 | `host:needle-runtime@0.1.0` primitive | ✅ shipped — `wit-packages/host-needle-runtime/wit/needle-runtime.wit` + mirror at `wit/deps/host-needle-runtime/`.  Resource `model` with `load`, `load-from-path`, `transcribe`, `embed-audio` verbs. |
| W4 | `inference-provider-needle` | Skipped — `whistle-component` imports `host:needle-runtime` directly, same shape as `decision-composed-llama` imports `host:llama-runtime`.  Future `.cact` consumers can revisit the generic-seam path. |
| W5 | `whistle-component` | ✅ shipped — compiles clean on wasm32-wasip1.  Exports `tegmentum:ai/whistle` + `tegmentum:ai/transcribe`.  Loads bundle from `/models/whistle/whistle.cact` via the host primitive. |
| W6 | `needle-runtime-component` (wasm-first) | ✅ scaffold shipped — mirrors `litert-runtime-component` + `tvm-runtime-component`.  Exports `host:needle-runtime`, build.rs feature-gates static linkage against Cactus's wasip2 build of `libneedle.a` fetched from HF `Cactus-Compute/needle3`.  Compiles clean in stub mode (`cargo build --target wasm32-wasip1` — no feature flag needed).  Live transcribe path awaits header fetch to validate FFI symbol names. |
| W7 | REF entry + facade helpers | ✅ shipped — `Cactus-Compute/whistle` REF, dispatcher case, `cognition.whistleTranscribe` + `cognition.whistleEmbedSpeech`. |
| W8 | `WhistleRuntimePanel` | ✅ shipped — language picker, keyword biasing, word-timestamps toggle, audio-depth slider, confidence-shaded word timeline, mic + file input, embed verb. |
| W9 | Composed voice-tool recipes | ✅ shipped — `ComposedPipelinePanel` grew 4 Whistle recipes: `whistle → intent-classify` (zero-shot into 8 utterance categories), `whistle → sentiment`, `whistle → translate`, `whistle → summarize`.  Audio input path (file + 5s mic recording) added alongside the existing image path. |
| W10 | Plan-composition + compose script | ✅ shipped. |

**Worlds added to `wit/world.wit`:** `whistle-asr` (unplugged) and
`whistle-asr-composed` (plugged against the native needle-runtime
satisfier).

**Follow-up findings (2026-10-09 investigation):**

Investigated the HF repos to light up the real deployment path.
Three material findings:

1. **License: Apache-2.0** on both `Cactus-Compute/needle3` and
   `Cactus-Compute/whistle` (answers open question 1 — no license
   blocker).

2. **No `libneedle.a` for WASI.**  The `Cactus-Compute/needle3`
   platform folders are: `android-arm64`, `android-armv7`,
   `android-riscv64`, `ios-arm64`, `ios-sim-arm64`, `linux-arm64`,
   `linux-armv7`, `linux-mipsel`, `linux-riscv64`, `linux-x86_64`,
   `macos-arm64`, `tvos-arm64`, `wasm/`, `wasm-component/`,
   `watchos-arm64`, `windows-arm64`, `windows-x86_64`.  There is
   no `wasip2/libneedle.a`.  The two wasm-adjacent folders:
   - `wasm/`:  Emscripten-style build (`needle.wasm` + `needle.js`
     + `needle.h`).  Not a wit-component; needs JS glue.
   - `wasm-component/`: prebuilt wit-component
     `needle.component.wasm` (4.25 MB) + `needle.wit` (526 B).

3. **Cactus's shipped WIT exposes TEXT verbs only.**  Verbatim at
   `wit/deps/cactus-needle/needle.wit`:

   ```wit
   package cactus:needle@3.0.0;

   interface engine {
     record failure { code: s32, message: string }

     load:     func(model: list<u8>)         -> result<_, failure>;
     init:     func(system-prompt: option<string>, tools-json: option<string>,
                    tool-index-path: option<string>) -> result<u32, failure>;
     complete: func(input: string, max-new-tokens: u32) -> result<string, failure>;
     embed:    func(input: string)           -> result<list<f32>, failure>;
     reset:    func();
   }
   ```

   The C header (`macos-arm64/needle.h`) does expose audio verbs
   (`needle_transcribe`, `needle_stream_transcribe_process`,
   `needle_set_audio`, `needle_embed` for both text + speech), but
   those are NOT lifted to the WIT surface.  `complete` only takes
   `input: string`; the engine's "answers text input or PCM speech
   via complete" C-side convenience is not reachable through the
   WIT.

   **Consequence**: Whistle (audio-in) is blocked on Cactus adding
   audio verbs to `cactus:needle/engine@3.0.0`.  The
   `whistle-component` + `tegmentum:ai/whistle` + `host:needle-runtime`
   stay as aspirational WIT shape ready to drop in when audio verbs
   land upstream.

**Shipped under this follow-up:**

| Deliverable | Status |
|-------------|--------|
| `wit/deps/cactus-needle/needle.wit` | ✅ vendored verbatim from HF |
| `web/public/runtime/needle.component.wasm` | ✅ Cactus's prebuilt (4.25 MB) staged in-tree |
| Removed stale `needle-runtime-component` scaffold | ✅ (redundant — Cactus ships one) |
| Removed stale `host:needle-runtime` wit-package + wit/deps mirror | ✅ (speculative — no live satisfier) |
| New world `needle-text{,-composed}` in `wit/world.wit` | ✅ |
| `crates/needle-text-component/` | ✅ compiles clean on wasm32-wasip1.  Bridge: imports `cactus:needle/engine@3.0.0`, exports `tegmentum:ai/text-generation`.  Thin wrapper over `complete`/`embed`. |
| REF `Cactus-Compute/needle3` wired through dispatcher | ✅ |
| Facade `cognition.needleGenerate` + `cognition.needleEmbed` | ✅ |
| `NeedleTextPanel` + App.jsx tab "Needle 3 (Cactus · text completion)" | ✅ |
| NewCapabilitiesPanel row for Needle 3 | ✅ |
| `scripts/plan-composition/needle-text-browser/` + compose-plan.sh | ✅ composes Cactus's needle.component.wasm into the browser-lane artifact |
| Whistle integration (W1-W10) | ⏸ aspirational — awaits Cactus audio-verb WIT extension |

**Still-open follow-ups (externally blocked):**

Second investigation pass (2026-10-09) checked whether we could build
Cactus's engine ourselves via wasi-sdk + C shim (per memory
`[[openvino-no-emscripten]]`: "browser artifact = Wasm Component via
wasi-sdk + C shim; Emscripten REFERENCE ONLY").

**Finding: Engine source IS open; wasm/WASI build is NOT upstream.**

Correcting the first-pass finding — the engine source lives at
[`cactus-compute/cactus`](https://github.com/cactus-compute/cactus),
not at `cactus-compute/needle` (which is only the Python wrapper).
6.1k stars, custom MIT-style license (free for research /
non-commercial / orgs < $2M; commercial license otherwise).  Source
tree:

```
cactus-engine/   C API ({cactus_init, cactus_complete, …}) + transcribe.cpp
cactus-graph/    C++ graph layer (CMake)
cactus-kernels/  C++ kernels (CMake) — NEON-hardcoded, no fallbacks
```

**wasm/WASI build is NOT in-tree.**  The two wasm artifacts Cactus
ships at HF (`wasm/needle.{wasm,js}` Emscripten + `wasm-component/
needle.component.wasm` WIT) are produced by some internal recipe —
not reproducible from the public source.  CMake's cactus build CLI
documents only `--apple`, `--android`, `--python` targets.

**Hard blocker for an in-session wasi-sdk port:** every kernel file
(`attention.cpp`, `blas.cpp`, `matmul.cpp`, `scalar.cpp`,
`quants.cpp`, `conv2d.cpp`, …) directly `#include <arm_neon.h>` and
uses `float16x8_t`/`vaddq_f16`/etc. without conditional guards.
CMake hardcodes `-march=armv8.2-a+fp16+simd+dotprod+i8mm`.  Adding
wasm support requires a multi-file kernel port analogous to what
llama.cpp / ggml maintain for their GGML_WASM_SIMD path.

The engine source cloned locally at `~/git/cactus` for reference.

**Options forward (all external — multi-week or upstream):**

1. **Ask A — Extend WIT with audio verbs.** Smallest change: add
   `transcribe` + `embed-audio` + optional `streaming-transcriber`
   resource to `cactus:needle/engine`.  Drafted at
   `docs/cactus-upstream-ask-2026-10-09.md`.
2. **Ask B — Ship a second wasm-component for Whistle.** Beside
   `wasm-component/needle.component.wasm`, publish
   `wasm-component/whistle.component.wasm` with the audio surface.
3. **Ask C — Publish the wasm build recipe.**  Source is open;
   just the build-system path to produce the shipped wasm artifacts
   is internal.  Making it reproducible unblocks downstream
   rebuilds + custom WIT.
4. **Ask D — Accept kernel-portability PRs.** Open the door to
   downstream contributing `__wasm__` guards + wasm_simd128 /
   scalar fallbacks across the kernels.

**Emscripten adopt-mode was tried, then reverted** per project
guidance (commit `7810ed25` → reverted by `677ab006`).  The project
disallows Emscripten in production lanes.

**Draft upstream request** at `docs/cactus-upstream-ask-2026-10-09.md`
is ready to post as a Hugging Face community-tab discussion on
`Cactus-Compute/needle3` or a GitHub issue on
`cactus-compute/needle`.

**Whistle integration (W1-W10) stays scaffolded**:
`crates/whistle-component`, `wit/whistle.wit`,
`host:needle-runtime` wit-package + `wit/deps/host-needle-runtime/`
mirror, `WhistleRuntimePanel`, `scripts/plan-composition/whistle-browser/`,
`scripts/compose-whistle-plan.sh`.  All compile clean on
wasm32-wasip1; nothing changes until any of asks A/B/C lands upstream.

**Needle text — LIVE end-to-end (commit `def4b85e`):**

Full build chain executed in-session:

| Step | Artifact | Size |
|------|----------|------|
| `cargo build --release --target wasm32-wasip1 -p needle-text-component` | `target/wasm32-wasip1/release/needle_text_component.wasm` | ~115 KB core module |
| `wasm-tools component new --adapt wasi_snapshot_preview1=<46.0.1 reactor>` | `*.component.wasm` | 115 KB (WASI 0.2.12 imports) |
| `wac plug web/public/runtime/needle.component.wasm` | `dist/needle-text.composed.wasm` | 4.5 MB (imports only wasi:*) |
| `cognitionc plan + submit-plan` (wasmos-compose) | `web/public/runtime/needle-text.wit-composed.wasm` | 8.7 MB (imports only wasmos:browser/*) |
| `wit-js-bindgen` | `web/src/runtime/generated/needle-text.runtime-guest.mjs` | 70 KB |

cognition.js flipped from stub-only to real backend; `NeedleTextPanel`
is live.  `scripts/verify-composed-artifacts.sh` passes 28/28 (was
27, +1).
