// Per-capability JS wrappers matching the REAL WIT interfaces
// cognition components export.
//
// Contract mirror (each verb + input shape sourced from wit/):
//
//   tegmentum:ai/embed@0.1.0
//     embed:       func(input: string)          -> result<embedding, error>
//     embed-batch: func(inputs: list<string>)   -> result<list<embedding>, error>
//     (embedding = { values, dimensions, model })
//
//   cognition:classify@1.0.0
//     classify: func(input: image, options: classify-options)
//               -> result<list<classification>, error>
//     (image = { width, height, pixel-format, pixels })
//     (classification = { label, score })
//     NB: image classification only — no text classification WIT exists.
//
//   tegmentum:ai/vision@0.1.0
//     detect: func(input: image, options)
//               -> result<list<detection>, error>
//     (image = { data, format })
//
//   tegmentum:ai/ocr@0.1.0
//     recognize: func(input: image, options) -> result<..., error>
//     (image = { data, format: enum { jpeg, png, webp, tiff, pdf } })
//
//   tegmentum:ai/transcribe@0.1.0
//     transcribe: func(audio, options) -> result<transcription, error>
//
//   tegmentum:ai/speech@0.1.0
//     synthesize: func(text, options) -> result<audio, error>
//
//   tegmentum:ai/phonemize@0.1.0
//     phonemize: func(text, voice) -> result<string, error>
//
// An earlier draft of this module included a `classifyText`
// wrapper that assumed a `tegmentum:ai/classify-text` interface
// that DOES NOT EXIST in the wit/ tree.  Removed.  Also aligned
// image shapes with the real WIT records — raw bytes vs.
// { width, height, pixel-format, pixels } vs. { data, format }
// were mixed up in the prior wrapper.

/**
 * @typedef {Object} CapabilityContext
 * @property {any} cmp
 * @property {any} invoker
 * @property {any} [resolver]
 */

function buildCtx(cap, cctx) {
    return {
        composedWasm: cctx.cmp?.composedWasm,
        resolver: cctx.resolver ?? null,
        interface: cap.replace(/@[^@]+$/, ''),
        capability: cap,
        cmp: cctx.cmp,
    };
}

function requireInvoker(cctx) {
    if (!cctx || !cctx.invoker) {
        throw new Error(
            'capability wrapper: `invoker` is required in the context bag',
        );
    }
}

/**
 * Embed one string or a list of strings.
 * Single input → dispatches `embed`.  Array → `embed-batch`.
 *
 * @param {string | string[]} input
 * @param {CapabilityContext} cctx
 * @returns {Promise<{ values: Float32Array, dimensions: number, model: string } | Array<{ values, dimensions, model }>>}
 */
export async function embed(input, cctx) {
    requireInvoker(cctx);
    const ctx = buildCtx('tegmentum:ai/embed@0.1.0', cctx);
    if (Array.isArray(input)) {
        const r = await cctx.invoker.invoke('embed-batch', { inputs: input }, ctx);
        return unwrapResult(r).map(shapeEmbedding);
    }
    const r = await cctx.invoker.invoke('embed', { input }, ctx);
    return shapeEmbedding(unwrapResult(r));
}

/**
 * Classify an image.  Only image classification is supported
 * (matches the cognition:classify@1.0.0 WIT); text classification
 * has no WIT interface and was removed from this module.
 *
 * @param {{ width: number, height: number, pixelFormat: 'rgb8'|'rgba8'|'bgr8'|'bgra8'|'gray8', pixels: Uint8Array }} image
 * @param {CapabilityContext} cctx
 * @param {{ topK?: number }} [options]
 * @returns {Promise<Array<{ label: string, score: number }>>}
 */
export async function classify(image, cctx, options = {}) {
    requireInvoker(cctx);
    validateWhwPfImage(image);
    const ctx = buildCtx('cognition:classify@1.0.0', cctx);
    const witParams = {
        input: {
            width: image.width,
            height: image.height,
            'pixel-format': image.pixelFormat,
            pixels: image.pixels,
        },
        options: {
            'top-k': options.topK ?? null,
        },
    };
    const r = await cctx.invoker.invoke('classify', witParams, ctx);
    const list = unwrapResult(r);
    return list.map(shapeClassification);
}

/**
 * Object detection on an encoded image.  WIT image is
 * `{ data: list<u8>, format: enum { jpeg, png, webp } }` —
 * caller hands raw bytes + a format hint; decoding lives inside
 * the semantic component.
 *
 * @param {{ data: Uint8Array, format: 'jpeg'|'png'|'webp' }} image
 * @param {CapabilityContext} cctx
 * @param {Object} [options]
 * @returns {Promise<Array<any>>}
 */
export async function detect(image, cctx, options = {}) {
    requireInvoker(cctx);
    validateEncodedImage(image, ['jpeg', 'png', 'webp']);
    const ctx = buildCtx('tegmentum:ai/vision@0.1.0', cctx);
    const witParams = {
        input: { data: image.data, format: image.format },
        options: options ?? {},
    };
    const r = await cctx.invoker.invoke('detect', witParams, ctx);
    return unwrapResult(r);
}

/**
 * OCR — recognize text in an encoded document image.  WIT
 * `image` extends the vision shape with tiff + pdf.
 *
 * @param {{ data: Uint8Array, format: 'jpeg'|'png'|'webp'|'tiff'|'pdf' }} image
 * @param {CapabilityContext} cctx
 * @param {Object} [options]
 */
