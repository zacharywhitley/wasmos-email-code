// Tests for the resolver module. Run via `node --test`.

import { test } from 'node:test';
import assert from 'node:assert/strict';

import {
    parseXetPointer,
    MemoryArtifactResolver,
    sha256Hex,
} from '../src/resolver.mjs';

test('parseXetPointer accepts lowercase hex pointer', () => {
    const hex = 'a'.repeat(64);
    assert.equal(parseXetPointer(`xet://sha256:${hex}`), hex);
});

test('parseXetPointer normalizes uppercase hex to lowercase', () => {
    const hex = 'A'.repeat(64);
    assert.equal(parseXetPointer(`xet://sha256:${hex}`), 'a'.repeat(64));
});

test('parseXetPointer rejects malformed URIs', () => {
    for (const bad of [
        '',
        'xet://',
        'xet://sha256:',
        'xet://sha256:short',
        'xet://sha256:' + 'g'.repeat(64),
        'https://example.com/x.onnx',
        null,
        undefined,
        123,
    ]) {
        assert.equal(parseXetPointer(bad), null, `should reject ${JSON.stringify(bad)}`);
    }
});

test('MemoryArtifactResolver put+resolve round-trips', async () => {
    const r = new MemoryArtifactResolver();
    const bytes = new TextEncoder().encode('hello world');
    const digest = await r.put(bytes);
    assert.equal(digest.length, 64);
    assert.ok(await r.has(digest));
    assert.ok(await r.has(`xet://sha256:${digest}`));
    const back = await r.resolve(`xet://sha256:${digest}`);
    assert.deepEqual(back, bytes);
});

test('MemoryArtifactResolver.resolve throws on unknown digest', async () => {
    const r = new MemoryArtifactResolver();
    await assert.rejects(
        () => r.resolve('xet://sha256:' + 'a'.repeat(64)),
        /no bytes for digest/,
    );
});

test('sha256Hex matches known vector', async () => {
    // sha256("hello world") = b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9
    const bytes = new TextEncoder().encode('hello world');
    const hex = await sha256Hex(bytes);
    assert.equal(
        hex,
        'b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9',
    );
});
