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
function err(kind, detail) {
    return { tag: 'err', val: { tag: kind, val: detail } };
}
class BrowserImageStub {
    width() {
        throw new Error('browser backend not implemented in v0.1');
    }
    height() {
        throw new Error('browser backend not implemented in v0.1');
    }
    channels() {
        throw new Error('browser backend not implemented in v0.1');
    }
    layout() {
        throw new Error('browser backend not implemented in v0.1');
    }
    dtype() {
        throw new Error('browser backend not implemented in v0.1');
    }
    resize() {
        return err('unsupported', 'browser backend not implemented in v0.1');
    }
    convert() {
        return err('unsupported', 'browser backend not implemented in v0.1');
    }
    rawBytes() {
        return err('unsupported', 'browser backend not implemented in v0.1');
    }
    toTensor() {
        return err('unsupported', 'browser backend not implemented in v0.1');
    }
}
export function createBrowserImpls() {
    const imageImpl = {
        Image: BrowserImageStub,
        decode: (() => err('unsupported', 'browser backend not implemented in v0.1 — wire via libvips.js or createImageBitmap')),
    };
    const typesImpl = {};
    return {
        'wasmos:image/image@0.1.0': imageImpl,
        'wasmos:image/types@0.1.0': typesImpl,
    };
}
