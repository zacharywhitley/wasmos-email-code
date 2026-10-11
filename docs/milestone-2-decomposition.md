# Milestone 2 — Pipeline Decomposition

Scope: docs/architecture.md Part I §18 Milestone 2 — an explicit execution
graph of every stage from user input to browser audio playback, with each
stage classified as `browser` / `semantic component` / `inference provider`
/ `generic WasmOS service`, and the migration seams named.

Reads on top of [`milestone-1-inventory.md`](milestone-1-inventory.md).

The rule the classifications apply (architecture.md Part I §5):

> If code exists because Inflect is a TTS system, rather than because the
> browser needs to display or play something, it should preferentially
> live inside the component.

---

## 1. Full pipeline

Text → audio, top to bottom. Data flowing between stages is labelled where
its shape or type matters. Boxes show *what* runs; the seams introduced in
§3 name *where* they run.

```
User input (raw string)
        │  text: string
        ▼
┌───────────────────────────┐
│ splitText                 │  chunks: string[]  (≤280 chars, sentence-aware)
└───────────────────────────┘
        │
        ▼   for each chunk:
┌─────────────────────────────────────────────────────────────────────┐
│                                                                     │
│  ┌───────────────────────┐                                          │
│  │ normalizeText         │  regex pipeline: numbers, dates, times,  │
│  │                       │  money, acronyms, abbreviations, ...     │
│  └───────────────────────┘                                          │
│              │                                                      │
│              ▼   normalized chunk: string                           │
│  ┌───────────────────────┐                                          │
│  │ phonemize             │  espeak-ng (en-us), WASM.                │
│  │  (espeak-ng)          │  Returns segments split on clause marks. │
│  └───────────────────────┘                                          │
│              │                                                      │
│              ▼   segments: string[]                                 │
│  ┌───────────────────────┐                                          │
│  │ reinsertClausePunct.  │  Reattach ,.;:!? from normalized text    │
│  │                       │  (phonemizer stripped them).             │
│  └───────────────────────┘                                          │
│              │                                                      │
│              ▼   phoneme text: string                               │
│  ┌───────────────────────┐                                          │
│  │ PHONEME_OVERRIDES     │  Hand-patched IPA replacements.          │
│  └───────────────────────┘                                          │
│              │                                                      │
│              ▼                                                      │
│  ┌───────────────────────┐                                          │
│  │ cleanedTextToSequence │  Symbol table lookup.                    │
│  │                       │  Throws on unknown symbols.              │
│  └───────────────────────┘                                          │
│              │                                                      │
│              ▼   ids: int[]                                         │
│  ┌───────────────────────┐                                          │
│  │ add_blank interspersal│  [a,b,c] → [0,a,0,b,0,c,0]  if configured│
│  └───────────────────────┘                                          │
│              │                                                      │
│              ▼   sequence: int[]                                    │
│  ┌───────────────────────┐                                          │
│  │ tensor construction   │  tokens[int64: 1,N], lengths[int64: 1],  │
│  │                       │  length_scale[f32: scalar],              │
│  │                       │  noise_scale_w[f32: scalar] (SDP only)   │
│  └───────────────────────┘                                          │
│              │                                                      │
│              ▼                                                      │
│  ┌───────────────────────┐                                          │
│  │ ENCODER inference     │  session.run({tokens, lengths, ...})     │
│  └───────────────────────┘                                          │
│              │                                                      │
│              ▼   m_p_expanded[1,C,T'], logs_p_expanded[1,C,T'],     │
│                  y_mask[1,1,T']                                     │
│  ┌───────────────────────┐                                          │
│  │ randnFloat32Array     │  mulberry32 + Box-Muller,                │
│  │  (seed + chunk_index) │  length = inter_channels * frame_count.  │
│  └───────────────────────┘                                          │
│              │                                                      │
│              ▼   noise: f32[C*T']                                   │
│  ┌───────────────────────┐                                          │
│  │ z_p = m + noise *     │                                          │
│  │       exp(logs) *     │  tight loop over C*T' floats.            │
│  │       variation       │                                          │
│  └───────────────────────┘                                          │
│              │                                                      │
│              ▼   z_p[1,C,T'], y_mask[1,1,T']                        │
│  ┌───────────────────────┐                                          │
│  │ DECODER inference     │  session.run({z_p, y_mask})              │
│  └───────────────────────┘                                          │
│              │                                                      │
│              ▼   waveform[1,1,S] — silently truncated at S=4000     │
│                                    frames' worth inside the graph   │
│  ┌───────────────────────┐                                          │
│  │ edgeFade              │  5ms linear ramp at start + end          │
│  └───────────────────────┘                                          │
│              │                                                      │
│              ▼   chunk waveform: Float32Array                       │
│                                                                     │
└─────────────────────────────────────────────────────────────────────┘
        │
        │  emit chunk waveforms; between them, insert:
        ▼
┌───────────────────────────┐
│ boundaryPauseSeconds gap  │  zeros(round(sr * pause)); pause depends
│                           │  on previous chunk's ending punctuation
└───────────────────────────┘
        │
        ▼
┌───────────────────────────┐
│ concatenate + hard clamp  │  Float32Array of the whole take,
│                           │  clamped to [-1, 1]
└───────────────────────────┘
        │
        ▼
┌───────────────────────────┐
│ encodeWavPcm16            │  44-byte RIFF header + int16 samples
└───────────────────────────┘
        │
        ▼   ArrayBuffer (audio/wav)
┌───────────────────────────┐
│ Blob + URL.createObjectURL│
└───────────────────────────┘
        │
        ▼   Blob URL
┌───────────────────────────┐
│ <audio>.src / .play()     │  browser audio playback
└───────────────────────────┘
```

