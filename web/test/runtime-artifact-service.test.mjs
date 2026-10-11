// Regression tests for `web/src/runtime/artifact-service-impl.js` —
// the browser-lane satisfier for host:artifact-service@0.2.1 (wasmos
// ADR-0028). Wire ABI checked in isolation from any composed .wasm
// component; router-variant wiring lands with Phase 5.6 Steps 6-7
// (when composed artifacts start importing the interface).
//
// Covers: path-traversal defence (mirrors the native crate's
// FsRootBackend safe_join tests), roundtrip cache seeding, missing
// name → not-found, stream open+drain, listArtifacts snapshot shape,
// error variant tags, plus m5.6 Step 8b wasmcm-runtime router
// dispatch across all four wire slots.

import test from 'node:test';
import assert from 'node:assert/strict';

const MOD_URL = new URL('../src/runtime/artifact-service-impl.js', import.meta.url);

test('validateName rejects traversal + absolute + empty', async () => {
    const { createFetchBackend, createArtifactServiceImpl, ARTIFACT_ERROR_TAGS } =
        await import(MOD_URL);
    const backend = createFetchBackend({ baseUrl: 'http://never-called.invalid' });
    const svc = createArtifactServiceImpl(backend);

    for (const bad of ['../etc/passwd', '/absolute', 'a/./b', 'a/../b']) {
        const r = await svc.lookup(bad, '');
        assert.equal(r.tag, 'err', `expected err for ${bad}`);
        assert.equal(r.val.tag, ARTIFACT_ERROR_TAGS.INTERNAL, `tag for ${bad}`);
    }
    const empty = await svc.lookup('', '');
    assert.equal(empty.tag, 'err');
    assert.equal(empty.val.tag, ARTIFACT_ERROR_TAGS.NOT_FOUND);
});

test('prefetch-seeded lookup + read are sync-fast, no fetch()', async () => {
    const { createFetchBackend, createArtifactServiceImpl } = await import(MOD_URL);
    const payload = new Uint8Array([0xde, 0xad, 0xbe, 0xef]);
    const backend = createFetchBackend({
        baseUrl: 'http://never-called.invalid',
        prefetched: new Map([['model.bin', payload]]),
    });
    const svc = createArtifactServiceImpl(backend);
    const looked = await svc.lookup('model.bin', '');
    assert.equal(looked.tag, 'ok');
    const artifact = looked.val;
    const manifest = artifact.manifest();
    assert.equal(manifest.name, 'model.bin');
    assert.equal(manifest.size, 4n);
    assert.equal(manifest.digest, '');
    // v0.2.1 — prefetched names default to `"cache"` provenance since
    // they came from the caller's in-memory cache seed, not the wire.
    assert.equal(manifest.source, 'cache');
    const bytes = await artifact.read();
    assert.equal(bytes.tag, 'ok');
    assert.deepEqual(bytes.val, payload);
});

test('missing name over fetch surfaces as not-found', async () => {
    const { createFetchBackend, createArtifactServiceImpl, ARTIFACT_ERROR_TAGS } =
        await import(MOD_URL);
    const original = globalThis.fetch;
    globalThis.fetch = async () =>
        new Response(null, { status: 404, statusText: 'Not Found' });
    try {
        const backend = createFetchBackend({ baseUrl: 'http://stub.invalid' });
        const svc = createArtifactServiceImpl(backend);
        const r = await svc.lookup('nope.bin', '');
        assert.equal(r.tag, 'err');
        assert.equal(r.val.tag, ARTIFACT_ERROR_TAGS.NOT_FOUND);
    } finally {
        globalThis.fetch = original;
    }
});

test('backend `source` override stamps a caller-chosen provenance token', async () => {
    const { createFetchBackend, createArtifactServiceImpl } = await import(MOD_URL);
    const payload = new Uint8Array([1, 2, 3]);
    const backend = createFetchBackend({
        baseUrl: 'http://never-called.invalid',
        prefetched: new Map([['m.bin', payload]]),
        source: 'workload-manifest',
    });
    const svc = createArtifactServiceImpl(backend);
    const looked = await svc.lookup('m.bin', '');
    assert.equal(looked.tag, 'ok');
    assert.equal(looked.val.manifest().source, 'workload-manifest');
});

