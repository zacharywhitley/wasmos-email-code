import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';
// import { fileURLToPath, URL } from 'node:url';
//
// ^^ node:url import kept commented for the moment: it was only used by the
// jco-alias block below. Uncomment if a future alias needs it.

// jco retirement (2026-08): the browser stack has moved to the wasmos
// framework (`@tegmentum/wasmos-browser` — see `SpeechRuntimePanel`,
// `OpencvPanel`, and the adopt-mode Embed panels). The old jco-transpiled
// panels (SpeechPanel / EmbedPanel / EmbedE5Panel) are being removed in
// parallel by sibling agents; once those land, the aliases below are dead
// weight. They are commented out — not deleted — so a follow-up commit can
// verify no non-jco caller depends on the `tegmentum:inflect/phonemizer` or
// `tegmentum:ai/inference` bare specifiers before final removal, and
// likewise for the `src/host/*.js` alias targets.
//
// The historical justification (kept here for context): the jco-transpiled
// component's default-mode output imported its two non-WASI host imports
// from bare module specifiers matching the WIT names, and Vite's
// resolve.alias redirected those to `src/host/*.js`. Its WASI imports came
// from `@bytecodealliance/preview2-shim/*`, also gone with jco.
export default defineConfig({
  plugins: [react()],
  // resolve: {
  //   alias: {
  //     'tegmentum:inflect/phonemizer': fileURLToPath(
  //       new URL('./src/host/phonemizer.js', import.meta.url),
  //     ),
  //     'tegmentum:ai/inference': fileURLToPath(
  //       new URL('./src/host/inference.js', import.meta.url),
  //     ),
  //   },
  // },
  optimizeDeps: {
    // onnxruntime-web is loaded dynamically by the inference host module and
    // resolves its own wasm assets relative to its module URL. Excluding it
    // from Vite's dep-optimizer keeps that URL resolution intact in dev.
    //
    // @tegmentum/wasmos-browser ships an ESM entry plus a `.wasm` asset
    // subpath (`./runtime-guest.wasm`) — leaving it out of pre-bundling
    // keeps both intact (see the package's README under "Vite").
    exclude: ['onnxruntime-web', '@tegmentum/wasmos-browser'],
    esbuildOptions: { target: 'esnext' },
  },
  build: {
    // The transpiled component's entry uses top-level await; esnext keeps it.
    target: 'esnext',
  },
  worker: {
    format: 'es',
  },
});
