# cognition web demo

> **Note (2026-08):** the browser stack is being migrated onto the wasmos
> framework (`@tegmentum/wasmos-browser`). The adopt-mode panels
> (`SpeechAdoptPanel`, `OpencvPanel`, and the Embed adopt panels) boot
> through `bootRuntimeGuestFromUrl(...)` and do not use jco. The old
> jco-transpiled panels described below (Speech / Embed / Embed-e5) and
> their `@bytecodealliance/jco` + `@bytecodealliance/preview2-shim`
> dependencies are being retired in parallel — the deps have already been
> dropped from `package.json` and the Vite jco aliases have been
> commented out. Sections below that describe the jco pipeline
> (`build:component*`, `src/host/*`, JSPI requirements) will be trimmed
> once the panel-side removal lands.

Browser demo shell for the cognition Wasm components. Two panels behind
a tab bar:

- **Speech (Inflect TTS)** — Milestone 6. Text → audio via the
  `inflect_component.wasm` component and `tegmentum:ai/speech`.
- **Embed (nomic-embed-text-v1.5)** — Milestone 11. Text → 768-dim
  float32 vector via the `embed_component.wasm` component and
  `tegmentum:ai/embed`.

A third experimental Speech surface, **adopt-mode**
(`src/adopt/`), lives alongside the jco Speech path. It drives the
same composed Inflect component through the wasm-cm layer-1 CM
interpreter (`wasmcm_runtime_guest.wasm`) instead of jco, and is the
target of the top-level README's execution path #8. It boots
end-to-end and is currently blocked at an upstream wasm-cm
memory-mode `borrow<T>` canon-lift wall — see
`test/runtime.test.mjs` for the shape and how to run it once the wall
clears.

Both UIs are deliberately boring — a text box, a button, a result.
All AI-shaped work (tokenization, phonemization, tensor construction,
ORT calls) happens inside the Wasm components, imported into the page
by jco. The only "AI glue" JavaScript left in the browser is
`src/wav.js` (WAV header for the audio panel) and the small
cosine-similarity helper in `EmbedPanel.jsx`.

## Prerequisites

- Node 20+ and npm.
- A sibling checkout of [`inflect-tts`][inflect-tts] with model artifacts at
  `inference-nodejs/models/nano/`. Override the location with
  `INFLECT_TTS_ROOT` if it lives somewhere else.
- To rebuild the Wasm component: `cargo-component` and the `wasm32-wasip2`
  target (see the repo-root `README.md`).

[inflect-tts]: https://github.com/geronimi73/inflect-tts

## First-time setup

```
cd web
npm ci
npm run models:copy                # Inflect: populates public/models/inflect-nano/
npm run build:component            # builds BOTH components (see below)
```

Or build one side at a time:

```
npm run build:component:inflect    # inflect_component.wasm -> src/inflect/
npm run build:component:embed      # embed_component.wasm + tokenizer_component.wasm
                                   # -> src/embed/
```

`models:copy` writes ~15 MB of ONNX and a small config JSON into
`public/models/inflect-nano/`. Those files stay out of git (see
`.gitignore`).

`build:component:inflect` runs `cargo component build --release -p
inflect-component` and then `jco transpile` on the produced Wasm. The
output lands in `src/inflect/` (also gitignored — treat it like
generated bindings).

