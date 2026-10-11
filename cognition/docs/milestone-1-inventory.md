# Milestone 1 — Inflect TTS Inventory

Scope: docs/architecture.md Part I §18 Milestone 1 — clone and read the
existing browser implementation of Inflect TTS, and document every stage
from user input to browser audio playback.

Upstream: `geronimi73/inflect-tts` @ `aa51b78` (cloned as a sibling to
`cognition/`).

The upstream repo contains four implementations:

| Directory | Language | ONNX? | Purpose |
| --- | --- | --- | --- |
| `inference-py-orig/` | Python | no | Thin wrapper around the author's vendored package. Reference. |
| `inference-py-standalone/` | Python | no | Standalone PyTorch — `text.py`, `model.py`, `run.py`. Reference. |
| `inference-nodejs/` | Node | yes | CLI port to `onnxruntime-node` + `piper-phonemize`. Closest sibling to the browser pipeline. |
| `frontend/` | Browser + React | yes | Vite + `onnxruntime-web` + `phonemizer`. **Target.** |

The `frontend/` directory is the primary subject; `inference-nodejs/` is
consulted where the browser code cross-references it (which it does
frequently, in comments). The Python directories are ignored except for the
model conversion step.

Model provenance:

- Weights: `owensong/Inflect-Micro-v2` and `owensong/Inflect-Nano-v2` on
  Hugging Face — VITS-based TTS by Owen Song, Apache-2.0.
- Micro ≈ 9M params, Nano ≈ 4M params. On-disk (post-ONNX-export): Micro
  ≈ 38 MB, Nano ≈ 16 MB (from the App UI labels).
- Micro is a **larger** model than Nano despite the name — the naming
  reflects the Inflect model family, not size ordering.

---

## 1. Model artifacts

Everything the browser fetches per model:

```
public/models/{micro,nano}/
├── config.json      # VITS hparams (sampling_rate, add_blank, inter_channels, ...)
├── encoder.onnx     # tokens -> m_p_expanded, logs_p_expanded, y_mask
└── decoder.onnx     # z_p, y_mask -> waveform
```

**Why two ONNX graphs, not one.** Between the encoder and decoder, VITS
injects Gaussian noise scaled by the encoder's own outputs
(`z_p = m_p + randn(...) * exp(logs_p) * variation`). The noise tensor
shape depends on the duration predictor's output, which isn't known until
the encoder has run. ONNX's `RandomNormalLike` bakes its seed into the
graph at export time and doesn't accept a per-call seed — so a `--seed`
flag on the JS side would be a no-op if the graph included the noise.

The split lets JS sample the noise itself (mulberry32 + Box-Muller, seeded
from `seed + chunk_index`) after seeing the encoder's actual output shape.
This is exactly how VITS is usually split for ONNX deployment.

**Encoder** (`inference-nodejs/scripts/export_onnx.py:139-153`, opset 17,
`dynamo=False`):