---

## 2. Model loading pipeline

Separate from the per-take path. Runs on model selection and on the initial
mount.

```
loadModel(modelKey)
        │
        ▼
┌───────────────────────────┐
│ serialize with _loading   │  native WebGPU EP rejects concurrent
│  promise chain            │  session creation
└───────────────────────────┘
        │
        ▼
┌───────────────────────────┐
│ disposeSessions           │  release previous encoder + decoder
└───────────────────────────┘
        │
        ▼
┌───────────────────────────┐
│ fetch config.json         │  sampling_rate, add_blank, inter_channels
└───────────────────────────┘
        │
        ▼
┌───────────────────────────┐        ┌────────────────────────────┐
│ downloadAllWithProgress   │◄──────►│ OPFS cache                 │
│  (encoder.onnx +          │        │  (best-effort; Safari      │
│   decoder.onnx)           │        │   Private Browsing = miss) │
└───────────────────────────┘        └────────────────────────────┘
        │
        ▼   ArrayBuffer × 2 + progress callbacks
┌───────────────────────────┐
│ feature detect            │  iOS blocklist + navigator.gpu +
│  → device: 'webgpu'/'wasm'│  requestAdapter() + WebGPU sticky-reject
└───────────────────────────┘
        │
        ▼
┌───────────────────────────┐
│ import(runtime entry pt)  │  onnxruntime-web/webgpu  OR
│                           │  onnxruntime-web/wasm
└───────────────────────────┘
        │
        ▼
┌───────────────────────────┐
│ createSessions            │  ort.InferenceSession.create × 2
│  (encoder + decoder)      │  with { executionProviders: [device] }
└───────────────────────────┘
        │
        ▼   ready state cached: _encoderSession, _decoderSession,
            _config, _modelKey, _device
```

---

## 3. Migration seams

Four boundaries. Each has a WIT interface (or a target for one), an owner
in the destination architecture, and a set of pipeline stages that cross
it.

### Seam A — Application ↔ Semantic Component