test('HEAD then GET populates manifest then bytes; second read uses cache', async () => {
    const { createFetchBackend, createArtifactServiceImpl } = await import(MOD_URL);
    const payload = new Uint8Array([1, 2, 3, 4, 5]);
    let fetchCalls = 0;
    const original = globalThis.fetch;
    globalThis.fetch = async (url, opts) => {
        fetchCalls++;
        if (opts && opts.method === 'HEAD') {
            return new Response(null, {
                status: 200,
                headers: {
                    'content-length': String(payload.length),
                    'content-type': 'application/octet-stream',
                },
            });
        }
        return new Response(payload.buffer.slice(0), {
            status: 200,
            headers: {
                'content-length': String(payload.length),
                'content-type': 'application/octet-stream',
            },
        });
    };
    try {
        const backend = createFetchBackend({ baseUrl: 'http://stub.invalid' });
        const svc = createArtifactServiceImpl(backend);
        const looked = await svc.lookup('m.bin', '');
        assert.equal(looked.tag, 'ok');
        assert.equal(fetchCalls, 1, 'lookup should HEAD only');
        assert.equal(looked.val.manifest().size, 5n);
        const first = await looked.val.read();
        assert.equal(first.tag, 'ok');
        assert.deepEqual(first.val, payload);
        assert.equal(fetchCalls, 2, 'first read should GET');
        const second = await looked.val.read();
        assert.equal(second.tag, 'ok');
        assert.deepEqual(second.val, payload);
        assert.equal(fetchCalls, 2, 'second read should hit cache');
    } finally {
        globalThis.fetch = original;
    }
});

test('_streamViaFetch (v0.2.1 preview) returns a ReadableStream drainable to bytes', async () => {
    const { createFetchBackend } = await import(MOD_URL);
    const payload = new Uint8Array([9, 8, 7, 6, 5]);
    const original = globalThis.fetch;
    globalThis.fetch = async () =>
        new Response(payload.buffer.slice(0), {
            status: 200,
            headers: { 'content-length': String(payload.length) },
        });
    try {
        // Retained under _streamViaFetch pending v0.2.1's `open-stream`
        // additive WIT field — see module docstring.
        const backend = createFetchBackend({ baseUrl: 'http://stub.invalid' });
        const streamRes = await backend._streamViaFetch('m.bin', '');
        assert.equal(streamRes.tag, 'ok');
        const reader = streamRes.val.getReader();
        const chunks = [];
        for (;;) {
            const { done, value } = await reader.read();
            if (done) break;
            chunks.push(value);
        }
        const total = chunks.reduce((n, c) => n + c.length, 0);
        const drained = new Uint8Array(total);
        let off = 0;
        for (const c of chunks) {
            drained.set(c, off);
            off += c.length;
        }
        assert.deepEqual(drained, payload);
    } finally {
        globalThis.fetch = original;
    }
});

test('listArtifacts returns manifest shape with size 0n + empty digest for enumerated names', async () => {
    const { createFetchBackend, createArtifactServiceImpl } = await import(MOD_URL);
    const backend = createFetchBackend({
        baseUrl: 'http://stub.invalid',
        enumerate: [
            { name: 'a.bin', contentType: 'application/octet-stream' },
            { name: 'b.bin', role: 'model' },
        ],
    });
    const svc = createArtifactServiceImpl(backend);
    const list = svc.listArtifacts();
    assert.equal(list.length, 2);
    assert.equal(list[0].name, 'a.bin');
    assert.equal(list[0].size, 0n);
    assert.equal(list[0].digest, '');
    assert.equal(list[0].contentType, 'application/octet-stream');
    assert.equal(list[1].role, 'model');
});

// ── m5.6 Step 8b — wasmcm-runtime router dispatch ────────────────────

const CODEC_URL = new URL('../src/runtime/codec.js', import.meta.url);

function decodeManifestRecord(v) {
    assert.equal(v.tag, 'record');
    const map = new Map(v.val);
    return {
        name: map.get('name').val,
        digest: map.get('digest').val,
        size: map.get('size').val,
        contentType: map.get('content-type').val, // option: {tag:'string', val:...} or null
        role: map.get('role').val,
        // v0.2.1 additive — option<string>, null when the backend
        // didn't stamp a provenance token.
        source: map.get('source').val,
    };
}

