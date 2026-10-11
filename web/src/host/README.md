# web/src/host — JavaScript host imports for the Inflect component

These are the browser-side implementations of the two WIT imports the
Inflect Wasm component pulls in (see `wit/world.wit`):

| WIT interface                     | Module            | Purpose                                              |
| --------------------------------- | ----------------- | ---------------------------------------------------- |
| `tegmentum:inflect/phonemizer`    | `phonemizer.js`   | Text → IPA phonemes via the `phonemizer` npm package |
| `tegmentum:ai/inference`          | `inference.js`    | ONNX inference via `onnxruntime-web`                 |

The Wasm component itself has no direct browser dependency — it just
declares that it needs somebody to satisfy these two imports. Agent A's
Vite shell transpiles the component with jco and wires the imports to
the modules in this directory.

## Reference implementations

Both modules are line-by-line ports of Rust code in this repo, plus the
JavaScript worker from the original Inflect frontend. See the module
headers for exact file/line pointers.

- `inference.js` mirrors `crates/inflect-component-host/src/host/onnx.rs`
  (session caching, tensor conversion, named-input handling) with the
  ORT web-specific bits — WebGPU vs WASM entry-point selection, OPFS
  cache, load-side serialization — borrowed from
  `/Users/zacharywhitley/git/inflect-tts/frontend/src/inflect.worker.js`.
- `phonemizer.js` mirrors
  `crates/inflect-component-host/scripts/phonemize.js` (the Node CLI
  subprocess used by the Rust host) but calls the `phonemizer` npm
  package in-process instead of `piper-phonemize` via subprocess. The
  clause-punctuation reinsertion logic is ported from
  `/Users/zacharywhitley/git/inflect-tts/frontend/src/inflect.text.js`.

## Exports (Agent A's merge surface)

```js
// phonemizer.js
export async function phonemize(text: string): Promise<string>;
export default { phonemize };
```

```js
// inference.js
export async function load(name: string): Promise<LoadedModel>;
export async function invoke(
  model: LoadedModel,
  graph: string,
  inputs: Array<{ name: string; value: { shape: number[]; data: { tag: string; val: any } } }>,
): Promise<Array<{ name: string; value: { shape: number[]; data: { tag: string; val: any } } }>>;
export class LoadedModel { graphs(): string[]; inputNames(g): string[]; metadata(k): Uint8Array | undefined }
export default { load, invoke };
```

On error both `phonemize()` and `load()`/`invoke()` reject with an
`Error` whose `.tag` / `.val` / `.payload` mirror the WIT variant so jco
can encode them into the corresponding `result<..., ...>::err(...)`
case.

## Which onnxruntime-web entry point runs when

Decision at load time:

| Condition                                                          | Entry point              |
| ------------------------------------------------------------------ | ------------------------ |
| iOS/iPadOS Safari, no `?force-webgpu=1`                            | `onnxruntime-web/wasm`   |
| No `navigator.gpu` adapter                                         | `onnxruntime-web/wasm`   |
| WebGPU adapter present, native EP session creation succeeds        | `onnxruntime-web/webgpu` |
| WebGPU adapter present, native EP session creation fails once      | `onnxruntime-web/wasm` (sticky for the rest of the page) |

We deliberately never use plain `onnxruntime-web` (JSEP): the decoder's
flow layers abort with `[WebGPU] Kernel "[Concat] /flow/flows.4/Concat"
failed`. See the header comment in `inference.js` for the full note.

## Tensor variants wired

Only `float32` and `int64` are wired end-to-end. That covers Inflect's
entire input/output surface (encoder tokens/lengths i64; length_scale,
noise_scale_w, z_p, y_mask f32; encoder/decoder outputs all f32). The
other four WIT variants (`float16`, `int32`, `uint8`, `int8`) return
the WIT `inference-error::unsupported(...)` — same policy as the
Milestone 5 Rust host in `host/onnx.rs`. Add here in lockstep with
the Rust host if a future graph needs them.

## Running the smoke tests

```
cd web/src/host
npm install     # phonemizer + onnxruntime-web
node --test *.test.mjs
```

Model-dependent tests skip gracefully if
`web/public/models/inflect-nano/{encoder,decoder}.onnx,config.json` are
not present — Agent A's asset pipeline populates that directory. To
exercise the model path manually, drop the same three files that the
Rust CLI driver reads (`docs/milestone-5-completion.md`) under that
path and re-run.

## What this directory intentionally does not do

- No Vite shell, UI, `<audio>` playback, or asset pipeline. That's
  Agent A's half of Milestone 6.
- No jco transpilation. Agent A runs jco on
  `crates/inflect-component/target/.../inflect.wasm` and imports these
  modules from the generated shim.
- No text normalization or `cleanedTextToSequence` — that lives inside
  the Wasm component (`crates/inflect-component`) and is not a host
  concern.
