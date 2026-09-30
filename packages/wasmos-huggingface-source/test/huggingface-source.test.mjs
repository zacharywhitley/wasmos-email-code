// Unit tests for @tegmentum/wasmos-huggingface-source.
//
// The tests inject a fake `fetch` through the source's constructor
// so no network calls happen.  Real network integration is exercised
// by consumers (cognition's fetchModelViaXet) against live HF.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import crypto from 'node:crypto';
import { HuggingFaceSource, createHuggingFaceSource } from '../dist/index.js';

function sha256Hex(bytes) {
    return crypto.createHash('sha256').update(bytes).digest('hex');
}

/** Build a fake fetch that returns canned responses per URL. */
function makeFakeFetch(responses) {
    return async (url) => {
        const canned = responses[url];
        if (!canned) throw new Error(`fake fetch: no canned response for ${url}`);
        const { status = 200, body } = canned;
        return {
            ok: status >= 200 && status < 300,
            status,
            statusText: status === 200 ? 'OK' : 'Error',
            async json() { return typeof body === 'string' ? JSON.parse(body) : body; },
            async arrayBuffer() {
                if (body instanceof Uint8Array) {
                    return body.buffer.slice(body.byteOffset, body.byteOffset + body.byteLength);
                }
                return new TextEncoder().encode(String(body)).buffer;
            },
        };
    };
}

test('HuggingFaceSource: resolveUrl builds the canonical file path', () => {
    const src = createHuggingFaceSource();
    assert.equal(
        src.resolveUrl('Xenova/gpt2', 'main', 'tokenizer.json'),
        'https://huggingface.co/Xenova/gpt2/resolve/main/tokenizer.json',
    );
});

test('HuggingFaceSource: resolveUrl honors custom baseUrl (mirror)', () => {
    const src = createHuggingFaceSource({ baseUrl: 'https://hf-mirror.internal' });
    assert.equal(
        src.resolveUrl('foo/bar', 'v1', 'model.onnx'),
        'https://hf-mirror.internal/foo/bar/resolve/v1/model.onnx',
    );
});

test('HuggingFaceSource: getTree returns file entries keyed by path', async () => {
    const src = new HuggingFaceSource({
        fetch: makeFakeFetch({
            'https://huggingface.co/api/models/foo/bar/tree/main?recursive=true': {
                body: [
                    { path: 'model.onnx', type: 'file', size: 1024, lfs: { oid: 'sha256:abc', size: 1024 } },
                    { path: 'tokenizer.json', type: 'file', size: 100 },
                    { path: 'sub', type: 'directory' },
                ],
            },
        }),
    });
    const tree = await src.getTree('foo/bar', 'main');
    assert.equal(tree.size, 2, 'directories are filtered out');
    assert.ok(tree.has('model.onnx'));
    assert.ok(tree.has('tokenizer.json'));
    assert.ok(!tree.has('sub'));
});

test('HuggingFaceSource: getTree caches per (repo, revision)', async () => {
    let fetchCount = 0;
    const src = new HuggingFaceSource({
        fetch: async (url) => {
            fetchCount++;
            return {
                ok: true,
                status: 200,
                async json() { return []; },
                async arrayBuffer() { return new ArrayBuffer(0); },
            };
        },
    });
    await src.getTree('foo/bar', 'main');
    await src.getTree('foo/bar', 'main');
    await src.getTree('foo/bar', 'main');
    assert.equal(fetchCount, 1);
});

test('HuggingFaceSource: getTree rejects on HTTP error', async () => {
    const src = new HuggingFaceSource({
        fetch: async () => ({ ok: false, status: 404, statusText: 'Not Found' }),
    });
    await assert.rejects(
        () => src.getTree('nonexistent/repo', 'main'),
        /HF tree.*404/,
    );
});

test('HuggingFaceSource: getArtifactMeta returns LFS oid verbatim for LFS files', async () => {
    const src = new HuggingFaceSource({ fetch: makeFakeFetch({}) });
    const tree = new Map([
        ['model.onnx', {
            path: 'model.onnx',
            type: 'file',
            size: 1024,
            lfs: { oid: 'sha256:abcdef1234', size: 1024 },
        }],
    ]);
    const meta = await src.getArtifactMeta(tree, 'foo/bar', 'main', 'model.onnx');
    assert.equal(meta.sha256, 'abcdef1234');
    assert.equal(meta.size, 1024);
    assert.equal(meta.prefetched, null);
});