test('router: funcIdx=0 lookup mints an own<artifact> handle', async () => {
    const codec = await import(CODEC_URL);
    const { createFetchBackend, createArtifactServiceImpl, makeArtifactServiceRouter } =
        await import(MOD_URL);
    const payload = new Uint8Array([1, 2, 3]);
    const backend = createFetchBackend({
        baseUrl: 'http://never-called.invalid',
        prefetched: new Map([['m.bin', payload]]),
    });
    const impl = createArtifactServiceImpl(backend);
    const router = makeArtifactServiceRouter(impl, { codec });

    const argsFrame = codec.encodeFrame([codec.val.string('m.bin'), codec.val.string('')]);
    const resultFrame = await router(0, argsFrame);
    const decoded = codec.decodeFrame(resultFrame);
    assert.equal(decoded.length, 1);
    assert.equal(decoded[0].tag, 'result');
    assert.equal(decoded[0].val.isOk, true);
    const own = decoded[0].val.payload;
    assert.equal(own.tag, 'own');
    assert.equal(typeof own.val, 'number');
    assert.ok(own.val > 0);
});

test('router: funcIdx=0 lookup surfaces not-found variant on missing name', async () => {
    const codec = await import(CODEC_URL);
    const { createFetchBackend, createArtifactServiceImpl, makeArtifactServiceRouter } =
        await import(MOD_URL);
    const original = globalThis.fetch;
    globalThis.fetch = async () => new Response(null, { status: 404, statusText: 'Not Found' });
    try {
        const backend = createFetchBackend({ baseUrl: 'http://stub.invalid' });
        const impl = createArtifactServiceImpl(backend);
        const router = makeArtifactServiceRouter(impl, { codec });
        const argsFrame = codec.encodeFrame([codec.val.string('missing.bin'), codec.val.string('')]);
        const resultFrame = await router(0, argsFrame);
        const decoded = codec.decodeFrame(resultFrame);
        assert.equal(decoded[0].val.isOk, false);
        const err = decoded[0].val.payload;
        assert.equal(err.tag, 'variant');
        assert.equal(err.val.case, 'not-found');
        assert.equal(err.val.caseIndex, 0);
        assert.equal(err.val.payload, null);
    } finally {
        globalThis.fetch = original;
    }
});

test('router: funcIdx=0 lookup encodes internal(string) payload for path-traversal', async () => {
    const codec = await import(CODEC_URL);
    const { createFetchBackend, createArtifactServiceImpl, makeArtifactServiceRouter } =
        await import(MOD_URL);
    const backend = createFetchBackend({ baseUrl: 'http://never-called.invalid' });
    const impl = createArtifactServiceImpl(backend);
    const router = makeArtifactServiceRouter(impl, { codec });
    const argsFrame = codec.encodeFrame([codec.val.string('../etc/passwd'), codec.val.string('')]);
    const resultFrame = await router(0, argsFrame);
    const decoded = codec.decodeFrame(resultFrame);
    assert.equal(decoded[0].val.isOk, false);
    const err = decoded[0].val.payload;
    assert.equal(err.tag, 'variant');
    assert.equal(err.val.case, 'internal');
    assert.equal(err.val.caseIndex, 4);
    assert.equal(err.val.payload.tag, 'string');
    assert.match(err.val.payload.val, /normal path segments/);
});

test('router: funcIdx=2 [method]artifact.manifest returns record after lookup', async () => {
    const codec = await import(CODEC_URL);
    const { createFetchBackend, createArtifactServiceImpl, makeArtifactServiceRouter } =
        await import(MOD_URL);
    const payload = new Uint8Array([9, 8, 7, 6]);
    const backend = createFetchBackend({
        baseUrl: 'http://never-called.invalid',
        prefetched: new Map([['x.bin', payload]]),
    });
    const impl = createArtifactServiceImpl(backend);
    const router = makeArtifactServiceRouter(impl, { codec });
    // lookup → grab handle
    const lookupRes = codec.decodeFrame(
        await router(0, codec.encodeFrame([codec.val.string('x.bin'), codec.val.string('')])),
    );
    const handle = lookupRes[0].val.payload.val;
    // [method]artifact.manifest(borrow<artifact>) — arg is the handle
    const manifestRes = codec.decodeFrame(
        await router(2, codec.encodeFrame([codec.val.borrow(handle)])),
    );
    assert.equal(manifestRes.length, 1);
    const m = decodeManifestRecord(manifestRes[0]);
    assert.equal(m.name, 'x.bin');
    assert.equal(m.size, 4n);
    assert.equal(m.digest, '');
    // v0.2.1 — prefetched-seeded names get "cache" provenance across the wire.
    assert.equal(m.source.tag, 'string');
    assert.equal(m.source.val, 'cache');
});

