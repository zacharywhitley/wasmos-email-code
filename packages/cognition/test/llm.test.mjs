// Tests for the LLM API — matches the REAL WIT surface at
// crates/cognition-text-generation-component/wit/deps/tegmentum-ai/
// text-generation.wit.
//
// Run via `node --test`.

import { test } from 'node:test';
import assert from 'node:assert/strict';

import {
    generate,
    generateStream,
    chat,
    embed,
    formatMessages,
} from '../src/llm.mjs';

/** Minimal invoker that captures every invoke() call. */
class ScriptedInvoker {
    constructor(responses = {}) {
        this.calls = [];
        this.responses = responses;
    }
    async invoke(verb, params, ctx) {
        this.calls.push({ verb, params, ctx });
        const r = this.responses[verb];
        if (r === undefined) {
            throw new Error(`no scripted response for verb ${verb}`);
        }
        return typeof r === 'function' ? r(params, ctx) : r;
    }
}

const FAKE_CMP = {
    composedWasm: new Uint8Array([1, 2, 3]),
    capabilities: ['tegmentum:ai/text-generation@0.1.0'],
};

// Real WIT event shape — one `token` + terminal `done`.
const TWO_TOKEN_RESPONSE = [
    { tag: 'token', val: 'hello' },
    { tag: 'token', val: ' world' },
    { tag: 'done', val: 'stop-token' },
];

test('generate invokes the generate verb and joins tokens into text', async () => {
    const invoker = new ScriptedInvoker({ generate: TWO_TOKEN_RESPONSE });
    const r = await generate('hi', { cmp: FAKE_CMP, invoker });
    assert.equal(invoker.calls[0].verb, 'generate');
    assert.equal(invoker.calls[0].params.prompt, 'hi');
    assert.equal(r.text, 'hello world');
    assert.equal(r.finishReason, 'stop-token');
    assert.equal(r.events.length, 3);
    assert.equal(r.events[0].kind, 'token');
    assert.equal(r.events[2].kind, 'done');
});

test('generate normalizes sampling options into WIT kebab-case', async () => {
    const invoker = new ScriptedInvoker({ generate: TWO_TOKEN_RESPONSE });
    await generate('hi', {
        cmp: FAKE_CMP,
        invoker,
        options: {
            maxTokens: 32,
            temperature: 0.4,
            topP: 0.9,
            topK: 40,
            seed: 42,
            stopSequences: ['\n\n'],
        },
    });
    const opts = invoker.calls[0].params.options;
    assert.equal(opts['max-tokens'], 32);
    assert.equal(opts.temperature, 0.4);
    assert.equal(opts['top-p'], 0.9);
    assert.equal(opts['top-k'], 40);
    assert.equal(opts.seed, 42n, 'seed becomes BigInt for WIT u64');
    assert.deepEqual(opts['stop-sequences'], ['\n\n']);
});

test('generate omitted options become null (WIT option<T>)', async () => {
    const invoker = new ScriptedInvoker({ generate: TWO_TOKEN_RESPONSE });
    await generate('hi', { cmp: FAKE_CMP, invoker });
    const opts = invoker.calls[0].params.options;
    assert.equal(opts['max-tokens'], null);
    assert.equal(opts.temperature, null);
    assert.equal(opts.seed, null);
});

test('generateStream yields each event as it comes off the list', async () => {
    const invoker = new ScriptedInvoker({ generate: TWO_TOKEN_RESPONSE });
    const seen = [];
    for await (const ev of generateStream('hi', { cmp: FAKE_CMP, invoker })) {
        seen.push(ev);
    }
    assert.equal(seen.length, 3);
    assert.deepEqual(seen[0], { kind: 'token', text: 'hello' });
    assert.deepEqual(seen[2], { kind: 'done', reason: 'stop-token' });
});

