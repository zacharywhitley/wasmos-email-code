// @tegmentum/wasmos-browser-canvas — JS implementation of
// browser:canvas@0.1.0 (the WIT at wit/deps/browser-canvas).
//
// Two backends + a Node-globals shim:
//   * `./browser` — forwards to real DOM (a browser tab, or Node
//     with a full DOM polyfill already installed).
//   * `./node`    — in-memory pixel-buffer emulator; no real 2D
//     rendering, but sufficient for wasm components that just want
//     the WIT contract to succeed.
//   * `./node-globals` — installs `globalThis.document` /
//     `HTMLCanvasElement` / `ImageData` shims for Emscripten wasm
//     modules that assume browser DOM globals at load time. NOT
//     tied to the WIT — this is a separate escape hatch for
//     browser-first JS libraries running in Node.
//
// Auto-detects at import time and re-exports the appropriate
// backend's `createImpls` under a single `createImpls` name.
//
// # Usage — wasm component consuming browser:canvas
//
//   import { createImpls } from '@tegmentum/wasmos-browser-canvas';
//   import { createImportBag } from '@tegmentum/wasmos-browser-canvas/generated';
//
//   const impls = createImpls();
//   const bag = createImportBag(impls, {
//     memory: () => instance.exports.memory,
//     realloc: (o, os, a, s) => instance.exports.cabi_realloc(o, os, a, s),
//   });
//   const instance = (await WebAssembly.instantiate(module, {...bag})).instance;
//
// # Usage — Emscripten wasm module needing globalThis.document
//
//   import { installBrowserDomShim } from '@tegmentum/wasmos-browser-canvas/node-globals';
//   installBrowserDomShim();
//   // Now safe to load MediaPipe / other Emscripten wasm.
//   await import('@mediapipe/tasks-vision');

import type { Impls } from './generated/browser-canvas.impl.d.ts';

/**
 * True if this process has real DOM available. Checks for
 * `globalThis.document` and its `createElement` method — the
 * minimum surface both the browser backend and the node-globals
 * shim expose. A JSDOM-provided document also passes.
 */
export function hasBrowserDom(): boolean {
  const g = globalThis as unknown as { document?: { createElement?: unknown } };
  return typeof g.document !== 'undefined' && typeof g.document?.createElement === 'function';
}

/**
 * Build the WIT impl object using whichever backend fits the
 * environment. Prefers real DOM when available (browser tab or
 * process with `installBrowserDomShim()` already called); falls
 * back to the pure-Node polyfill otherwise.
 */
export async function createImpls(): Promise<Impls> {
  if (hasBrowserDom()) {
    const { createBrowserImpls } = await import('./browser.js');
    return createBrowserImpls();
  }
  const { createNodeImpls } = await import('./node.js');
  return createNodeImpls();
}

export { createBrowserImpls } from './browser.js';
export { createNodeImpls } from './node.js';
export { installBrowserDomShim } from './node-globals.js';
