// §55 tests — model-first browser API surface.
//
// Verifies `cognition.load(ref, options)` and the `Model` class
// shortcut methods. The scripted-invoker + stub-Cmp pattern
// mirrors sibling tests (`capability.test.mjs`, `llm.test.mjs`).

import { test } from 'node:test';
import assert from 'node:assert/strict';

import {
    load,
    Model,
    CapabilityUnavailableError,
    LoadError,
} from '../src/model.mjs';

// ── Test doubles ───────────────────────────────────────────

class StubCmp {
    constructor(caps = []) {
        this._caps = caps;
    }
    capabilities() {
        // Existing Cmp.capabilities() yields records — mirror
        // that shape.
        return this._caps.map((id) => ({ id }));
    }
    componentBytes() {
        return new Uint8Array(0);
    }
}

class ScriptedInvoker {
    constructor(responses = {}) {
        this.calls = [];
        this.responses = responses;
    }
    async invoke(verb, params, ctx) {
        this.calls.push({ verb, params, ctx });
        const r = this.responses[verb];
        if (!r) throw new Error(`no response scripted for ${verb}`);
        return typeof r === 'function' ? r(params) : r;
    }
}

// ── load() shape ───────────────────────────────────────────

test('load(): rejects when invoker is missing', async () => {
    const cmp = new StubCmp(['tegmentum:ai/embed@0.1.0']);
    await assert.rejects(load(cmp, {}), (err) => {
        assert.ok(err instanceof LoadError);
        assert.match(err.message, /options\.invoker is required/);
        return true;
    });
});

test('load(): accepts a Cmp handle directly', async () => {
    const cmp = new StubCmp(['tegmentum:ai/embed@0.1.0']);
    const invoker = new ScriptedInvoker();
    const model = await load(cmp, { invoker });
    assert.ok(model instanceof Model);
    assert.deepEqual(model.capabilities, ['embed']);
});

test('load(): bare identifier without resolveIdentifier errors', async () => {
    await assert.rejects(load('openai/whisper-small', {
        invoker: new ScriptedInvoker(),
    }), (err) => {
        assert.ok(err instanceof LoadError);
        assert.match(err.message, /bare identifier needs/);
        return true;
    });
});

test('load(): bare identifier resolves via resolveIdentifier', async () => {
    const cmp = new StubCmp(['tegmentum:ai/transcribe@0.1.0']);
    const invoker = new ScriptedInvoker();
    let calledWith;
    const model = await load('openai/whisper-small', {
        invoker,
        resolveIdentifier: async (id) => {
            calledWith = id;
            return cmp;
        },
    });
    assert.equal(calledWith, 'openai/whisper-small');
    assert.deepEqual(model.capabilities, ['transcribe']);
});

test('load(): unsupported ref type surfaces LoadError', async () => {
    await assert.rejects(load(42, { invoker: new ScriptedInvoker() }), (err) => {
        assert.ok(err instanceof LoadError);
        assert.match(err.message, /unsupported ref type/);
        return true;
    });
});

// ── Model.supports() ───────────────────────────────────────

test('Model.supports(): short name + full TRI both match', async () => {
    const cmp = new StubCmp(['tegmentum:ai/embed@0.1.0']);
    const model = await load(cmp, { invoker: new ScriptedInvoker() });
    assert.equal(model.supports('embed'), true);
    assert.equal(model.supports('embeddings'), true);
    assert.equal(model.supports('feature-extraction'), true);
    assert.equal(model.supports('transcribe'), false);
});

test('Model.supports(): transcribe synonyms', async () => {
    const cmp = new StubCmp(['tegmentum:ai/transcribe@0.1.0']);
    const model = await load(cmp, { invoker: new ScriptedInvoker() });
    assert.equal(model.supports('transcribe'), true);
    assert.equal(model.supports('asr'), true);
    assert.equal(model.supports('automatic-speech-recognition'), true);
});

// ── Model.capability() ─────────────────────────────────────

test('Model.capability(): returns callable bound to context', async () => {
    const cmp = new StubCmp(['tegmentum:ai/embed@0.1.0']);
    const invoker = new ScriptedInvoker({
        embed: { values: [0.1, 0.2], dimensions: 2, model: 'x' },
    });
    const model = await load(cmp, { invoker });
    const embed = model.capability('embed');
    const result = await embed('hello');
    // capability.mjs coerces `values` into a Float32Array — we
    // assert length + approximate content rather than deep-eq
    // against a plain array.
    assert.equal(result.values.length, 2);
    assert.ok(Math.abs(result.values[0] - 0.1) < 1e-6);
    assert.equal(invoker.calls.length, 1);
    assert.equal(invoker.calls[0].verb, 'embed');
});

