// Tests for the per-capability JS wrappers.  Every wrapper's
// input/output shape matches a real WIT interface in the tree
// (see wit/embed.wit, wit/spec/classify.wit, wit/vision.wit,
// wit/ocr.wit, wit/transcribe.wit, wit/speech.wit,
// wit/phonemize.wit).
//
// An earlier draft asserted a `classifyText` wrapper — dropped,
// since no WIT interface for text classification exists.

import { test } from 'node:test';
import assert from 'node:assert/strict';

import {
    embed,
    classify,
    detect,
    recognize,
    transcribe,
    synthesize,
    phonemize,
} from '../src/capability.mjs';

class ScriptedInvoker {
    constructor(responses = {}) {
        this.calls = [];
        this.responses = responses;
    }
    async invoke(verb, params, ctx) {
        this.calls.push({ verb, params, ctx });
        const r = this.responses[verb];
        if (r === undefined) throw new Error(`no scripted response for verb ${verb}`);
        return typeof r === 'function' ? r(params, ctx) : r;
    }
}

const FAKE_CMP = { composedWasm: new Uint8Array([1, 2, 3]) };

// ── embed ─────────────────────────────────────────────────

test('embed() single input dispatches embed verb + shapes embedding', async () => {
    const invoker = new ScriptedInvoker({
        embed: { ok: { values: [0.1, 0.2], dimensions: 2, model: 'teg:model/e5' } },
    });
    const r = await embed('hello', { cmp: FAKE_CMP, invoker });
    assert.equal(invoker.calls[0].verb, 'embed');
    assert.equal(invoker.calls[0].params.input, 'hello');
    assert.equal(r.dimensions, 2);
    assert.equal(r.model, 'teg:model/e5');
    assert.ok(r.values instanceof Float32Array);
});

test('embed() array input dispatches embed-batch and returns list', async () => {
    const invoker = new ScriptedInvoker({
        'embed-batch': {
            ok: [
                { values: [1], dimensions: 1, model: 'teg:model/e5' },
                { values: [2], dimensions: 1, model: 'teg:model/e5' },
            ],
        },
    });
    const r = await embed(['a', 'b'], { cmp: FAKE_CMP, invoker });
    assert.equal(r.length, 2);
    assert.equal(invoker.calls[0].verb, 'embed-batch');
    assert.deepEqual(invoker.calls[0].params.inputs, ['a', 'b']);
});

test('embed() unwraps err variant into a thrown WIT error', async () => {
    const invoker = new ScriptedInvoker({
        embed: { err: { tag: 'runtime-failure', val: 'kv cache full' } },
    });
    await assert.rejects(
        () => embed('hi', { cmp: FAKE_CMP, invoker }),
        /WIT error::runtime-failure.*kv cache full/,
    );
});

test('embed() accepts raw embedding (unwrapped codec)', async () => {
    // Some codecs already unwrap result → this shape.
    const invoker = new ScriptedInvoker({
        embed: { values: [1, 2, 3], dimensions: 3, model: 'x' },
    });
    const r = await embed('hi', { cmp: FAKE_CMP, invoker });
    assert.equal(r.dimensions, 3);
});

// ── classify ───────────────────────────────────────────────

test('classify() forwards WIT image record with pixel-format kebab', async () => {
    const invoker = new ScriptedInvoker({
        classify: { ok: [{ label: 'cat', score: 0.9 }, { label: 'dog', score: 0.1 }] },
    });
    const img = {
        width: 224,
        height: 224,
        pixelFormat: 'rgb8',
        pixels: new Uint8Array(224 * 224 * 3),
    };
    const r = await classify(img, { cmp: FAKE_CMP, invoker }, { topK: 2 });
    assert.equal(invoker.calls[0].verb, 'classify');
    const witImg = invoker.calls[0].params.input;
    assert.equal(witImg.width, 224);
    assert.equal(witImg['pixel-format'], 'rgb8');
    assert.equal(invoker.calls[0].params.options['top-k'], 2);
    assert.equal(r.length, 2);
    assert.equal(r[0].label, 'cat');
});

test('classify() rejects a bad pixelFormat', async () => {
    const invoker = new ScriptedInvoker({});
    await assert.rejects(
        () => classify(
            { width: 1, height: 1, pixelFormat: 'yuv420', pixels: new Uint8Array(1) },
            { cmp: FAKE_CMP, invoker },
        ),
        /pixelFormat must be one of/,
    );
});

test('classify() rejects a missing image field', async () => {
    const invoker = new ScriptedInvoker({});
    await assert.rejects(
        () => classify({ width: 1, height: 1, pixels: new Uint8Array(1) }, { cmp: FAKE_CMP, invoker }),
        /pixelFormat required/,
    );
});