| I/O | Name | Type | Shape |
| --- | --- | --- | --- |
| in | `tokens` | int64 | `[1, T]` (dynamic T) |
| in | `lengths` | int64 | `[1]` |
| in | `length_scale` | float32 | scalar |
| in | `noise_scale_w` | float32 | scalar (SDP only) |
| out | `m_p_expanded` | float32 | `[1, C, T']` (dynamic T') |
| out | `logs_p_expanded` | float32 | `[1, C, T']` |
| out | `y_mask` | float32 | `[1, 1, T']` |

`noise_scale_w` is only present when the model uses the Stochastic Duration
Predictor (SDP). Callers check `encoderSession.inputNames.includes('noise_scale_w')`
before feeding it. Value: `0.8`.

**Decoder** (`export_onnx.py:163-176`):

| I/O | Name | Type | Shape |
| --- | --- | --- | --- |
| in | `z_p` | float32 | `[1, inter_channels, T']` |
| in | `y_mask` | float32 | `[1, 1, T']` |
| out | `waveform` | float32 | `[1, 1, sample_count]` |

The decoder wrapper (`export_onnx.py:91-103`) hard-caps decoding at
`max_len = 4000` frames via `(z * y_mask)[:, :, :self.max_len]`. Anything
longer than that is silently truncated inside the graph.

**Build-time pipeline** (Dockerfile stage 1):

```
huggingface_hub download .pth + config.json
        ↓
inference-py-standalone/model.py: SynthesizerTrn
        ↓
remove_weight_norm() (on decoder + every flow.enc)
        ↓
export_onnx.py: split into Encoder / Decoder wrappers
        ↓
torch.onnx.export(..., opset=17, dynamo=False)
        ↓
encoder.onnx + decoder.onnx + config.json
```

This entire stage runs natively at build time and is discarded — nothing
from it ships in the deployed container. This is the boundary
`architecture.md` Part II §3 calls out as "everything above can be
heavyweight."

---

## 2. ONNX Runtime configuration

Runtime: `onnxruntime-web` ^1.27.0.

The frontend chooses **which build of onnxruntime-web** to import at runtime,
not just an execution provider:

```js
// inflect.worker.js:45-50
ort = device === 'webgpu'
    ? await import('onnxruntime-web/webgpu')
    : await import('onnxruntime-web/wasm');
```

The comment at `inflect.worker.js:13-24` explains why the entry point
matters: `onnxruntime-web` ships several builds, and the JSEP WebGPU build
(the default `onnxruntime-web` import) cannot run the decoder — its flow
layers abort with `[WebGPU] Kernel "[Concat] /flow/flows.4/Concat" failed`.
The `/webgpu` subpath imports ORT's *native* WebGPU EP (built to Wasm),
which is what the `onnxruntime-node` WebGPU EP also uses. The `/wasm`
subpath skips the asyncify-instrumented WebGPU runtime entirely.

Sessions:

```js
// inflect.worker.js:52-57
new ort.InferenceSession.create(buffer, { executionProviders: [device] });
```

No other session options are set — no graph optimization level, no execution
mode, no intra/inter-op thread configuration, no free-dimension overrides,
no external-data flags. All defaults.

Assets: no `ort.env.wasm.wasmPaths` override. `onnxruntime-web` resolves
its own `.wasm`/`.mjs` files relative to the module URL
(`new URL(..., import.meta.url)`), which Vite handles natively both in dev
and in the emitted build. Vite config `optimizeDeps.exclude: ['onnxruntime-web']`
+ `build.target: 'esnext'` — leaving ORT unbundled is deliberate so its
asset URLs resolve correctly.

---

## 3. Execution providers

Two, selected in this order:

1. **`webgpu`** — ORT's native WebGPU EP (via `onnxruntime-web/webgpu`).
2. **`wasm`** — CPU-only Wasm (via `onnxruntime-web/wasm`).

Selection logic (`inflect.worker.js:80-115`):

```
if forceWebGpu OR NOT iOS:                   # iOS opted out by default
    if navigator.gpu AND requestAdapter():   # feature detect
        try webgpu
        on failure: fall back to wasm, remember rejection
else:
    wasm
```

Notable constraints baked into the browser code:

- **iOS is denied WebGPU by default.** Comment at
  `inflect.worker.js:94-98`: "iOS WebKit's native WebGPU path can terminate
  the WebContent process after repeated inference." Overridable via
  `?force-webgpu=1`.
- **Concurrent session creation is serialized.** Comment at
  `inflect.worker.js:68-71`: the native WebGPU EP rejects overlapping
  session creation with "another WebGPU EP inference session is being
  created." React StrictMode's double-invoked mount effect + rapid model
  switches would trigger this; the code queues loads through a single
  `_loading` promise chain.
- **WebGPU rejection is sticky.** Once a session fails on WebGPU and falls
  back to Wasm, subsequent model switches skip WebGPU without retrying
  (`_webgpuRejected = true`).

Model switches always dispose (`session.release()`) the current sessions
before loading new ones.

---

## 4. Preprocessing (before phonemization)

Two stages, both in JS:

**a. Whitespace normalization** — `synthesize()` at `inflect.worker.js:167`:
`rawText.split(/\s+/).filter(Boolean).join(' ')`. Rejects empty input.

**b. Text chunking** — `splitText()` at `inflect.utils.js:36-55`, limit 280
chars per chunk. Splits on sentence boundaries (`.!?;:`), then splits
oversize sentences on commas / semicolons / colons (preferring a break past
the midpoint), then on the nearest space, then hard-cuts at the limit. Each
chunk becomes an independent encoder/decoder invocation.

---

## 5. Tokenization / phonemization

Three sub-stages, all in `inflect.text.js`.

**a. `normalizeText()`** — a ~120-line regex pipeline handling:

- Punctuation translation (curly quotes → straight, em-dash → `, `,
  parens/brackets/braces → `, `, ellipsis → `...`).
- Word overrides table (`Qwen3`, `PyTorch`, `SQLite`, `USB-C`, `RTX 3060`
  through `RTX 5090`, ...) — verbatim substitutions.
- Abbreviations (`Dr.`, `Mr.`, `Mrs.`, `Ms.`, `Prof.`, `St.`, `vs.`,
  `etc.`, `e.g.`, `i.e.`).
- Multi-letter acronyms with dots (`U.S.A.` → `U S A`).
- Identifiers (`apt 4B` → `apartment four B`).
- Money (`$1,234.56` → `one thousand ... dollars ...`).
- US dates (`1/2/2026`), clock times (`3:05 PM`, `10:00`, bare `3 PM`).
- Phone-shaped (`555-1234`), dotted versions (`1.2.3`), decimals (`3.14`),
  ordinals (`21st`), cardinals.
- Uppercase acronyms 2+ letters (`NASA` → `N A S A`).
- Final punctuation normalization: collapse repeated commas, drop commas
  before terminal punctuation, ensure space after punctuation.

Numbers → words via `n2words` package (`toCardinal`, `toOrdinal`, en-US).
This is a **verbatim port** of the upstream Python `normalize_text` from
`inflect_nano_v2_frontend.py`.

**b. `textToPhonemes()`** — espeak-ng via the `phonemizer` npm package
(v1.2.1). Two consequences of the package choice:

- `phonemizer` is used **only in the browser**. The Node CLI uses
  `piper-phonemize` instead. Comment at `inflect.text.js:1-8` explains:
  `piper-phonemize`'s Node WASM binding loads `espeak-ng-data` from the
  filesystem, which isn't usable in a browser worker.
- `phonemizer` **strips clause-pause punctuation** (`,.;:!?`) and returns
  one segment per clause. The model treats these as trained tokens (they
  cue pauses/decay), so `reinsertClausePunctuation()` at
  `inflect.text.js:260-271` walks the original normalized text, finds the
  clause marks, and reinserts them at segment boundaries — matching
  piper/espeak-ng behavior of collapsing repeated runs (`...` → `.`).
- A Safari <18.4 polyfill for `ReadableStream[Symbol.asyncIterator]`
  (`inflect.polyfills.js`) is required before `phonemizer` is even
  imported, because its module body inflates an embedded gzipped
  espeak-ng-data blob using `for await ... blob.stream().pipeThrough(...)`.

**c. `PHONEME_OVERRIDES`** — hand-patched IPA replacements (Saskatchewan,
fluorescent) applied post-phonemization.

**d. `cleanedTextToSequence()`** — deterministic per-char lookup against
a static symbol table:

```js
const PAD = '_';
const PUNCTUATION = ';:,.!?¡¿—…"«»“” ';
const LETTERS = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz';
const LETTERS_IPA = 'ɑɐɒæɓʙβ ... ᵻ';   // ~120 IPA symbols
const symbols = [PAD, ...PUNCTUATION, ...LETTERS, ...LETTERS_IPA];
```

Unknown symbols throw. The table is a verbatim mirror of the Python
`text.symbols` shipped in the checkpoint.

**e. `add_blank` interspersal** — if `config.data.add_blank` is truthy, the
sequence is expanded so index `2i+1 = seq[i]` and all even positions are
`0` (PAD): `[a, b, c]` → `[0, a, 0, b, 0, c, 0]`. Done in
`inflect.worker.js:122-128`.

---

## 6. Tensor construction

All four encoder inputs are built directly from typed arrays; no shared
helper. `inflect.worker.js:136-144`:

| Input | Wrapper | Shape | Notes |
| --- | --- | --- | --- |
| `tokens` | `BigInt64Array.from(sequence.map(BigInt))` | `[1, N]` | Every int64 tensor requires the JS `BigInt` roundtrip. |
| `lengths` | `BigInt64Array.from([BigInt(N)])` | `[1]` | |
| `length_scale` | `Float32Array.from([1.0 / speed])` | `[]` scalar | |
| `noise_scale_w` | `Float32Array.from([0.8])` | `[]` scalar | Conditional on `inputNames`. |

Between encoder and decoder, JS constructs `z_p` in a tight loop
(`inflect.worker.js:153-160`):

```js
const noise = randnFloat32Array(seed >>> 0, interChannels * frameCount);
const zP = new Float32Array(interChannels * frameCount);
const mData = mExpanded.data;         // ORT tensor .data is a typed array
const logsData = logsExpanded.data;
for (let i = 0; i < zP.length; i++) {
  zP[i] = mData[i] + noise[i] * Math.exp(logsData[i]) * variation;
}
new ort.Tensor('float32', zP, [1, interChannels, frameCount]);
```

The noise RNG (`randnFloat32Array` at `inflect.utils.js:20-32`) is
`mulberry32` + Box-Muller, "bit-for-bit identical to run.js so `--seed`
reproduces the same take" — note the comment carefully: the JS-side RNG is
identical between the browser and Node CLI, but **not** bit-exact against
the Python version (different algorithm entirely).

`y_mask` is passed through untouched from the encoder output. All tensor
data crosses the ORT boundary as typed arrays; no manual serialization.

---

## 7. Model invocation

Two `session.run()` calls per chunk (`inflect.worker.js:145, 162`):

```js
const encoderOut = await _encoderSession.run(encoderFeeds);
// ... build z_p from encoderOut.m_p_expanded / .logs_p_expanded ...
const decoderOut = await _decoderSession.run({ z_p: zPTensor, y_mask: yMask });
```

Return shape from encoder: object keyed by `output_names` (`m_p_expanded`,
`logs_p_expanded`, `y_mask`), each an `ort.Tensor` with `.data` and
`.dims`. Frame count is read as `encoderOut.m_p_expanded.dims[2]`.

Decoder returns `{ waveform: ort.Tensor }` — the `.data` field is a
`Float32Array`, copied via `Float32Array.from(decoderOut.waveform.data)`
to detach it from any ORT-owned buffer before the next call. The `[1, 1,
sample_count]` shape is flattened by that copy.

Chunking: `synthesize()` calls `_synthesizeChunk` per chunk with
`seed: seed + index` so every chunk is reproducible independently but the
whole take is reproducible from a single starting seed.

---

## 8. Postprocessing

Per chunk, then across chunks. `inflect.worker.js:166-193`:

**Per chunk:**
- `edgeFade(waveform, sampleRate, 5.0ms)` — linear ramp at start and end,
  5 ms default. Hides the click when adjacent chunks are concatenated
  (`inflect.utils.js:64-74`).

**Between chunks:** a silent gap sized by the previous chunk's ending
punctuation (`boundaryPauseSeconds`, `inflect.utils.js:57-62`):

| Ending | Pause (s) |
| --- | --- |
| `?` | 0.28 |
| `!` | 0.24 |
| `.` | 0.22 |
| `;` | 0.16 |
| `:` | 0.13 |
| `,` | 0.09 |
| (other) | 0.08 |

The gap is a `new Float32Array(round(sampleRate * pause))` filled with
zeros, inserted before the next chunk's waveform.

**Concatenation:** pre-sum `pieces.reduce(...length)`, allocate one
`Float32Array`, `waveform.set(piece, offset)` in order. Standard.

**Final clamp:** `waveform[i] > 1 ? 1 : waveform[i] < -1 ? -1 : ...` — hard
clip. No dithering, no soft knee.

---

## 9. Waveform generation → WAV encoding

`encodeWavPcm16(waveform, sampleRate)` at `inflect.utils.js:78-108`:

- Fixed 44-byte RIFF/WAVE/PCM header.
- Mono, 16-bit signed PCM, sample rate from config
  (`config.data.sampling_rate`).
- Sample conversion: `Math.max(-1, min(1, x))`, then `x < 0` uses `32768`
  scale (asymmetric — matches the Node `Buffer.writeInt16LE` version).
- Returns an `ArrayBuffer`, ready to hand to `Blob` / `URL.createObjectURL`.

---

## 10. Browser playback

Two files. `inflect.js:52-54` wraps the ArrayBuffer:

```js
const buffer = await sendJob('tts', { text, speed, variation, seed });
return new Blob([buffer], { type: 'audio/wav' });
```

`App.jsx:99-141`:

```js
const audioBlob = await tts(text, { speed, variation, seed });
setAudioUrl(URL.createObjectURL(audioBlob));      // -> useEffect below

// In the effect, on the single reused <audio ref={audioRef}> element:
audio.src = audioUrl;
audio.load();
audio.play().catch(() => { /* blocked - user can hit play */ });

// Cleanup on the next take:
return () => {
  audio.pause();
  audio.removeAttribute("src");
  audio.load();
  URL.revokeObjectURL(audioUrl);
};
```

A **single** `<audio>` element is reused across the session — comment at
`App.jsx:120-124`: "iOS keeps a media resource (and the blob behind it)
alive per element." Detaching the source before revoking the URL is what
lets the previous take go.

`audio.play()` is explicit (not the `autoPlay` attribute) — more reliable
on mobile.

---

## 11. All JavaScript dependencies

### Runtime (in the AI pipeline — everything below matters for cognition)

| Package | Version | Where it's used | Category (per architecture.md Part I §10) |
| --- | --- | --- | --- |
| `onnxruntime-web` | ^1.27.0 | Session load, `run()`, tensor construction | **Inference provider** |
| `phonemizer` | ^1.2.1 | Grapheme → IPA phoneme string | **AI/TTS implementation** (espeak-ng WASM) |
| `n2words` | ^5.1.2 | Cardinal/ordinal number → words | **AI/TTS implementation** |

`phonemizer` is a chunky dependency — it embeds gzipped espeak-ng-data and
runs its own inflation at module load. It's the AI-glue equivalent of a
tokenizer: input-domain-specific, model-adjacent, and (per §10) exactly the
kind of thing that should move behind the component boundary.

### Runtime (UI only — not part of the AI pipeline)

React 19, react-dom, radix-ui, lucide-react, class-variance-authority,
clsx, tailwind-merge, tailwindcss-animate, tw-animate-css.

### Build-time

Vite 7, `@vitejs/plugin-react`, TypeScript 5.7, `@tailwindcss/postcss`,
Tailwind 4, `@types/*`.

### Transitive-but-critical

`phonemizer` embeds gzip-compressed espeak-ng-data. Decompressed at
module-load time via `DecompressionStream('gzip')` on
`blob.stream().pipeThrough(...)`. Safari <18.4 needs a
`ReadableStream[Symbol.asyncIterator]` polyfill installed **before**
`phonemizer` is imported (see `inflect.polyfills.js`).

---

## 12. Threading and worker layout

The browser side runs everything except the UI in a single dedicated
Worker (`inflect.worker.js`, ESM module worker).

Message protocol (`inflect.js`):

- Main → worker: `{ id, type: 'loadModel' | 'tts', payload: {...} }`.
- Worker → main: `{ id, result }` or `{ id, error }`; unsolicited
  `{ type: 'progress', payload: 0..1 }` during download.
- Result buffer is transferred (`postMessage(msg, [result])`), not
  copied — the WAV ArrayBuffer moves ownership to the main thread.

No SharedArrayBuffer, no worker pool, no multi-worker parallelism.
`onnxruntime-web` runs single-threaded in the worker because neither COOP
nor COEP headers are set in `docker/nginx.conf` — cross-origin isolation
would be required to enable SAB and threaded Wasm.

---

## 13. Model download and caching

`downloadAllWithProgress` (`inflect.utils.js:178-195`) fetches `encoder.onnx`
and `decoder.onnx` in parallel, aggregating byte-progress into a single
`onProgress(loaded, total)` callback.

Each fetch (`downloadWithProgress`, `inflect.utils.js:126-174`) is
OPFS-cached:

- Cache key: URL with leading slashes stripped and non-alphanumerics
  replaced with `_`.
- Reads: `getFileHandle(key, { create: false })` → `getFile()` →
  `arrayBuffer()`.
- Writes: try `createWritable()` first, fall back to
  `createSyncAccessHandle()` for older browsers.
- Safari Private Browsing rejects `navigator.storage.getDirectory()`
  outright — treated as "cache disabled, re-fetch every time," not fatal.

---

## 14. Stage classification (input to Milestone 2)

Architecture.md Part I §18 Milestone 2 asks for every stage to be
classified as `browser` / `semantic component` / `inference provider` /
`generic WasmOS service`. First-pass classification, to be revised as the
WIT design lands:

| Stage | Current location | Target |
| --- | --- | --- |
| Text input UI | `App.jsx` | **browser** — stays |
| `normalizeText()` (regex pipeline) | `inflect.text.js` | **semantic component** |
| Word overrides / abbreviations / letter names | `inflect.text.js` | **semantic component** |
| `n2words` (numbers → words) | npm dep | **semantic component** (bundle equivalent) |
| `phonemize()` (espeak-ng WASM) | `phonemizer` npm dep | **semantic component** (bundle espeak-ng, or expose as a service) |
| `PHONEME_OVERRIDES` | `inflect.text.js` | **semantic component** |
| `reinsertClausePunctuation()` | `inflect.text.js` | **semantic component** — bug-hide for the `phonemizer` package; may disappear if piper-phonemize is used instead |
| `cleanedTextToSequence()` (symbol table) | `inflect.text.js` | **semantic component** |
| `add_blank` interspersal | `inflect.worker.js` | **semantic component** |
| `splitText()` | `inflect.utils.js` | **semantic component** |
| Tensor construction (int64/f32 wrapping) | `inflect.worker.js` | **semantic component** (crosses inference-provider WIT) |
| Encoder ONNX invocation | `inflect.worker.js` | **inference provider** (currently ORT Web) |
| `randnFloat32Array` (seeded Gaussian) | `inflect.utils.js` | **semantic component** — the reason the graph is split |
| `z_p` construction loop | `inflect.worker.js` | **semantic component** |
| Decoder ONNX invocation | `inflect.worker.js` | **inference provider** |
| `edgeFade()` | `inflect.utils.js` | **semantic component** |
| `boundaryPauseSeconds()` gap | `inflect.utils.js` / `worker.js` | **semantic component** |
| Waveform concatenation + clamp | `inflect.worker.js` | **semantic component** |
| `encodeWavPcm16()` | `inflect.utils.js` | **semantic component** |
| Model download + OPFS cache | `inflect.utils.js` | **generic WasmOS service** — this is exactly what "artifact distribution" (§16) covers |
| `Blob` + `URL.createObjectURL` + `<audio>` playback | `App.jsx` | **browser** — stays |
| Runtime import selection (`/webgpu` vs `/wasm`) | `inflect.worker.js` | **inference provider** internal |
| WebGPU adapter feature detect | `inflect.worker.js` | **FeatureCreature** (per Part I §3) |
| iOS-blocklist / concurrency serialization / fallback | `inflect.worker.js` | **inference provider** — provider-specific workarounds |

Everything except the top and bottom rows becomes candidate content for
`inflect.component.wasm`.

---

## 15. Open questions surfaced by the inventory

Not blockers — things the inventory made concrete. They belong in the WIT
design and the Milestone 4 build plan.

- **Phonemizer packaging.** The frontend uses `phonemizer` (JS package,
  self-contained WASM) rather than `piper-phonemize` (Node binding,
  filesystem-backed). Whichever the semantic component adopts, it also
  inherits `reinsertClausePunctuation` or drops it. Compiling
  espeak-ng-plus-data into the component itself is the cleanest answer per
  architecture.md Part I §21 (encapsulation), but adds several MB to the
  artifact.
- **int64 tensor ergonomics.** Feeding `tokens` and `lengths` requires the
  JS `BigInt` roundtrip. The `tegmentum:ai/inference` WIT currently uses
  `list<u8>` for tensor data (see `wit/inference.wit`), which avoids this
  problem at the ABI but has its own cost (Part II §25). Real
  benchmark needed before freezing.
- **`randnFloat32Array` reproducibility.** The Node CLI and browser share
  the exact JS RNG (comment at `inflect.utils.js:6-8`), but neither
  matches the Python side. Whichever RNG the component uses becomes the
  new reference. Worth documenting explicitly in the semantic component's
  behavior contract.
- **Decoder `max_len = 4000`.** Silent truncation inside the graph. The
  semantic component may want to detect and error, chunk more
  aggressively, or expose this as a hard limit surfaced via `speech-error`.
- **Model variants and selection.** Two models (Micro 9M, Nano 4M) are
  currently a UI dropdown. Architecture.md Part II §12 wants
  capability-driven variant selection instead — WasmOS picks the
  variant, not the app. Model config (`inter_channels`, `sampling_rate`,
  `add_blank`) is read at load time; the component needs an equivalent
  self-description.
- **Progress callback shape.** The current worker emits
  `{ type: 'progress', payload: 0..1 }`. The WIT `synthesize()` is
  currently `text -> audio` with no progress channel; a real
  implementation of even a moderate-length take will want one (or wants
  streaming output entirely — Part I §7 flags this).

---

## 16. What Milestone 1 does *not* cover

- **Running the frontend and capturing a numerical baseline.** Tracked
  separately (Task 5). Requires `npm ci` + `npm run dev` + browser and
  isn't blocking the pipeline decomposition or WIT work.
- **The `.pth` → `.onnx` step in detail.** `export_onnx.py` is
  understood at the interface level (its inputs/outputs match the ONNX
  models the browser loads); its internals are only relevant if we want to
  re-export against a different opset or emit a single-graph variant.
- **Reading `inference-py-standalone/model.py`.** The full VITS
  implementation. Not needed for the browser inventory — the ONNX graphs
  are the boundary the component targets. Relevant later if we want to
  compile the model through TVM (architecture.md Part II §17) rather than
  ONNX-export it.