**Interface:** `tegmentum:ai/speech` (see `wit/speech.wit`).
**Owner:** `inflect.component.wasm`.
**Crosses:** the top and bottom of the graph — raw text in, WAV bytes (or
some other audio representation) out.

Everything in-between belongs behind this seam. The browser side becomes:

```
UI → text
       ↓
tegmentum:ai/speech.synthesize(text)
       ↓
audio → <audio> element
```

Open questions this seam raises (deferred to Milestone 3 WIT work):

- Progress reporting during long takes (currently `{ type: 'progress',
  payload: 0..1 }` from the worker).
- Streaming synthesis vs. one-shot return.
- Voice / speaker / speed / variation / seed as `synthesis-options` fields
  vs. separate methods.
- Audio representation: raw f32 PCM samples + sample rate, encoded WAV
  bytes, or a stream resource — trade off Part II §25 boundary cost vs.
  Part I §6 "boring browser integration."

### Seam B — Semantic Component ↔ Inference Provider

**Interface:** `tegmentum:ai/inference` (see `wit/inference.wit`).
**Owner:** whichever provider WasmOS resolves at composition time — first
target is ORT Web (Part I §9), longer-term TVM/AOT (§11).
**Crosses:** the two `session.run()` calls, and the model-load path
(`load` → `model` resource).

The seam intentionally sits *between* the two ONNX graphs, not around
both. The noise sampling and `z_p = m + noise * exp(logs) * variation`
step stays in the semantic component — the whole reason the graphs are
split is that noise shape depends on the encoder's runtime output and the
JS-side seed must control it.

That means one `synthesize()` call crosses this seam **twice** per chunk.
For a many-chunk take on a 4M-param model the boundary cost matters —
this is exactly the shape architecture.md Part II §25 warns about:

```
one take, N chunks:
    N × (encoder call + decoder call)
       = 2N crossings of the inference-provider WIT
```

Tensor representation (value vs. resource — see `wit/inference.wit` header)
is the pivotal design choice for this seam.

### Seam C — Semantic Component ↔ WasmOS Services

**Interface:** whatever WasmOS exposes for artifact distribution +
capability-driven variant selection (architecture.md Part I §16, Part II
§12–13).
**Owner:** WasmOS.
**Crosses:**

- Model download (`fetch(`${base}/encoder.onnx`)`, `.../decoder.onnx`,
  `.../config.json`).
- OPFS caching (client-side artifact cache — becomes a WasmOS-managed
  artifact store).
- Model / variant selection (currently a UI dropdown, becomes
  capability-driven).
- Feature detection (WebGPU adapter — moves under FeatureCreature; §3
  distinction between runtime capabilities and installed services).

Nothing in the browser JS today has any awareness of this being a WasmOS
concern — it's all ad-hoc `fetch()` + OPFS. That's fine for Milestone 4,
but by Milestone 7 the semantic component asks WasmOS for its model,
doesn't fetch it.

### Seam D — Application ↔ Browser

**Not a new interface** — just plain DOM. Kept explicit so it doesn't
accidentally absorb anything above it.

Owns exactly:

- Text input (the `<input>` and its state).
- `URL.createObjectURL` + `<audio>` element playback.
- The one-`<audio>`-element-per-session reuse dance (iOS-driven).

Everything else that today lives in `App.jsx` or `inflect.js` is either
model-agnostic UI (loading spinners, sliders) or a thin wrapper around the
seam-A call.

---

## 4. Stage-by-stage classification

Extends the inventory §14 table with the seams from §3 and a note on the
migration route for each. Ordering matches §1.

