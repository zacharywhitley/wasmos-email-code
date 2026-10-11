// Regression test for the cognition-model-store wrapper contract that
// xet-model-fetch (commit ea87033) depends on.
//
// The wasm-bindgen surface has three shapes that got misused in the
// pre-fix wrapper — this test locks them in:
//
//   * `Artifact.digest` / `Artifact.size` are GETTERS (not methods).
//     The wrapper snapshots them upfront to a POJO so the underlying
//     handle can GC without invalidating the returned values.
//   * `Artifact.readAll()` is camelCase (not snake_case).
//   * `Cognition.resolve(model_ref, constraints)` takes a String
//     parseable as `ModelRef` (`model://ns/name[@rev]`), not an
//     object.  `formatModelRef` in the wrapper converts before crossing
//     the boundary.
//
// The full xet-model-fetch orchestration (HF tree lookup → manifest
// registration → resolve loop) touches the real wasm store, which
// needs OPFS — browser-only.  That path is covered by the browser
// panel + the cognition-store-demo.html live probe; here we lock down
// the wrapper contract so panels stay wired correctly.

import test from 'node:test';
import assert from 'node:assert/strict';
import crypto from 'node:crypto';

const STORE_URL = new URL('../src/runtime/cognition-model-store.js', import.meta.url);

function hexSha256(bytes) {
    return crypto.createHash('sha256').update(bytes).digest('hex');
}

// Mirrors the wasm-bindgen surface the wrapper consults — getters on
// digest/size, camelCase readAll, string-only resolve.
function makeFakeStoreHandle({ blobs = new Map(), onResolve, onRegister, onPut } = {}) {
    const inner = {
        setHfToken: () => {},
        requireCertification: () => {},
        clearCertification: () => {},
        putBytes: async (bytes) => {
            const sha = hexSha256(bytes);
            const digest = `sha256:${sha}`;
            blobs.set(`__put__:${digest}`, bytes);
            if (onPut) onPut(digest, bytes);
            return digest;
        },
        registerManifest: async (manifest) => {
            if (onRegister) onRegister(manifest);
        },
        resolve: async (refStr, constraints) => {
            assert.equal(typeof refStr, 'string', 'resolve requires string ref');
            if (onResolve) onResolve(refStr, constraints);
            const key = `${refStr}::${constraints?.runtime ?? '*'}`;
            const bytes = blobs.get(key);
            if (!bytes) throw new Error(`fake store missing bytes for ${key}`);
            const sha = hexSha256(bytes);
            return {
                get digest() { return `sha256:${sha}`; },
                get size() { return BigInt(bytes.length); },
                readAll: async () => bytes,
            };
        },
        readAllByDigest: async (digest) => {
            for (const bytes of blobs.values()) {
                if (`sha256:${hexSha256(bytes)}` === digest) return bytes;
            }
            throw new Error(`no object for ${digest}`);
        },
        clearCache: async () => { blobs.clear(); },
    };
    return { namespace: 'test-ns', inner };
}

test('formatModelRef stringifies per ModelRef::from_str', async () => {
    const { formatModelRef } = await import(STORE_URL);
    assert.equal(formatModelRef({ namespace: 'a', name: 'b' }), 'model://a/b');
    assert.equal(formatModelRef({ namespace: 'a', name: 'b', revision: 'main' }), 'model://a/b@main');
    assert.equal(formatModelRef('model://x/y@z'), 'model://x/y@z');
    assert.throws(() => formatModelRef({ namespace: 'a' }), /requires \{namespace, name\}/);
    assert.throws(() => formatModelRef({ name: 'b' }), /requires \{namespace, name\}/);
});

test('resolveModel snapshots digest+size + wraps readAll', async () => {
    const { resolveModel } = await import(STORE_URL);
    const bytes = new Uint8Array([1, 2, 3, 4, 5]);
    const sha = hexSha256(bytes);
    const store = makeFakeStoreHandle({
        blobs: new Map([['model://demo/hello@v1::any', bytes]]),
    });
    const out = await resolveModel({
        store,
        modelRef: { namespace: 'demo', name: 'hello', revision: 'v1' },
        constraints: { runtime: 'any' },
    });
    assert.equal(out.digest, `sha256:${sha}`);
    assert.equal(out.size, BigInt(bytes.length));
    assert.deepEqual(await out.readAll(), bytes);
});

test('resolveModel forwards a pre-formatted string modelRef', async () => {
    const { resolveModel } = await import(STORE_URL);
    const bytes = new Uint8Array([9]);
    const store = makeFakeStoreHandle({
        blobs: new Map([['model://a/b@main::onnx', bytes]]),
    });
    const out = await resolveModel({
        store,
        modelRef: 'model://a/b@main',
        constraints: { runtime: 'onnx' },
    });
    assert.equal(out.size, 1n);
});

test('resolveModel passes the parsed ref string to wasm-bindgen', async () => {
    const { resolveModel } = await import(STORE_URL);
    const bytes = new Uint8Array([42]);
    let seenRef = null;
    const store = makeFakeStoreHandle({
        blobs: new Map([['model://intfloat/e5-small-v2@main::onnx', bytes]]),
        onResolve: (ref) => { seenRef = ref; },
    });
    await resolveModel({
        store,
        modelRef: { namespace: 'intfloat', name: 'e5-small-v2', revision: 'main' },
        constraints: { runtime: 'onnx' },
    });
    assert.equal(seenRef, 'model://intfloat/e5-small-v2@main');
});

test('readByDigestOrNull returns null on miss', async () => {
    const { readByDigestOrNull } = await import(STORE_URL);
    const store = makeFakeStoreHandle();
    assert.equal(await readByDigestOrNull(store, 'sha256:deadbeef'), null);
});

test('readByDigestOrNull returns bytes on hit', async () => {
    const { readByDigestOrNull } = await import(STORE_URL);
    const bytes = new Uint8Array([7, 8, 9]);
    const sha = hexSha256(bytes);
    const store = makeFakeStoreHandle({
        blobs: new Map([['model://x/y@z::any', bytes]]),
    });
    assert.deepEqual(await readByDigestOrNull(store, `sha256:${sha}`), bytes);
});

test('putBytes forwards bytes + returns digest', async () => {
    const { putBytes } = await import(STORE_URL);
    const bytes = new Uint8Array([10, 20, 30]);
    let seenBytes = null;
    const store = makeFakeStoreHandle({
        onPut: (_digest, b) => { seenBytes = b; },
    });
    const digest = await putBytes(store, bytes);
    assert.match(digest, /^sha256:[0-9a-f]{64}$/, 'digest shape');
    assert.deepEqual(seenBytes, bytes);
});

test('putBytes + readByDigestOrNull round-trips via fake store', async () => {
    const { putBytes, readByDigestOrNull } = await import(STORE_URL);
    const bytes = new Uint8Array([1, 1, 2, 3, 5, 8, 13]);
    const store = makeFakeStoreHandle();
    const digest = await putBytes(store, bytes);
    assert.deepEqual(await readByDigestOrNull(store, digest), bytes);
});