test('chat formats messages into a prompt then calls generate', async () => {
    const invoker = new ScriptedInvoker({ generate: TWO_TOKEN_RESPONSE });
    await chat(
        [
            { role: 'system', content: 'you are helpful' },
            { role: 'user', content: 'hello' },
        ],
        { cmp: FAKE_CMP, invoker },
    );
    const p = invoker.calls[0].params.prompt;
    assert.match(p, /<\|system\|>/);
    assert.match(p, /you are helpful/);
    assert.match(p, /<\|user\|>/);
    assert.match(p, /<\|assistant\|>/);
});

test('formatMessages emits role-tagged concatenation', () => {
    const out = formatMessages([
        { role: 'system', content: 'sys' },
        { role: 'user', content: 'usr' },
    ]);
    assert.equal(out, '<|system|>\nsys\n<|user|>\nusr\n<|assistant|>\n');
});

test('formatMessages rejects a non-array or malformed message', () => {
    assert.throws(() => formatMessages(null), /must be an array/);
    assert.throws(
        () => formatMessages([{ content: 'no role' }]),
        /invalid message/,
    );
});

test('embed invokes the embed verb with text and returns Float32Array', async () => {
    const invoker = new ScriptedInvoker({
        embed: [0.1, 0.2, 0.3, 0.4],
    });
    const v = await embed('hello', { cmp: FAKE_CMP, invoker });
    assert.ok(v instanceof Float32Array);
    assert.equal(v.length, 4);
    assert.equal(invoker.calls[0].verb, 'embed');
    assert.equal(invoker.calls[0].params.text, 'hello');
});

test('embed accepts a Float32Array return verbatim', async () => {
    const invoker = new ScriptedInvoker({
        embed: new Float32Array([1, 2, 3]),
    });
    const v = await embed('hi', { cmp: FAKE_CMP, invoker });
    assert.ok(v instanceof Float32Array);
    assert.equal(v.length, 3);
});

test('embed unwraps { vector: [...] } for codecs that box the list', async () => {
    const invoker = new ScriptedInvoker({
        embed: { vector: [7, 8, 9] },
    });
    const v = await embed('hi', { cmp: FAKE_CMP, invoker });
    assert.deepEqual(Array.from(v), [7, 8, 9]);
});

test('embed rejects an unexpected shape', async () => {
    const invoker = new ScriptedInvoker({ embed: 'not an array' });
    await assert.rejects(
        () => embed('hi', { cmp: FAKE_CMP, invoker }),
        /unexpected wasm return shape/,
    );
});

test('generate rejects when cmp / invoker missing', async () => {
    await assert.rejects(
        () => generate('hi', { invoker: new ScriptedInvoker({}) }),
        /args\.cmp required/,
    );
    await assert.rejects(
        () => generate('hi', { cmp: FAKE_CMP }),
        /args\.invoker required/,
    );
});

test('generate propagates an error event from the WIT list', async () => {
    const invoker = new ScriptedInvoker({
        generate: [
            { tag: 'token', val: 'partial' },
            { tag: 'error', val: 'backend timeout' },
        ],
    });
    const r = await generate('hi', { cmp: FAKE_CMP, invoker });
    // Errors don't set finishReason (only `done` does).
    assert.equal(r.finishReason, null);
    assert.equal(r.text, 'partial');
    assert.equal(r.events[1].kind, 'error');
    assert.equal(r.events[1].message, 'backend timeout');
});

test('generate accepts the alternate variant shape { token: "..." }', async () => {
    // Some codecs emit variants as { <case>: <val> } rather than
    // { tag, val }.  Both must round-trip.
    const invoker = new ScriptedInvoker({
        generate: [
            { token: 'a' },
            { token: 'b' },
            { done: 'max-tokens' },
        ],
    });
    const r = await generate('x', { cmp: FAKE_CMP, invoker });
    assert.equal(r.text, 'ab');
    assert.equal(r.finishReason, 'max-tokens');
});