| # | Stage | Source | Target | Seam | Migration note |
| --- | --- | --- | --- | --- | --- |
| 1 | Text input | `App.jsx` | **browser** | D | Stays put. |
| 2 | Whitespace normalize | `inflect.worker.js:167` | **semantic** | A | Inside `synthesize()`. |
| 3 | `splitText` | `inflect.utils.js:36` | **semantic** | A | Pure function; direct port. |
| 4 | `normalizeText` | `inflect.text.js:127` | **semantic** | A | ~120 lines of regex; direct port. |
| 5 | `n2words` (numbers→words) | npm dep | **semantic** | A | Bundle equivalent (n2words is data + rules, portable). |
| 6 | `phonemize` (espeak-ng) | `phonemizer` npm | **semantic** | A | Espeak-ng bundled into the component. Sizes the artifact; see [§5](#5-notes-and-follow-ups). |
| 7 | `reinsertClausePunctuation` | `inflect.text.js:260` | **semantic** | A | Bug-hide for the `phonemizer` npm package. Likely disappears if espeak-ng is called directly. |
| 8 | `PHONEME_OVERRIDES` | `inflect.text.js:246` | **semantic** | A | Static table. |
| 9 | `cleanedTextToSequence` | `inflect.text.js:26` | **semantic** | A | Symbol table lookup. |
| 10 | `add_blank` interspersal | `inflect.worker.js:122` | **semantic** | A | Config-driven; needs `config.data.add_blank` (Seam C). |
| 11 | Tensor construction | `inflect.worker.js:136` | **semantic** | B | Format depends on `tegmentum:ai/inference` tensor rep. |
| 12 | **Encoder inference** | `inflect.worker.js:145` | **inference provider** | B | First crossing per chunk. |
| 13 | `randnFloat32Array` | `inflect.utils.js:20` | **semantic** | (none) | The reason the graph is split. Must live where the seed lives. |
| 14 | `z_p` construction loop | `inflect.worker.js:153` | **semantic** | (none) | Tight loop over `inter_channels * frame_count` floats. |
| 15 | **Decoder inference** | `inflect.worker.js:162` | **inference provider** | B | Second crossing per chunk. |
| 16 | `edgeFade` | `inflect.utils.js:64` | **semantic** | A | Per-chunk waveform touch-up. |
| 17 | `boundaryPauseSeconds` gap | `inflect.worker.js:174` | **semantic** | A | Zero-fill; punctuation table. |
| 18 | Concat + clamp | `inflect.worker.js:181` | **semantic** | A | Standard. |
| 19 | `encodeWavPcm16` | `inflect.utils.js:78` | **semantic** | A | Only if `synthesize()` returns encoded bytes. If it returns raw PCM, WAV encoding lives above the seam or disappears entirely (browsers can play raw PCM via WebAudio). |
| 20 | Model download | `inflect.utils.js:126` | **WasmOS service** | C | Ad-hoc `fetch` → WasmOS artifact fetch. |
| 21 | OPFS cache | `inflect.utils.js:117-172` | **WasmOS service** | C | Ad-hoc OPFS → WasmOS artifact cache. |
| 22 | Runtime entry-point import | `inflect.worker.js:45` | **inference provider** internal | B | Provider chooses its own build; not the component's concern. |
| 23 | WebGPU adapter feature detect | `inflect.worker.js:36` | **FeatureCreature** | (system) | Runtime capability, not a service (architecture.md Part I §3). |
| 24 | iOS blocklist | `inflect.worker.js:96` | **inference provider** | B | Provider-specific workaround. Should not leak into the semantic component. |
| 25 | Concurrent-load serialization | `inflect.worker.js:72` | **inference provider** | B | Native WebGPU EP quirk. |
| 26 | WebGPU sticky-reject | `inflect.worker.js:34, 107` | **inference provider** | B | Provider-specific. |
| 27 | Progress callback | `inflect.worker.js:91` | **?** | A + C | Two different progresses: model download (C — WasmOS) and synthesis (A — a channel on `speech.synthesize`). Currently conflated into one worker message; needs splitting. |
| 28 | Model / variant selection | `App.jsx:64` | **WasmOS** | C | UI dropdown becomes capability-driven per Part II §12. |
| 29 | `Blob` + `URL.createObjectURL` | `App.jsx:100` | **browser** | D | Stays. Depends on Seam A's audio representation. |
| 30 | `<audio>` playback + reuse | `App.jsx:125-141` | **browser** | D | Stays; iOS lifecycle handling stays with the browser. |

Rows 22, 24, 25, 26 are the biggest surprise from the inventory: a
non-trivial amount of the current worker code exists solely to compensate
for the current provider (ORT Web + native WebGPU EP). Behind Seam B, none
of that is visible to the semantic component. It also travels with the
provider when Milestone 9 swaps ORT Web out for TVM/AOT — the new
provider won't need any of it, but may need its own set.

Rows 13 and 14 are the two stages *without* a seam label: they can't
move. The RNG has to be on the same side of Seam B as the seed input, and
`z_p` has to be on the same side of Seam B as the RNG. Both stay in the
semantic component, and the seam is drawn between the two ONNX graphs.

---

## 5. Notes and follow-ups

Things the decomposition made concrete, ordered by which milestone they
affect.

**For Milestone 3 (WIT design):**

- Seam A's audio representation is the biggest live question. Raw f32 PCM
  + sample rate has the lowest boundary cost and matches what the model
  actually produces, but forces callers to run a WebAudio codec dance for
  playback. Encoded WAV bytes match today's `Blob`-based DX. A stream
  resource is best for long takes but heaviest interface. Prototype all
  three (Part II §28-E is the precedent for this kind of experiment).
- Seam A needs a progress channel (or a streaming return shape) — long
  takes today report incremental progress and the current provisional
  `synthesize: func(text) -> result<audio, ...>` can't.
- Seam B needs an answer on tensor representation (`list<u8>` vs.
  resource-based) before it's frozen. This is the single biggest
  performance decision in the whole architecture (Part II §25).
- Seam B needs a way to express "the two `session.run()` calls in this
  chunk are on the same graph family" so a smarter provider (WebGPU EP,
  TVM/AOT) can keep buffers on-device between them and skip an
  encoder-output → GPU-download → z_p-upload → decoder round trip.