test('HuggingFaceSource: getArtifactMeta strips sha256: prefix from LFS oid', async () => {
    const src = new HuggingFaceSource({ fetch: makeFakeFetch({}) });
    const tree = new Map([
        ['x.bin', {
            path: 'x.bin',
            type: 'file',
            lfs: { oid: 'sha256:deadbeef', size: 8 },
        }],
    ]);
    const meta = await src.getArtifactMeta(tree, 'r', 'main', 'x.bin');
    assert.equal(meta.sha256, 'deadbeef');
});

test('HuggingFaceSource: getArtifactMeta fetch+hashes non-LFS files locally', async () => {
    const bytes = new TextEncoder().encode('{"vocab":"tokens"}');
    const src = new HuggingFaceSource({
        fetch: makeFakeFetch({
            'https://huggingface.co/foo/bar/resolve/main/tokenizer.json': { body: bytes },
        }),
    });
    const tree = new Map([
        ['tokenizer.json', { path: 'tokenizer.json', type: 'file', size: bytes.length }],
    ]);
    const meta = await src.getArtifactMeta(tree, 'foo/bar', 'main', 'tokenizer.json');
    assert.equal(meta.sha256, sha256Hex(bytes));
    assert.equal(meta.size, bytes.length);
    assert.ok(meta.prefetched instanceof Uint8Array);
    assert.deepEqual(Array.from(meta.prefetched), Array.from(bytes));
});

test('HuggingFaceSource: getArtifactMeta throws when path is missing from tree', async () => {
    const src = new HuggingFaceSource({ fetch: makeFakeFetch({}) });
    const tree = new Map();
    await assert.rejects(
        () => src.getArtifactMeta(tree, 'r', 'main', 'missing.bin'),
        /missing file: missing\.bin/,
    );
});

test('HuggingFaceSource: fetchAndVerify passes when bytes match declared sha256', async () => {
    const bytes = new TextEncoder().encode('canonical content');
    const src = new HuggingFaceSource({
        fetch: makeFakeFetch({
            'https://huggingface.co/foo/bar/resolve/main/f.bin': { body: bytes },
        }),
    });
    const got = await src.fetchAndVerify('foo/bar', 'main', 'f.bin', sha256Hex(bytes));
    assert.deepEqual(Array.from(got), Array.from(bytes));
});

test('HuggingFaceSource: fetchAndVerify rejects mismatch with wasmos-deployment-boot ShimError', async () => {
    const bytes = new TextEncoder().encode('actual bytes');
    const wrongHex = sha256Hex(new TextEncoder().encode('different bytes'));
    const src = new HuggingFaceSource({
        fetch: makeFakeFetch({
            'https://huggingface.co/foo/bar/resolve/main/f.bin': { body: bytes },
        }),
    });
    await assert.rejects(
        () => src.fetchAndVerify('foo/bar', 'main', 'f.bin', wrongHex),
        (err) => err.tag === 'configuration-invalid' && /digest mismatch/i.test(err.message),
    );
});

test('HuggingFaceSource: fetchAndVerify skips verify when expected digest is falsy', async () => {
    const bytes = new TextEncoder().encode('unverified but returned');
    const src = new HuggingFaceSource({
        fetch: makeFakeFetch({
            'https://huggingface.co/foo/bar/resolve/main/f.bin': { body: bytes },
        }),
    });
    const got = await src.fetchAndVerify('foo/bar', 'main', 'f.bin', undefined);
    assert.deepEqual(Array.from(got), Array.from(bytes));
});

test('HuggingFaceSource: fetchAndVerify rejects on HTTP error', async () => {
    const src = new HuggingFaceSource({
        fetch: async () => ({ ok: false, status: 500, statusText: 'Server Error' }),
    });
    await assert.rejects(
        () => src.fetchAndVerify('foo/bar', 'main', 'f.bin'),
        /500/,
    );
});