// ── detect ─────────────────────────────────────────────────

test('detect() passes encoded image { data, format } through', async () => {
    const invoker = new ScriptedInvoker({
        detect: { ok: [{ label: 'person', score: 0.85, bbox: [0, 0, 10, 10] }] },
    });
    const img = { data: new Uint8Array([0xff, 0xd8, 0xff]), format: 'jpeg' };
    const r = await detect(img, { cmp: FAKE_CMP, invoker });
    assert.equal(invoker.calls[0].params.input.format, 'jpeg');
    assert.equal(invoker.calls[0].params.input.data, img.data);
    assert.equal(r.length, 1);
});

test('detect() rejects unsupported image format', async () => {
    const invoker = new ScriptedInvoker({});
    await assert.rejects(
        () => detect({ data: new Uint8Array(1), format: 'heic' }, { cmp: FAKE_CMP, invoker }),
        /format must be one of/,
    );
});

// ── recognize (OCR) ────────────────────────────────────────

test('recognize() accepts jpeg / png / webp / tiff / pdf formats', async () => {
    const invoker = new ScriptedInvoker({
        recognize: { ok: 'hello world' },
    });
    const img = { data: new Uint8Array([1, 2, 3]), format: 'tiff' };
    const r = await recognize(img, { cmp: FAKE_CMP, invoker });
    assert.equal(r, 'hello world');
});

test('recognize() rejects a non-doc-image format', async () => {
    const invoker = new ScriptedInvoker({});
    await assert.rejects(
        () => recognize({ data: new Uint8Array(1), format: 'heic' }, { cmp: FAKE_CMP, invoker }),
        /format must be one of/,
    );
});

// ── transcribe ─────────────────────────────────────────────

test('transcribe() passes audio + options verbatim', async () => {
    const invoker = new ScriptedInvoker({
        transcribe: { ok: { text: 'hello world', language: 'en' } },
    });
    const audio = { samples: new Float32Array([0.1, 0.2]), 'sample-rate': 16000 };
    const r = await transcribe(audio, { cmp: FAKE_CMP, invoker }, { language: 'en' });
    assert.equal(r.text, 'hello world');
    assert.equal(invoker.calls[0].params.audio, audio);
    assert.equal(invoker.calls[0].params.options.language, 'en');
});

// ── synthesize ─────────────────────────────────────────────

test('synthesize() forwards WIT synthesis-options with seed BigInt', async () => {
    const invoker = new ScriptedInvoker({
        synthesize: {
            ok: { samples: new Float32Array([0.1]), 'sample-rate': 22050, channels: 1 },
        },
    });
    const r = await synthesize('hi', { cmp: FAKE_CMP, invoker }, {
        speed: 1.2,
        variation: 0.3,
        seed: 42,
    });
    assert.equal(invoker.calls[0].params.text, 'hi');
    assert.equal(invoker.calls[0].params.options.speed, 1.2);
    assert.equal(invoker.calls[0].params.options.seed, 42n);
    assert.equal(r['sample-rate'], 22050);
});

test('synthesize() surfaces WIT err variant as thrown error', async () => {
    const invoker = new ScriptedInvoker({
        synthesize: { err: { tag: 'unsupported', val: 'voice not found' } },
    });
    await assert.rejects(
        () => synthesize('hi', { cmp: FAKE_CMP, invoker }),
        /WIT error::unsupported.*voice not found/,
    );
});

// ── phonemize ──────────────────────────────────────────────

test('phonemize() passes text + voice code', async () => {
    const invoker = new ScriptedInvoker({
        phonemize: { ok: 'h @ l "oU' },
    });
    const r = await phonemize('hello', 'en-us', { cmp: FAKE_CMP, invoker });
    assert.equal(r, 'h @ l "oU');
    assert.equal(invoker.calls[0].params.text, 'hello');
    assert.equal(invoker.calls[0].params.voice, 'en-us');
});

// ── general ────────────────────────────────────────────────

test('missing invoker rejects with a helpful message', async () => {
    await assert.rejects(
        () => embed('hi', { cmp: FAKE_CMP }),
        /invoker.*is required/i,
    );
});

test('interface capability is set on ctx from the wrapper', async () => {
    const invoker = new ScriptedInvoker({
        embed: { ok: { values: [1], dimensions: 1, model: 'x' } },
    });
    await embed('hi', { cmp: FAKE_CMP, invoker });
    assert.equal(invoker.calls[0].ctx.capability, 'tegmentum:ai/embed@0.1.0');
    assert.equal(invoker.calls[0].ctx.interface, 'tegmentum:ai/embed');
});