- The `noise_scale_w` conditional (SDP only) is metadata the component
  needs to read at load time. That either lives in a WasmOS model manifest
  (Seam C) or gets exposed by the inference provider (Seam B) via
  `inputNames`-equivalent introspection.

**For Milestone 4 (Inflect component build):**

- Espeak-ng packaging. The `phonemizer` npm package embeds a gzipped
  espeak-ng-data blob and does its own inflation at module load — that
  works but it's the JS-package shape. Options for the component:
  1. Compile espeak-ng + data as part of the component itself (largest
     artifact, cleanest architecture — matches Part I §21).
  2. Expose phonemization as a separate WasmOS service (smaller
     component, another WIT to design).
  3. Keep `phonemizer`-equivalent behavior by embedding espeak-ng-data
     as a Wasm asset (compromise).
  Whichever path, `reinsertClausePunctuation` is likely to disappear:
  it's a workaround for `phonemizer`'s clause-stripping behavior. Calling
  espeak-ng directly gives back the punctuation.
- Decoder truncation at 4000 frames is a hidden limit today. The
  component should either detect it (`sample_count` too low relative to
  `frame_count`), chunk harder before hitting it, or surface it as a
  `speech-error` variant.

**For Milestone 9 (alternative provider):**

- Rows 22, 24, 25, 26 of §4 are all ORT Web-specific. When TVM/AOT lands
  the semantic component shouldn't touch any of them. If Milestone 9
  requires *any* changes above Seam B, the seam design has failed
  (architecture.md Part I §11 makes this the acceptance test).

**Deferred beyond the current work:**

- Multi-take reuse of encoder outputs. The current pipeline treats every
  take as fresh — but for a UI that re-synthesizes on seed change while
  the text is fixed, the encoder output could be cached. Not worth
  designing around yet.
- Voice / speaker selection. Inflect v2 is single-speaker; no live
  question. Later semantic components (e.g. any multi-speaker model)
  will force this into `synthesis-options` (Seam A).