test('router: funcIdx=3 [method]artifact.read returns list<u8> via TAG_LIST_U8_VIEW', async () => {
    const codec = await import(CODEC_URL);
    const { createFetchBackend, createArtifactServiceImpl, makeArtifactServiceRouter } =
        await import(MOD_URL);
    const payload = new Uint8Array([0xaa, 0xbb, 0xcc, 0xdd, 0xee]);
    const backend = createFetchBackend({
        baseUrl: 'http://never-called.invalid',
        prefetched: new Map([['bytes.bin', payload]]),
    });
    const impl = createArtifactServiceImpl(backend);
    const router = makeArtifactServiceRouter(impl, { codec });
    const lookupRes = codec.decodeFrame(
        await router(0, codec.encodeFrame([codec.val.string('bytes.bin'), codec.val.string('')])),
    );
    const handle = lookupRes[0].val.payload.val;
    const readRes = codec.decodeFrame(
        await router(3, codec.encodeFrame([codec.val.borrow(handle)])),
    );
    assert.equal(readRes[0].tag, 'result');
    assert.equal(readRes[0].val.isOk, true);
    const listVal = readRes[0].val.payload;
    assert.equal(listVal.tag, 'list');
    // TAG_LIST_U8_VIEW decode returns a Uint8Array directly.
    assert.ok(listVal.val instanceof Uint8Array);
    assert.deepEqual(listVal.val, payload);
});

test('router: funcIdx=1 list-artifacts returns list<manifest>', async () => {
    const codec = await import(CODEC_URL);
    const { createFetchBackend, createArtifactServiceImpl, makeArtifactServiceRouter } =
        await import(MOD_URL);
    const backend = createFetchBackend({
        baseUrl: 'http://stub.invalid',
        enumerate: [
            { name: 'a.bin', contentType: 'application/octet-stream' },
            { name: 'b.bin', role: 'model' },
        ],
    });
    const impl = createArtifactServiceImpl(backend);
    const router = makeArtifactServiceRouter(impl, { codec });
    const res = codec.decodeFrame(await router(1, codec.encodeFrame([])));
    assert.equal(res.length, 1);
    assert.equal(res[0].tag, 'list');
    const list = res[0].val;
    assert.equal(list.length, 2);
    const first = decodeManifestRecord(list[0]);
    assert.equal(first.name, 'a.bin');
    assert.equal(first.digest, '');
    assert.equal(first.size, 0n);
    // option<string> — Some('application/octet-stream') decodes to {tag:'string', val:...}
    assert.equal(first.contentType.tag, 'string');
    assert.equal(first.contentType.val, 'application/octet-stream');
    assert.equal(first.role, null); // option::none
    // v0.2.1 — enumerate entries without a per-entry `source` and no
    // backend-level default → option::none on the wire.
    assert.equal(first.source, null);
    const second = decodeManifestRecord(list[1]);
    assert.equal(second.role.val, 'model');
    assert.equal(second.source, null);
});

test('router: unknown funcIdx throws with descriptive message', async () => {
    const codec = await import(CODEC_URL);
    const { createFetchBackend, createArtifactServiceImpl, makeArtifactServiceRouter } =
        await import(MOD_URL);
    const backend = createFetchBackend({ baseUrl: 'http://never-called.invalid' });
    const impl = createArtifactServiceImpl(backend);
    const router = makeArtifactServiceRouter(impl, { codec });
    await assert.rejects(
        router(99, codec.encodeFrame([])),
        /no function at slot 99/,
    );
});

test('router: unknown handle in [method]artifact.read throws', async () => {
    const codec = await import(CODEC_URL);
    const { createFetchBackend, createArtifactServiceImpl, makeArtifactServiceRouter } =
        await import(MOD_URL);
    const backend = createFetchBackend({ baseUrl: 'http://never-called.invalid' });
    const impl = createArtifactServiceImpl(backend);
    const router = makeArtifactServiceRouter(impl, { codec });
    await assert.rejects(
        router(3, codec.encodeFrame([codec.val.borrow(0xdeadbeef)])),
        /unknown artifact handle/,
    );
});