`build:component:embed` is analogous, but with an extra `wac plug`
step: the sibling `tokenizer_component.wasm` (from
`~/git/tokenizers-wasm/`, mirrors `scripts/compose.sh`'s default) gets
plugged into `embed_component.wasm` so the browser's jco transpile
only has to satisfy `tegmentum:ai/inference`. Set
`TOKENIZERS_WASM_REPO=/path/to/tokenizers-wasm` if the sibling repo
lives elsewhere. Output lands in `src/embed/` (gitignored). The
reference-embedding fixture from
`crates/embed-component/tests/fixtures/reference_embedding.json` is
copied alongside as `src/embed/reference_embedding.json`; the embed
panel uses it to show a cosine-similarity readout when the user embeds
the fixture text ("The quick brown fox jumps over the lazy dog." with
task `document`).

## Dev / build

```
npm run dev        # Vite dev server on http://localhost:5173
npm run build      # production build into dist/
npm run preview    # serve the production build locally
npm test           # runs the node:test suite under test/ (currently
                   # web/test/runtime.test.mjs — the adopt-mode Speech
                   # regression test; auto-skips when the sibling
                   # inflect-tts model bundle or the composed adopt
                   # wasm blobs aren't present).
```

The dev server does **not** need cross-origin isolation
(COOP/COEP): `onnxruntime-web` runs single-threaded in this configuration,
so `SharedArrayBuffer` is not required. If you later want threaded ORT,
add the headers via a Vite plugin.

## How the pieces fit

```
UI (App.jsx tab shell)
  ├── SpeechPanel.jsx
  │     → src/speech.js         (thin wrapper around the transpiled inflect component)
  │     → src/inflect/          (jco transpile output — `speech.synthesize()`)
  │         → src/host/phonemizer.js   (bare-specifier import, aliased by Vite)
  │         → src/host/inference.js    (bare-specifier import, aliased by Vite)
  │         → @bytecodealliance/preview2-shim/*   (WASI, browser-shimmed by jco)
  └── EmbedPanel.jsx
        → src/embed.js          (thin wrapper around the transpiled embed component)
        → src/embed/            (jco transpile output — `embed.embed()`)
            → src/host/inference.js    (same aliased host as Inflect;
                                        extended in M11 to recognise
                                        'nomic-embed-text-v1.5')
            → hf:tokenizers/tokenizer-interface — NOT satisfied from JS;
              the tokenizer resource is `wac plug`ed into the embed
              component at build time (see
              scripts/build-embed-component.mjs). Rationale in
              src/host/tokenizer.js.
```

The jco transpile emits ES-module imports for the component's non-WASI
imports using bare specifiers matching the WIT names:

```js
import { phonemize } from 'tegmentum:inflect/phonemizer';
import { Model, invoke, load } from 'tegmentum:ai/inference';
```

`vite.config.js` aliases those two specifiers to `src/host/phonemizer.js`
and `src/host/inference.js` respectively — the real host implementations
of the WIT imports.

`build:component` passes `--async-mode jspi` plus `--async-imports` for
the three genuinely async host functions (`phonemizer#phonemize`,
`inference#load`, `inference#invoke`). This is what makes the pipeline
work: the host functions all return Promises (fetch, `session.run(...)`,
etc.), and without JSPI mode jco would call them synchronously and
silently accept the Promise as the "result". See the browser-support
note below.

## Browser support

The demo requires **WebAssembly JSPI** (JavaScript Promise Integration).

- Chrome / Edge **137+** — supported out of the box.
- Firefox — not yet.
- Safari — not yet.

JSPI is what lets the Wasm component await Promises from JavaScript host
imports. `session.run()` in `onnxruntime-web` is async; there is no way
around this without JSPI or a heavy re-architecture (see
`docs/milestone-6-completion.md` for options if wider browser support
becomes necessary).

## Regenerating the component

If you edit the Rust component or the WIT files, rerun:

```
npm run build:component
```

That rebuilds `target/wasm32-wasip1/release/inflect_component.wasm` and
re-transpiles into `src/inflect/`. Restart the Vite dev server after the
rebuild.

## Embed panel: model provisioning

Nomic-embed-text-v1.5's ONNX weights are ~500 MB fp32 — too large to
bundle with the demo. The panel exposes two provisioning paths and
caches whatever it gets in OPFS so subsequent page loads skip the step:

- **Download from HuggingFace.** Fetches two URLs with per-byte
  progress:
  - `https://huggingface.co/nomic-ai/nomic-embed-text-v1.5/resolve/main/onnx/model.onnx` (~500 MB fp32)
  - `https://huggingface.co/nomic-ai/nomic-embed-text-v1.5/resolve/main/tokenizer.json` (~700 KB)
- **Upload local files.** Pick a local `model.onnx` and
  `tokenizer.json` (e.g. from `~/git/cognition-models/nomic-embed-text-v1.5/`,
  the path `crates/embed-component/scripts/fetch_model.sh` writes).
  Useful for iterating without re-downloading.

The int8-quantized ONNX at
`https://huggingface.co/nomic-ai/nomic-embed-text-v1.5/resolve/main/onnx/model_quantized.onnx`
(~130 MB) works too — pass the local file via the upload path. The
cosine similarity against the fp32 reference fixture drops by ~1e-3
with int8.

## Verifying the embed panel

The panel bakes in a reference cosine-similarity check. When the user
embeds:

- text: `The quick brown fox jumps over the lazy dog.`
- task: `document`
- target dim: full (768)

...the panel compares the resulting vector against
`crates/embed-component/tests/fixtures/reference_embedding.json`
(generated by `crates/embed-component/scripts/compute_embed_reference.py`
running the Python `sentence-transformers` pipeline) and displays the
cosine similarity in the result summary. Expected value: ≥ 0.9999.

## Known limitations

- Ships assuming the future Agent-B phonemizer host wraps the `phonemizer`
  npm package, which brings piper-phonemize / espeak-ng into the bundle.
  Milestone 4.6 (bundling espeak-ng inside the component itself) would
  eliminate that dependency — see `docs/milestone-4-plan.md §4.C`.
- Only the Inflect Nano model is wired in `scripts/copy-models.mjs`. Adding
  micro / larger models is a one-line change; leaving it at nano keeps the
  demo download small.
- `src/inflect/` is regenerated on every `build:component`. Do not edit it
  by hand — the WIT under `../wit/` and the crate under
  `../crates/inflect-component/` are the source of truth.
- `src/embed/` is regenerated on every `build:component:embed`. Do not
  edit it by hand — its inputs are `../crates/embed-component/` and the
  sibling `~/git/tokenizers-wasm/crates/tokenizer-component/`.
- The embed panel requires ~500 MB free OPFS quota to cache the model
  bytes. Safari Private Browsing rejects OPFS entirely; the model
  works there without caching but re-downloads on every reload.
- WebGPU is currently disabled for the nomic BERT graph in
  `web/src/host/inference.js::loadNomicNow` (wasm EP only). The BERT
  encoder runs in ~1 s single-threaded on modern hardware; adding
  WebGPU is a one-line change once its kernels stop tripping on the
  fp32 nomic matmul shapes.
