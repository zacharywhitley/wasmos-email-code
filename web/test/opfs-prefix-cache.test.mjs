// Regression coverage for opfs-prefix-cache.js — the JS mirror
// of cognition-llm's FsPrefixCache for the browser lane.
//
// The real thing needs OPFS (browser-only), so we exercise the
// prefix / longest-match logic + the storage-shadow bookkeeping
// against a fake in-memory storage + a mocked cognition-model-
// store surface via ESM loader tricks would be heavy — instead
// we import the pure-JS helpers (keyContentHashHex,
// sharesPrefixWith) directly and unit-test them in isolation.
// The compose flow (insert → longestPrefix → readAll) is covered
// by section-8-style browser probes.

import test from 'node:test';
import assert from 'node:assert/strict';

const MOD_URL = new URL('../src/runtime/opfs-prefix-cache.js', import.meta.url);
const { keyContentHashHex, sharesPrefixWith } = await import(MOD_URL);

function key(overrides = {}) {
    return {
        modelDigest: 'sha256:m',
        tokenizerDigest: 'sha256:t',
        engineSemver: 'test/0.1',
        precision: 'fp16',
        tokenSequence: [1, 2, 3],
        modelOptions: [],
        ...overrides,
    };
}

test('keyContentHashHex is 64 lowercase hex chars', async () => {
    const hex = await keyContentHashHex(key());
    assert.match(hex, /^[0-9a-f]{64}$/);
});

test('keyContentHashHex is deterministic across calls with same key', async () => {
    const a = await keyContentHashHex(key());
    const b = await keyContentHashHex(key());
    assert.equal(a, b);
});

test('keyContentHashHex changes on any identity-axis change', async () => {
    const base = await keyContentHashHex(key());
    assert.notEqual(base, await keyContentHashHex(key({ modelDigest: 'sha256:other' })));
    assert.notEqual(base, await keyContentHashHex(key({ tokenizerDigest: 'sha256:other' })));
    assert.notEqual(base, await keyContentHashHex(key({ engineSemver: 'other/0.1' })));
    assert.notEqual(base, await keyContentHashHex(key({ precision: 'fp32' })));
    assert.notEqual(base, await keyContentHashHex(key({ tokenSequence: [1, 2, 4] })));
    assert.notEqual(base, await keyContentHashHex(key({ modelOptions: [['n_ctx', '2048']] })));
});

test('keyContentHashHex is stable across default-value shapes', async () => {
    const explicit = await keyContentHashHex(key({ modelOptions: [] }));
    const missing = await keyContentHashHex(key({ modelOptions: undefined }));
    assert.equal(explicit, missing, 'undefined modelOptions must equal empty array');
});

test('sharesPrefixWith returns full length on identical keys', () => {
    assert.equal(sharesPrefixWith(key(), key()), 3);
});

test('sharesPrefixWith returns null on differing identity axes', () => {
    assert.equal(sharesPrefixWith(key(), key({ modelDigest: 'sha256:other' })), null);
    assert.equal(sharesPrefixWith(key(), key({ tokenizerDigest: 'sha256:other' })), null);
    assert.equal(sharesPrefixWith(key(), key({ engineSemver: 'other/0.1' })), null);
    assert.equal(sharesPrefixWith(key(), key({ precision: 'fp32' })), null);
    assert.equal(sharesPrefixWith(key(), key({ modelOptions: [['n_ctx', '2048']] })), null);
});

test('sharesPrefixWith returns matched-count when identity matches but tokens diverge', () => {
    const a = key({ tokenSequence: [1, 2, 3, 4, 5] });
    const b = key({ tokenSequence: [1, 2, 3, 9, 9] });
    assert.equal(sharesPrefixWith(a, b), 3);
});

test('sharesPrefixWith returns min-length when one is a prefix of the other', () => {
    const a = key({ tokenSequence: [1, 2, 3] });
    const b = key({ tokenSequence: [1, 2, 3, 4, 5] });
    assert.equal(sharesPrefixWith(a, b), 3);
    assert.equal(sharesPrefixWith(b, a), 3);
});

test('sharesPrefixWith returns 0 when tokens diverge at position 0', () => {
    const a = key({ tokenSequence: [1, 2, 3] });
    const b = key({ tokenSequence: [9, 2, 3] });
    assert.equal(sharesPrefixWith(a, b), 0);
});

test('sharesPrefixWith accepts empty options in either shape', () => {
    const a = key({ modelOptions: [] });
    const b = key({ modelOptions: undefined });
    // Both normalize to []; identity matches; full-token prefix.
    assert.equal(sharesPrefixWith(a, b), 3);
});