export async function recognize(image, cctx, options = {}) {
    requireInvoker(cctx);
    validateEncodedImage(image, ['jpeg', 'png', 'webp', 'tiff', 'pdf']);
    const ctx = buildCtx('tegmentum:ai/ocr@0.1.0', cctx);
    const witParams = {
        input: { data: image.data, format: image.format },
        options: options ?? {},
    };
    const r = await cctx.invoker.invoke('recognize', witParams, ctx);
    return unwrapResult(r);
}

/**
 * Automatic speech recognition.  WIT `audio` is a
 * capability-specific record; providers document what fields
 * they honor (`transcribe.wit` for the current set).
 *
 * @param {any} audio - The WIT `audio` record (samples + sample-rate at minimum)
 * @param {CapabilityContext} cctx
 * @param {Object} [options] - Passed through to WIT `transcribe-options`
 */
export async function transcribe(audio, cctx, options = {}) {
    requireInvoker(cctx);
    const ctx = buildCtx('tegmentum:ai/transcribe@0.1.0', cctx);
    const witParams = { audio, options };
    const r = await cctx.invoker.invoke('transcribe', witParams, ctx);
    return unwrapResult(r);
}

/**
 * Text-to-speech.  WIT `synthesize(text, options) -> result<audio, error>`.
 *
 * @param {string} text
 * @param {CapabilityContext} cctx
 * @param {{ speed?: number, variation?: number, seed?: number|bigint, voice?: string, language?: string }} [options]
 */
export async function synthesize(text, cctx, options = {}) {
    requireInvoker(cctx);
    const ctx = buildCtx('tegmentum:ai/speech@0.1.0', cctx);
    const witOptions = {
        speed: options.speed ?? null,
        variation: options.variation ?? null,
        seed: options.seed != null ? BigInt(options.seed) : null,
        voice: options.voice ?? null,
        language: options.language ?? null,
    };
    const r = await cctx.invoker.invoke('synthesize', { text, options: witOptions }, ctx);
    return unwrapResult(r);
}

/**
 * Text → phoneme sequence.  WIT `phonemize(text, voice)`.
 *
 * @param {string} text
 * @param {string} voice - BCP-47-ish voice code (`en-us`, `de`, ...)
 * @param {CapabilityContext} cctx
 * @returns {Promise<string>}
 */
export async function phonemize(text, voice, cctx) {
    requireInvoker(cctx);
    const ctx = buildCtx('tegmentum:ai/phonemize@0.1.0', cctx);
    const r = await cctx.invoker.invoke('phonemize', { text, voice }, ctx);
    return unwrapResult(r);
}

// ── shaping helpers ──────────────────────────────────────────

/**
 * WIT `result<T, error>` shows up over the invoker boundary
 * as either `{ ok: T }` / `{ err: E }` (spec/codec-dependent)
 * OR as the raw T when the codec has already unwrapped.
 * Normalize either form to T; throw on err.
 */
function unwrapResult(r) {
    if (r == null) return r;
    if (typeof r === 'object' && r !== null) {
        if ('ok' in r && !('err' in r)) return r.ok;
        if ('err' in r) {
            // WIT error is a variant — either { tag, val } or
            // { <case>: val }.  Surface the case name + payload
            // for diagnostics.
            const e = r.err;
            const tag = e?.tag ?? (typeof e === 'object' ? Object.keys(e)[0] : null);
            const val = e?.val ?? (tag && typeof e === 'object' ? e[tag] : String(e));
            throw new Error(`WIT error::${tag ?? 'unknown'}: ${typeof val === 'string' ? val : JSON.stringify(val)}`);
        }
    }
    return r;
}

function shapeEmbedding(e) {
    if (!e) throw new Error('embed: empty response');
    // WIT `embedding = { values, dimensions, model }`.
    // Handle both { values: [...] } and { vector: [...] } for
    // codec variance.
    const values = e.values ?? e.vector ?? [];
    return {
        values: values instanceof Float32Array ? values : Float32Array.from(values),
        dimensions: e.dimensions ?? values.length,
        model: e.model ?? '',
    };
}

function shapeClassification(c) {
    return {
        label: c?.label ?? '',
        score: c?.score ?? 0,
    };
}

function validateWhwPfImage(img) {
    if (!img || typeof img !== 'object') {
        throw new Error(
            'classify: image required — shape { width, height, pixelFormat, pixels }',
        );
    }
    for (const k of ['width', 'height', 'pixelFormat', 'pixels']) {
        if (img[k] == null) {
            throw new Error(`classify: image.${k} required`);
        }
    }
    if (!['rgb8', 'rgba8', 'bgr8', 'bgra8', 'gray8'].includes(img.pixelFormat)) {
        throw new Error(
            `classify: pixelFormat must be one of rgb8/rgba8/bgr8/bgra8/gray8, got ${img.pixelFormat}`,
        );
    }
}

function validateEncodedImage(img, allowedFormats) {
    if (!img || typeof img !== 'object') {
        throw new Error(
            `image required — shape { data: Uint8Array, format: enum ${allowedFormats.join('|')} }`,
        );
    }
    if (!(img.data instanceof Uint8Array)) {
        throw new Error('image.data must be a Uint8Array (encoded image bytes)');
    }
    if (!allowedFormats.includes(img.format)) {
        throw new Error(
            `image.format must be one of ${allowedFormats.join('/')}, got ${img.format}`,
        );
    }
}
