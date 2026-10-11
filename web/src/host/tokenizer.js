// Placeholder for a browser-side JS implementation of
// `hf:tokenizers/tokenizer-interface`.
//
// The M11 web demo does NOT satisfy this WIT import from JavaScript.
// The task brief laid out two options:
//
//   (a) build a JS-side impl mirroring the shape of
//       `web/src/host/phonemizer.js` — e.g. using
//       `@xenova/transformers` or the `tokenizers` npm bindings — and
//       expose it as an ES module the jco transpile pulls in;
//
//   (b) build the sibling `tokenizer_component.wasm` (source in
//       `~/git/tokenizers-wasm/`) and `wac plug` it into
//       `embed_component.wasm` before jco transpile, so the resource
//       lives inside the composed wasm and never crosses the JS
//       boundary.
//
// (b) won:
//
//   1. Numerical parity. The tokenizer component IS the same
//      `tokenizers` Rust crate the native embed-wasmos-host uses,
//      compiled to wasm32-wasip1. Cross-backend cosine-similarity to
//      the Python `sentence-transformers` fixture stays inside the
//      tolerance the M11 e2e test asserts (≥ 0.9999).
//
//   2. Less JS glue. `hf:tokenizers/tokenizer-interface` is a
//      resource-shaped WIT with ~20 methods (from-json, encode,
//      encode-batch, decode, get-vocab, add-tokens, set-padding, ...
//      see `wit/deps/hf-tokenizers/tokenizer.wit`). A JS shim would
//      need to translate each into the equivalent
//      `@xenova/transformers` call and keep the resource-table state
//      in sync. The wac plug approach delivers all of that for the
//      cost of one build step.
//
//   3. Reuse of the composition recipe. `scripts/compose.sh` already
//      plugs the tokenizer component into the native
//      `embed.composed.wasm`. The web build reuses the same input
//      artifacts (`~/git/tokenizers-wasm/target/.../tokenizer_component.wasm`);
//      only the second plug (inference-provider-ort) is skipped so the
//      browser can satisfy `tegmentum:ai/inference` from JS with
//      onnxruntime-web.
//
// See `web/scripts/build-embed-component.mjs` for the recipe. If a
// future contributor decides (a) makes more sense (say, to shave
// ~3 MB off the transpile size), point that impl at this file and
// wire it into `web/vite.config.js` alongside `phonemizer.js` and
// `inference.js`.

throw new Error(
  'web/src/host/tokenizer.js is a documentation-only stub. The M11 web demo '
    + 'plugs tokenizer_component.wasm into embed_component.wasm via `wac plug` '
    + 'before jco transpile, so hf:tokenizers/tokenizer-interface never crosses '
    + 'the JS boundary. See the file header for the rationale.',
);
