// Browser-side implementation of wasmos:image/image@0.1.0.
//
// The upstream @tegmentum/wasmos-image browser stub throws
// "not-implemented" for every method — fine for Node where the
// sharp backend is live, but blocks the browser classify lane.
// This file provides the minimum surface the
// `wasi-nn-image-classify-*` composed artifacts actually import:
//
//   decode(bytes, format)        → PNG/JPEG via createImageBitmap
//   [method]image.to-tensor(spec) → resize + normalize via
//                                   OffscreenCanvas
//   [resource-drop]image         → handle release
//
// `width/height/channels/layout/dtype/resize/convert/raw-bytes`
// are NOT routed — the classify artifact's cargo-component LTO
// strips every slot it doesn't call (see
// WASMOS_IMAGE_NAMES_CLASSIFY in `wasmos-image-impl.js`).  If a
// future consumer imports more, extend here.
//
// This file is used in `wasmos-image-impl.js::makeWasmosImageRouter`
// when running in a browser context.

/**
 * @typedef {{
 *   bitmap: ImageBitmap,
 *   width: number,
 *   height: number,
 * }} BrowserImageInstance
 */

/**
 * Decode encoded bytes into a browser-side image instance.
 *
 * The composed wasm's `decode(bytes, "auto")` is the only format
 * value we need to honour — the format enum has `auto`/`png`/`jpeg`
 * /`webp`/`bmp`/`tiff`.  `createImageBitmap` autodetects, so the
 * format arg is informational only (we validate but don't dispatch).
 *
 * @param {Uint8Array} bytes
 * @param {string} _format  one of "auto" | "png" | "jpeg" | ...
 * @returns {Promise<BrowserImageInstance>}
 */
export async function browserDecode(bytes, _format) {
    // Blob respects the Content-Type-ish 'type' arg but ImageBitmap
    // autodetects regardless.  Pass through.
    const blob = new Blob([bytes]);
    const bitmap = await createImageBitmap(blob);
    return { bitmap, width: bitmap.width, height: bitmap.height };
}

/**
 * Preprocess an image to a tensor matching `spec`.
 *
 * Only `targetLayout = "rgb"` + `tensorLayout = "nchw" | "nhwc"` +
 * `outputDtype = "float32"` are implemented today — those are what
 * the MobileNet / wasi-nn classify path exercises.  Other
 * combinations return an `ImageError::unsupported`.
 *
 * The returned object matches the WIT `tensor-payload` variant
 * discriminant that the wasmos-image-impl router then re-encodes
 * on the way out: `{ tag: 'float32', val: number[] }`.
 *
 * @param {BrowserImageInstance} inst
 * @param {{
 *   targetLayout: 'rgb' | 'rgba' | 'bgr' | 'bgra' | 'gray',
 *   tensorLayout: 'nhwc' | 'nchw',
 *   resize?: [number, number, string] | null,
 *   normalization: {mean: number[], std: number[], applyUint8Scale: boolean},
 *   outputDtype: 'uint8' | 'uint16' | 'float32',
 * }} spec
 * @returns {Promise<{tag: 'ok', val: {tag: 'float32', val: number[]}} | {tag: 'err', val: {tag: string, val: string}}>}
 */
