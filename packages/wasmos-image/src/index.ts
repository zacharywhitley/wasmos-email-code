// @tegmentum/wasmos-image — JS implementation of wasmos:image@0.1.0.
//
// Node backend: sharp (libvips native binary).
// Browser backend: stub in v0.1; wire to libvips.js /
//                  createImageBitmap when a caller needs it.
//
// # Usage
//
//   import { createImpls } from '@tegmentum/wasmos-image';
//   import { createImportBag } from '@tegmentum/wasmos-image/generated';
//
//   const impls = await createImpls();
//   const bag = createImportBag(impls, {
//     memory: () => instance.exports.memory,
//     realloc: (o, os, a, s) => instance.exports.cabi_realloc(o, os, a, s),
//   });
//   const instance = (await WebAssembly.instantiate(module, {...bag})).instance;

import type { Impls } from './generated/wasmos-image.impl.d.ts';

function isNode(): boolean {
  return (
    typeof process !== 'undefined' &&
    typeof (process as unknown as { versions?: { node?: string } }).versions?.node ===
      'string'
  );
}

/**
 * Build the WIT impl object using whichever backend fits the
 * environment. Prefers sharp in Node; falls back to the browser
 * stub otherwise.
 */
export async function createImpls(): Promise<Impls> {
  if (isNode()) {
    const { createNodeImpls } = await import('./node.js');
    return createNodeImpls();
  }
  const { createBrowserImpls } = await import('./browser.js');
  return createBrowserImpls();
}

export { createBrowserImpls } from './browser.js';
export { createNodeImpls } from './node.js';
