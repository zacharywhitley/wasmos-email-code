import type { Impls } from './generated/wasmos-image.impl.d.ts';
/**
 * Build the WIT impl object using whichever backend fits the
 * environment. Prefers sharp in Node; falls back to the browser
 * stub otherwise.
 */
export declare function createImpls(): Promise<Impls>;
export { createBrowserImpls } from './browser.js';
export { createNodeImpls } from './node.js';