test('Model.capability(): throws CapabilityUnavailableError for missing', async () => {
    const cmp = new StubCmp(['tegmentum:ai/embed@0.1.0']);
    const model = await load(cmp, { invoker: new ScriptedInvoker() });
    assert.throws(
        () => model.capability('transcribe'),
        (err) => {
            assert.ok(err instanceof CapabilityUnavailableError);
            assert.equal(err.capability, 'transcribe');
            assert.deepEqual(err.declared, ['embed']);
            return true;
        },
    );
});

// ── Shortcut methods ───────────────────────────────────────

test('Model.embed(): invokes the embed capability', async () => {
    const cmp = new StubCmp(['tegmentum:ai/embed@0.1.0']);
    const invoker = new ScriptedInvoker({
        embed: { values: [0.5, 0.5], dimensions: 2, model: 'x' },
    });
    const model = await load(cmp, { invoker });
    const out = await model.embed('hi');
    assert.equal(out.dimensions, 2);
    assert.equal(invoker.calls[0].verb, 'embed');
    assert.equal(invoker.calls[0].params.input, 'hi');
});

test('Model.transcribe(): invokes the transcribe capability', async () => {
    const cmp = new StubCmp(['tegmentum:ai/transcribe@0.1.0']);
    const invoker = new ScriptedInvoker({
        transcribe: { text: 'hello world' },
    });
    const model = await load(cmp, { invoker });
    const out = await model.transcribe(new Uint8Array([0, 1, 2]));
    assert.equal(out.text, 'hello world');
});

test('Model.classify(): passes options through', async () => {
    const cmp = new StubCmp(['cognition:classify@1.0.0']);
    const invoker = new ScriptedInvoker({
        classify: [{ label: 'cat', score: 0.9 }],
    });
    const model = await load(cmp, { invoker });
    const out = await model.classify(
        { width: 1, height: 1, pixelFormat: 'rgb8', pixels: new Uint8Array([0, 0, 0]) },
        { topK: 3 },
    );
    assert.equal(out[0].label, 'cat');
    // capability.mjs translates camelCase caller opts into
    // kebab-case WIT params — assert the kebab form.
    assert.equal(invoker.calls[0].params.options['top-k'], 3);
});

test('Model.transcribe(): throws when capability undeclared', async () => {
    const cmp = new StubCmp(['tegmentum:ai/embed@0.1.0']);
    const model = await load(cmp, { invoker: new ScriptedInvoker() });
    await assert.rejects(model.transcribe(new Uint8Array()), (err) => {
        assert.ok(err instanceof CapabilityUnavailableError);
        assert.equal(err.capability, 'transcribe');
        return true;
    });
});

// ── Capability extraction ──────────────────────────────────

test('load(): extracts multiple capabilities from a multi-cap Cmp', async () => {
    const cmp = new StubCmp([
        'tegmentum:ai/embed@0.1.0',
        'tegmentum:ai/transcribe@0.1.0',
        'cognition:classify@1.0.0',
    ]);
    const model = await load(cmp, { invoker: new ScriptedInvoker() });
    assert.deepEqual(model.capabilities.sort(), [
        'classify',
        'embed',
        'transcribe',
    ]);
});

test('load(): passes options.resolver into invocation context', async () => {
    const cmp = new StubCmp(['tegmentum:ai/embed@0.1.0']);
    const scriptedResolver = { resolve: async () => new Uint8Array() };
    const invoker = new ScriptedInvoker({
        embed: { values: [0.0], dimensions: 1, model: 'x' },
    });
    const model = await load(cmp, { invoker, resolver: scriptedResolver });
    await model.embed('x');
    assert.equal(invoker.calls[0].ctx.resolver, scriptedResolver);
});

// ── Error impls ────────────────────────────────────────────

test('CapabilityUnavailableError is an Error subclass', () => {
    const err = new CapabilityUnavailableError('transcribe', ['embed']);
    assert.ok(err instanceof Error);
    assert.equal(err.name, 'CapabilityUnavailableError');
});

test('LoadError is an Error subclass', () => {
    const err = new LoadError('boom');
    assert.ok(err instanceof Error);
    assert.equal(err.name, 'LoadError');
});