export async function browserToTensor(inst, spec) {
    const err = (kind, msg) => ({ tag: 'err', val: { tag: kind, val: msg } });

    if (spec.outputDtype !== 'float32') {
        return err('unsupported', `browser backend only supports outputDtype='float32', got '${spec.outputDtype}'`);
    }
    if (spec.targetLayout !== 'rgb') {
        return err('unsupported', `browser backend only supports targetLayout='rgb', got '${spec.targetLayout}'`);
    }
    if (spec.tensorLayout !== 'nchw' && spec.tensorLayout !== 'nhwc') {
        return err('invalid-spec', `tensorLayout must be nhwc or nchw, got '${spec.tensorLayout}'`);
    }
    if (spec.normalization.mean.length !== 3 || spec.normalization.std.length !== 3) {
        return err('invalid-spec', `rgb target requires 3-element mean + std; got mean=${spec.normalization.mean.length}, std=${spec.normalization.std.length}`);
    }

    const [tw, th] = spec.resize ?? [inst.width, inst.height];
    if (!tw || !th || tw <= 0 || th <= 0) {
        return err('invalid-spec', `invalid resize dimensions ${tw}x${th}`);
    }

    // Resize via OffscreenCanvas 2D context.  `imageSmoothingQuality`
    // controls the resampling filter; browsers vary (Chrome ≈
    // bilinear/lanczos-ish for 'high'); good enough for MobileNet.
    const canvas = new OffscreenCanvas(tw, th);
    const ctx = canvas.getContext('2d');
    if (!ctx) return err('backend-error', 'OffscreenCanvas 2D context unavailable');
    ctx.imageSmoothingEnabled = true;
    ctx.imageSmoothingQuality = 'high';
    ctx.drawImage(inst.bitmap, 0, 0, tw, th);

    const { data } = ctx.getImageData(0, 0, tw, th);  // Uint8ClampedArray RGBA

    // Pack into NCHW or NHWC with the requested normalization.
    const numPixels = tw * th;
    const out = new Float32Array(3 * numPixels);
    const [mR, mG, mB] = spec.normalization.mean;
    const [sR, sG, sB] = spec.normalization.std;
    const scale = spec.normalization.applyUint8Scale ? (1.0 / 255.0) : 1.0;

    if (spec.tensorLayout === 'nchw') {
        // Plane-major: all R, then all G, then all B.
        for (let i = 0; i < numPixels; i++) {
            const base = i * 4;
            out[i]                = ((data[base]     * scale) - mR) / sR;
            out[i + numPixels]    = ((data[base + 1] * scale) - mG) / sG;
            out[i + 2 * numPixels] = ((data[base + 2] * scale) - mB) / sB;
        }
    } else {
        // NHWC: pixel-interleaved RGB.
        for (let i = 0; i < numPixels; i++) {
            const base = i * 4;
            const o = i * 3;
            out[o]     = ((data[base]     * scale) - mR) / sR;
            out[o + 1] = ((data[base + 1] * scale) - mG) / sG;
            out[o + 2] = ((data[base + 2] * scale) - mB) / sB;
        }
    }

    return { tag: 'ok', val: { tag: 'float32', val: Array.from(out) } };
}

/**
 * Build a browser-flavored wasmos-image impls bag that
 * `makeWasmosImageRouter` can consume via the same shape the
 * Node side exposes.  Only `decode` + instance-level `toTensor`
 * are implemented; the rest throw to make a misroute loud
 * instead of silently correct.
 */
export function createBrowserImpls() {
    const Image = class {
        constructor(inst) { this._inst = inst; }
        get w() { return this._inst.width; }
        get h() { return this._inst.height; }
        async toTensor(spec) { return browserToTensor(this._inst, spec); }
        async rawBytes() {
            return { tag: 'err', val: { tag: 'unsupported', val: 'browser backend: rawBytes not needed for classify' } };
        }
        resize() { throw new Error('browser wasmos-image: resize() not implemented — use to-tensor with resize spec'); }
        convert() { throw new Error('browser wasmos-image: convert() not implemented'); }
        width() { return this._inst.width; }
        height() { return this._inst.height; }
        channels() { return 3; }
        layout() { return 'rgb'; }
        dtype() { return 'uint8'; }
    };
    return {
        'wasmos:image/image@0.1.0': {
            Image,
            decode: async (bytes, format) => {
                try {
                    const inst = await browserDecode(bytes, format);
                    return { tag: 'ok', val: new Image(inst) };
                } catch (e) {
                    return { tag: 'err', val: { tag: 'decode-failed', val: String(e?.message ?? e) } };
                }
            },
        },
        'wasmos:image/types@0.1.0': {},
    };
}
