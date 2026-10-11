// Slice-5d browser lane — smoke test for the JS satisfier that
// fronts `host:llama-runtime/runtime@0.1.0`.
//
// Exercises the MockLlamaBackend end-to-end through
// makeLlamaRuntimeRouter's three verbs (session.load,
// session.generate, session.embed). Verifies:
//
//   * A minimally-valid load produces an own-resource handle.
//   * A generate call returns >0 token events + exactly one
//     terminal `done(stop-token)`.
//   * An embed call returns a fixed-dim Float32-shaped vector.
//   * Sampling-options plumbing routes max-tokens through to
//     the backend.

import { test } from 'node:test';
import assert from 'node:assert/strict';

import {
    LLAMA_RUNTIME_INTERFACE,
    LLAMA_RUNTIME_NUM_FUNCS,
    MockLlamaBackend,
    WebGpuLlamaBackend,
    makeLlamaRuntimeRouter,
} from '../src/runtime/llama-runtime-impl.js';
import { decodeFrame, encodeFrame, val } from '../src/runtime/codec.js';

// Synthetic GGUF magic — the MockBackend's minimal validation
// only cares that bytes are "GGUF\0..." or ≥24 bytes.
function makeSyntheticGgufBytes(size = 32) {
    const buf = new Uint8Array(size);
    buf[0] = 71;  // G
    buf[1] = 71;  // G
    buf[2] = 85;  // U
    buf[3] = 70;  // F
    return buf;
}

test('interface constants are the WIT-declared values', () => {
    assert.equal(LLAMA_RUNTIME_INTERFACE, 'host:llama-runtime/runtime@0.1.0');
    assert.equal(LLAMA_RUNTIME_NUM_FUNCS, 3);
});

test('router surfaces invalid-model on empty bytes', async () => {
    const backend = new MockLlamaBackend();
    const router = makeLlamaRuntimeRouter(backend);
    const loadArgs = encodeFrame([val.list([])]);
    const outFrame = await router(0, loadArgs);
    const out = decodeFrame(outFrame);
    // Load returns result<own<session>, runtime-error> — decoded
    // as {tag:'result', val:{isOk, payload}} per codec.js.
    const result = out[0];
    assert.equal(result?.tag, 'result');
    assert.equal(result.val?.isOk, false);
});

test('load → generate → embed round-trip through MockBackend', async () => {
    const backend = new MockLlamaBackend();
    const router = makeLlamaRuntimeRouter(backend);

    // 1. session.load
    const bytes = makeSyntheticGgufBytes();
    const loadArgs = encodeFrame([val.listU8(bytes)]);
    const loadOutFrame = await router(0, loadArgs);
    const loadOut = decodeFrame(loadOutFrame);
    assert.equal(loadOut[0]?.tag, 'result');
    assert.equal(loadOut[0].val?.isOk, true);
    // Inside the ok arm is an `own<session>` (a `val.own(handle)`).
    // Decoded shape: {tag:'own', val: <handle number>}.
    const okPayload = loadOut[0].val.payload;
    assert.equal(okPayload?.tag, 'own');
    const handle = okPayload.val;
    assert.equal(typeof handle, 'number', `handle should be a number, got ${typeof handle}`);
    assert.ok(handle >= 1, `handle should be >=1, got ${handle}`);

    // 2. session.generate — sampling-options record with only
    //    stop-sequences populated (empty list); rest of the fields
    //    are option<T> = None.
    const generateArgs = encodeFrame([
        val.own(handle),
        val.string('The capital of France is'),
        val.record([
            ['max-tokens', val.option(val.u32(4))],
            ['temperature', val.option(null)],
            ['top-p', val.option(null)],
            ['top-k', val.option(null)],
            ['seed', val.option(null)],
            ['stop-sequences', val.list([])],
        ]),
    ]);
    const generateOutFrame = await router(1, generateArgs);
    const generateOut = decodeFrame(generateOutFrame);
    assert.equal(generateOut[0]?.tag, 'result');
    if (!generateOut[0].val?.isOk) {
        // Print the error variant + message for diagnosis.
        const errPayload = generateOut[0].val.payload;
        throw new Error(
            `generate returned err; payload=${JSON.stringify(errPayload, null, 2)}`,
        );
    }
    // ok payload is a list<event> — decoded as
    // {tag:'list', val:[...]}.
    const listPayload = generateOut[0].val.payload;
    assert.equal(listPayload?.tag, 'list');
    const events = listPayload.val ?? [];
    assert.ok(events.length >= 2, `expected ≥2 events (≥1 token + done), got ${events.length}`);
    // Every event is a variant — decoded as
    // {tag:'variant', val:{case, caseIndex, payload}}.
    let tokenCount = 0;
    let doneCount = 0;
    for (const ev of events) {
        assert.equal(ev.tag, 'variant');
        const disc = ev.val?.case;
        if (disc === 'token') tokenCount += 1;
        else if (disc === 'done') doneCount += 1;
    }
    assert.ok(tokenCount >= 1, `expected ≥1 token event, got ${tokenCount}`);
    assert.equal(doneCount, 1, `expected exactly 1 done event, got ${doneCount}`);
    // max-tokens=4 should cap the stream.
    assert.ok(tokenCount <= 4, `max-tokens=4 must cap, saw ${tokenCount}`);

    // 3. session.embed — MockBackend returns an 8-dim vec.
    const embedArgs = encodeFrame([val.own(handle), val.string('hello')]);
    const embedOutFrame = await router(2, embedArgs);
    const embedOut = decodeFrame(embedOutFrame);
    assert.equal(embedOut[0]?.tag, 'result');
    assert.equal(embedOut[0].val?.isOk, true);
    const vecPayload = embedOut[0].val.payload;
    assert.equal(vecPayload?.tag, 'list');
    const vec = vecPayload.val ?? [];
    assert.equal(vec.length, 8, `expected 8-dim embedding, got ${vec.length}`);
});

