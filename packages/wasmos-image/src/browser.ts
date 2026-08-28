// Browser-side implementation of wasmos:image@0.1.0.
//
// v0.1: STUB. Documents the intended shape but throws
// `not-implemented` at every entry. Browser-side wiring lands
// when a real browser-side caller shows up — likely backed by
// either `libvips.js` (wasm libvips) or `createImageBitmap` +
// `OffscreenCanvas` for lightweight targets.
//
// The Node implementation in `./node.ts` is the mature backend;
// this file exists so the auto-detecting `index.ts` doesn't
// break at build time when a caller happens to import the
// `./browser` entry.

import type {
  ImageError,
  ImageInstance,
  Impls,
  WasmosImageImage,
  WasmosImageTypes,
} from './generated/wasmos-image.impl.d.ts';

function err(kind: ImageError['tag'], detail: string): { tag: 'err'; val: ImageError } {
  return { tag: 'err', val: { tag: kind, val: detail } as ImageError };
}

class BrowserImageStub implements ImageInstance {
  width(): number {
    throw new Error('browser backend not implemented in v0.1');
  }
  height(): number {
    throw new Error('browser backend not implemented in v0.1');
  }
  channels(): number {
    throw new Error('browser backend not implemented in v0.1');
  }
  layout(): never {
    throw new Error('browser backend not implemented in v0.1');
  }
  dtype(): never {
    throw new Error('browser backend not implemented in v0.1');
  }
  resize(): { tag: 'err'; val: ImageError } {
    return err('unsupported', 'browser backend not implemented in v0.1');
  }
  convert(): { tag: 'err'; val: ImageError } {
    return err('unsupported', 'browser backend not implemented in v0.1');
  }
  rawBytes(): { tag: 'err'; val: ImageError } {
    return err('unsupported', 'browser backend not implemented in v0.1');
  }
  toTensor(): { tag: 'err'; val: ImageError } {
    return err('unsupported', 'browser backend not implemented in v0.1');
  }
}

export function createBrowserImpls(): Impls {
  const imageImpl: WasmosImageImage = {
    Image: BrowserImageStub as unknown as Impls['wasmos:image/image@0.1.0']['Image'],
    decode: (() =>
      err(
        'unsupported',
        'browser backend not implemented in v0.1 — wire via libvips.js or createImageBitmap',
      )) as unknown as WasmosImageImage['decode'],
  };
  const typesImpl: WasmosImageTypes = {};
  return {
    'wasmos:image/image@0.1.0': imageImpl,
    'wasmos:image/types@0.1.0': typesImpl,
  };
}