// ── WebGpuLlamaBackend stub ─────────────────────────────────

test('WebGpuLlamaBackend without wasm bundle returns unsupported on load', async () => {
    const b = new WebGpuLlamaBackend();
    const res = await b.loadSession(new Uint8Array([1, 2, 3, 4]));
    assert.equal(res.tag, 'unsupported');
    assert.match(res.val, /no wasm bundle wired/);
});

test('WebGpuLlamaBackend without wasm bundle returns unsupported on generate', async () => {
    const b = new WebGpuLlamaBackend();
    const res = await b.generate({}, 'hi', { maxTokens: 8 });
    assert.equal(res.tag, 'unsupported');
});

test('WebGpuLlamaBackend without wasm bundle returns unsupported on embed', async () => {
    const b = new WebGpuLlamaBackend();
    const res = await b.embed({}, 'hi');
    assert.equal(res.tag, 'unsupported');
});

test('WebGpuLlamaBackend with fake wasm bundle routes calls through', async () => {
    const fakeWasm = {
        async load(bytes, opts) {
            return { handle: 42, bytes: bytes.length, contextSize: opts.contextSize };
        },
        async generate(session, prompt, opts) {
            // Return an async-iterable of events.
            const events = [
                { kind: 'token', value: 'hello ' },
                { kind: 'token', value: 'world' },
                { kind: 'done', value: 'stop-token' },
            ];
            return (async function* () {
                for (const e of events) yield e;
            })();
        },
        async embed(session, text) {
            return new Float32Array([0.1, 0.2, 0.3]);
        },
    };
    const b = new WebGpuLlamaBackend({ wasm: fakeWasm, contextSize: 512 });

    const load = await b.loadSession(new Uint8Array([0, 1, 2, 3]));
    assert.equal(load.tag, 'ok');
    assert.equal(load.val.handle, 42);
    assert.equal(load.val.contextSize, 512);

    const gen = await b.generate(load.val, 'p', { maxTokens: 8 });
    assert.equal(gen.tag, 'ok');
    assert.equal(gen.val.length, 3);
    assert.equal(gen.val[0].tag, 'token');
    assert.equal(gen.val[2].tag, 'done');

    const emb = await b.embed(load.val, 'text');
    assert.equal(emb.tag, 'ok');
    assert.equal(emb.val.length, 3);
});

test('unknown funcIdx surfaces a clear error', async () => {
    const backend = new MockLlamaBackend();
    const router = makeLlamaRuntimeRouter(backend);
    await assert.rejects(
        async () => router(99, new Uint8Array()),
        /no function at slot 99/,
    );
});
