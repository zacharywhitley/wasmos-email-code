// Tests for the artifact-source JS guest wrapper — see
// packages/cognition/src/artifact-source.mjs.  Every method
// shape matches the cognition:artifact-source@1.0.0 WIT (see
// wit/deps/cognition-artifact-source/artifact-source.wit).

import { test } from 'node:test';
import assert from 'node:assert/strict';

import {
    ArtifactSourceError,
    InMemoryArtifactSource,
    BlobArtifactSource,
    makeArtifactSourceRegistry,
    dispatchArtifactSourceCall,
    makeArtifactSourceRouter,
    ARTIFACT_SOURCE_INTERFACE_NAME,
    ARTIFACT_SOURCE_NUM_FUNCS,
} from '../src/artifact-source.mjs';

const HELLO = new Uint8Array([0x68, 0x65, 0x6c, 0x6c, 0x6f]);

test('InMemoryArtifactSource: len returns bigint of byte length', () => {
    const src = new InMemoryArtifactSource(HELLO, 'sha256:abc');
    assert.equal(src.len(), 5n);
});

test('InMemoryArtifactSource: readAll returns exact bytes', () => {
    const src = new InMemoryArtifactSource(HELLO, 'sha256:abc');
    const out = src.readAll();
    assert.deepEqual(Array.from(out), Array.from(HELLO));
});

test('InMemoryArtifactSource: readRange slices correctly', () => {
    const src = new InMemoryArtifactSource(HELLO, 'x');
    const out = src.readRange(1n, 3n);
    assert.deepEqual(Array.from(out), [0x65, 0x6c, 0x6c]);
});

test('InMemoryArtifactSource: readRange accepts number args', () => {
    const src = new InMemoryArtifactSource(HELLO, 'x');
    const out = src.readRange(0, 2);
    assert.deepEqual(Array.from(out), [0x68, 0x65]);
});

test('InMemoryArtifactSource: identity returns constructor arg', () => {
    const src = new InMemoryArtifactSource(HELLO, 'teg:artifact/foo@sha256:abc');
    assert.equal(src.identity(), 'teg:artifact/foo@sha256:abc');
});

test('InMemoryArtifactSource: readRange overflow throws out-of-range', () => {
    const src = new InMemoryArtifactSource(HELLO, 'x');
    assert.throws(
        () => src.readRange(3n, 10n),
        (err) => err instanceof ArtifactSourceError && err.kind === 'out-of-range'
                 && err.detail.total === 5n && err.detail.offset === 3n && err.detail.length === 10n,
    );
});

test('InMemoryArtifactSource: negative offset throws out-of-range', () => {
    const src = new InMemoryArtifactSource(HELLO, 'x');
    assert.throws(
        () => src.readRange(-1, 1),
        (err) => err instanceof ArtifactSourceError && err.kind === 'out-of-range',
    );
});

test('InMemoryArtifactSource: rejects non-Uint8Array', () => {
    assert.throws(() => new InMemoryArtifactSource([1, 2, 3], 'x'));
});

test('ArtifactSourceError: carries kind + detail + readable message', () => {
    const err = new ArtifactSourceError('digest-mismatch', {
        expected: 'sha256:aaa', actual: 'sha256:bbb',
    });
    assert.equal(err.kind, 'digest-mismatch');
    assert.equal(err.detail.expected, 'sha256:aaa');
    assert.match(err.message, /digest-mismatch/);
});

test('ArtifactSourceError: io-error formats string detail', () => {
    const err = new ArtifactSourceError('io-error', 'disk went away');
    assert.match(err.message, /disk went away/);
});

test('registry: register + get round-trips', () => {
    const reg = makeArtifactSourceRegistry();
    const h = reg.register(new InMemoryArtifactSource(HELLO, 'x'));
    assert.equal(typeof h, 'number');
    assert.ok(h >= 1);
    assert.equal(reg.get(h).identity(), 'x');
    assert.equal(reg.size(), 1);
});

test('registry: distinct handles for distinct sources', () => {
    const reg = makeArtifactSourceRegistry();
    const h1 = reg.register(new InMemoryArtifactSource(HELLO, 'a'));
    const h2 = reg.register(new InMemoryArtifactSource(HELLO, 'b'));
    assert.notEqual(h1, h2);
    assert.equal(reg.get(h1).identity(), 'a');
    assert.equal(reg.get(h2).identity(), 'b');
});

test('registry: drop removes the entry', () => {
    const reg = makeArtifactSourceRegistry();
    const h = reg.register(new InMemoryArtifactSource(HELLO, 'x'));
    assert.equal(reg.drop(h), true);
    assert.equal(reg.get(h), undefined);
    assert.equal(reg.drop(h), false);
    assert.equal(reg.size(), 0);
});

test('registry: register rejects a bad impl', () => {
    const reg = makeArtifactSourceRegistry();
    assert.throws(() => reg.register({}));
    assert.throws(() => reg.register(null));
});

test('dispatch: len returns bigint through the registry', async () => {
    const reg = makeArtifactSourceRegistry();
    const h = reg.register(new InMemoryArtifactSource(HELLO, 'x'));
    assert.equal(await dispatchArtifactSourceCall(reg, h, 'len', []), 5n);
});

test('dispatch: read-range returns the sliced bytes', async () => {
    const reg = makeArtifactSourceRegistry();
    const h = reg.register(new InMemoryArtifactSource(HELLO, 'x'));
    const out = await dispatchArtifactSourceCall(reg, h, 'read-range', [1n, 2n]);
    assert.deepEqual(Array.from(out), [0x65, 0x6c]);
});

test('dispatch: read-all returns all bytes', async () => {
    const reg = makeArtifactSourceRegistry();
    const h = reg.register(new InMemoryArtifactSource(HELLO, 'x'));
    const out = await dispatchArtifactSourceCall(reg, h, 'read-all', []);
    assert.deepEqual(Array.from(out), Array.from(HELLO));
});

test('dispatch: identity returns the identity string', async () => {
    const reg = makeArtifactSourceRegistry();
    const h = reg.register(new InMemoryArtifactSource(HELLO, 'model://x'));
    assert.equal(await dispatchArtifactSourceCall(reg, h, 'identity', []), 'model://x');
});

test('dispatch: unknown handle raises', async () => {
    const reg = makeArtifactSourceRegistry();
    await assert.rejects(
        () => dispatchArtifactSourceCall(reg, 999, 'len', []),
        /no such handle/,
    );
});

test('dispatch: unknown method raises', async () => {
    const reg = makeArtifactSourceRegistry();
    const h = reg.register(new InMemoryArtifactSource(HELLO, 'x'));
    await assert.rejects(
        () => dispatchArtifactSourceCall(reg, h, 'no-such-method', []),
        /unknown method/,
    );
});

test('dispatch: read-range out-of-range propagates ArtifactSourceError', async () => {
    const reg = makeArtifactSourceRegistry();
    const h = reg.register(new InMemoryArtifactSource(HELLO, 'x'));
    await assert.rejects(
        () => dispatchArtifactSourceCall(reg, h, 'read-range', [10n, 5n]),
        (err) => err instanceof ArtifactSourceError && err.kind === 'out-of-range',
    );
});

test('dispatch: awaits async impl', async () => {
    const asyncSrc = {
        len: async () => 3n,
        readRange: async (_o, _l) => new Uint8Array([1, 2]),
        readAll: async () => new Uint8Array([1, 2, 3]),
        identity: () => 'async',
    };
    const reg = makeArtifactSourceRegistry();
    const h = reg.register(asyncSrc);
    assert.equal(await dispatchArtifactSourceCall(reg, h, 'len', []), 3n);
    const out = await dispatchArtifactSourceCall(reg, h, 'read-range', [0n, 2n]);
    assert.deepEqual(Array.from(out), [1, 2]);
});

// Blob-based impl: only runs where Blob is available (node
// 18+ has it via undici; older setups skip cleanly).
test('BlobArtifactSource: len / readAll / readRange work with a Blob', { skip: typeof Blob === 'undefined' }, async () => {
    const blob = new Blob([HELLO]);
    const src = new BlobArtifactSource(blob, 'blob-id');
    assert.equal(src.len(), 5n);
    const all = await src.readAll();
    assert.deepEqual(Array.from(all), Array.from(HELLO));
    const slice = await src.readRange(1n, 2n);
    assert.deepEqual(Array.from(slice), [0x65, 0x6c]);
    assert.equal(src.identity(), 'blob-id');
});

test('BlobArtifactSource: out-of-range throws ArtifactSourceError', { skip: typeof Blob === 'undefined' }, async () => {
    const blob = new Blob([HELLO]);
    const src = new BlobArtifactSource(blob, 'blob-id');
    await assert.rejects(
        () => src.readRange(4n, 10n),
        (err) => err instanceof ArtifactSourceError && err.kind === 'out-of-range',
    );
});

// -----------------------------------------------------------
// makeArtifactSourceRouter — wire-frame codec tests
// -----------------------------------------------------------
//
// The router is generic over any codec that speaks the
// `{ encodeFrame, decodeFrame, val }` shape.  We inject a
// tag-recording stub codec so the tests observe exactly which
// val.* constructors the router calls without needing the
// real web/src/runtime/codec.js's binary wire encoding.

function makeStubCodec() {
    const calls = [];
    const val = {
        bool: (v) => ({ tag: 'bool', val: !!v }),
        u8: (v) => ({ tag: 'u8', val: v & 0xff }),
        u32: (v) => ({ tag: 'u32', val: v >>> 0 }),
        u64: (v) => ({ tag: 'u64', val: typeof v === 'bigint' ? v : BigInt(v) }),
        string: (v) => ({ tag: 'string', val: String(v) }),
        list: (items) => ({ tag: 'list', val: items }),
        listU8: (bytes) => ({ tag: 'list', val: bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes) }),
        record: (fields) => ({ tag: 'record', val: fields }),
        ok: (payload = null) => ({ tag: 'result', val: { isOk: true, payload } }),
        err: (payload = null) => ({ tag: 'result', val: { isOk: false, payload } }),
        variant: (caseName, caseIndex, payload = null) => ({
            tag: 'variant',
            val: { case: caseName, caseIndex, payload },
        }),
        own: (h) => ({ tag: 'own', val: h >>> 0 }),
        borrow: (h) => ({ tag: 'borrow', val: h >>> 0 }),
    };
    return {
        calls,
        val,
        // Encode = wrap into a { __frame: [values] } bag we can
        // inspect from the tests without going through the real
        // binary wire.  The router treats the return as opaque so
        // the shape doesn't matter to it.
        encodeFrame(values) {
            calls.push({ kind: 'encodeFrame', values });
            return { __frame: values };
        },
        // Decode = take a bag we handed in via the router's arg
        // frame and pull the values back out.
        decodeFrame(argsFrame) {
            calls.push({ kind: 'decodeFrame', argsFrame });
            return argsFrame?.__frame ?? [];
        },
    };
}

/** Build an "arg frame" the stub codec understands — the router
 *  itself never inspects the arg-frame shape, so any object with
 *  the values under `__frame` works. */
function stubArgFrame(values) {
    return { __frame: values };
}

test('makeArtifactSourceRouter: exposes canonical interface metadata', () => {
    assert.equal(ARTIFACT_SOURCE_NUM_FUNCS, 4);
    assert.equal(ARTIFACT_SOURCE_INTERFACE_NAME, 'cognition:artifact-source/artifact-source@1.0.0');
});

test('makeArtifactSourceRouter: rejects missing registry', () => {
    const codec = makeStubCodec();
    assert.throws(() => makeArtifactSourceRouter({ codec }));
    assert.throws(() => makeArtifactSourceRouter({ registry: null, codec }));
});

test('makeArtifactSourceRouter: rejects missing codec', () => {
    const reg = makeArtifactSourceRegistry();
    assert.throws(() => makeArtifactSourceRouter({ registry: reg }));
    assert.throws(() => makeArtifactSourceRouter({ registry: reg, codec: {} }));
});

test('makeArtifactSourceRouter: len at slot 0 dispatches to registry impl', async () => {
    const codec = makeStubCodec();
    const reg = makeArtifactSourceRegistry();
    const h = reg.register(new InMemoryArtifactSource(HELLO, 'x'));
    const router = makeArtifactSourceRouter({ registry: reg, codec });
    const frame = await router(0, stubArgFrame([codec.val.borrow(h)]));
    assert.deepEqual(frame.__frame, [{ tag: 'u64', val: 5n }]);
});

test('makeArtifactSourceRouter: identity at slot 3 returns a string frame', async () => {
    const codec = makeStubCodec();
    const reg = makeArtifactSourceRegistry();
    const h = reg.register(new InMemoryArtifactSource(HELLO, 'model://alpha@sha256:abc'));
    const router = makeArtifactSourceRouter({ registry: reg, codec });
    const frame = await router(3, stubArgFrame([codec.val.borrow(h)]));
    assert.deepEqual(frame.__frame, [{ tag: 'string', val: 'model://alpha@sha256:abc' }]);
});

test('makeArtifactSourceRouter: read-range at slot 1 returns result::ok(list<u8>)', async () => {
    const codec = makeStubCodec();
    const reg = makeArtifactSourceRegistry();
    const h = reg.register(new InMemoryArtifactSource(HELLO, 'x'));
    const router = makeArtifactSourceRouter({ registry: reg, codec });
    const frame = await router(1, stubArgFrame([
        codec.val.borrow(h),
        codec.val.u64(1),
        codec.val.u64(3),
    ]));
    const [ret] = frame.__frame;
    assert.equal(ret.tag, 'result');
    assert.equal(ret.val.isOk, true);
    assert.equal(ret.val.payload.tag, 'list');
    assert.deepEqual(Array.from(ret.val.payload.val), [0x65, 0x6c, 0x6c]);
});

test('makeArtifactSourceRouter: read-all at slot 2 returns result::ok(list<u8>)', async () => {
    const codec = makeStubCodec();
    const reg = makeArtifactSourceRegistry();
    const h = reg.register(new InMemoryArtifactSource(HELLO, 'x'));
    const router = makeArtifactSourceRouter({ registry: reg, codec });
    const frame = await router(2, stubArgFrame([codec.val.borrow(h)]));
    const [ret] = frame.__frame;
    assert.equal(ret.val.isOk, true);
    assert.deepEqual(Array.from(ret.val.payload.val), Array.from(HELLO));
});

test('makeArtifactSourceRouter: read-range out-of-range lowers to err variant with record detail', async () => {
    const codec = makeStubCodec();
    const reg = makeArtifactSourceRegistry();
    const h = reg.register(new InMemoryArtifactSource(HELLO, 'x'));
    const router = makeArtifactSourceRouter({ registry: reg, codec });
    const frame = await router(1, stubArgFrame([
        codec.val.borrow(h),
        codec.val.u64(10),
        codec.val.u64(5),
    ]));
    const [ret] = frame.__frame;
    assert.equal(ret.tag, 'result');
    assert.equal(ret.val.isOk, false);
    assert.equal(ret.val.payload.tag, 'variant');
    assert.equal(ret.val.payload.val.case, 'out-of-range');
    assert.equal(ret.val.payload.val.caseIndex, 0);
    const detailFields = ret.val.payload.val.payload.val;
    // record fields: offset / length / total, each u64
    const asMap = Object.fromEntries(detailFields.map(([k, v]) => [k, v.val]));
    assert.equal(asMap.offset, 10n);
    assert.equal(asMap.length, 5n);
    assert.equal(asMap.total, 5n);
});

test('makeArtifactSourceRouter: read-all io-error from impl lowers to err variant', async () => {
    const codec = makeStubCodec();
    const reg = makeArtifactSourceRegistry();
    const brokenSrc = {
        len: () => 5n,
        readRange: () => { throw new ArtifactSourceError('io-error', 'disk went away'); },
        readAll: () => { throw new ArtifactSourceError('io-error', 'disk went away'); },
        identity: () => 'broken',
    };
    const h = reg.register(brokenSrc);
    const router = makeArtifactSourceRouter({ registry: reg, codec });
    const frame = await router(2, stubArgFrame([codec.val.borrow(h)]));
    const [ret] = frame.__frame;
    assert.equal(ret.val.isOk, false);
    assert.equal(ret.val.payload.val.case, 'io-error');
    assert.equal(ret.val.payload.val.caseIndex, 1);
    assert.equal(ret.val.payload.val.payload.val, 'disk went away');
});

test('makeArtifactSourceRouter: read-range digest-mismatch lowers with expected/actual record', async () => {
    const codec = makeStubCodec();
    const reg = makeArtifactSourceRegistry();
    const brokenSrc = {
        len: () => 5n,
        readRange: () => { throw new ArtifactSourceError('digest-mismatch', { expected: 'sha256:aaa', actual: 'sha256:bbb' }); },
        readAll: () => new Uint8Array(),
        identity: () => 'x',
    };
    const h = reg.register(brokenSrc);
    const router = makeArtifactSourceRouter({ registry: reg, codec });
    const frame = await router(1, stubArgFrame([
        codec.val.borrow(h),
        codec.val.u64(0),
        codec.val.u64(1),
    ]));
    const [ret] = frame.__frame;
    assert.equal(ret.val.payload.val.case, 'digest-mismatch');
    assert.equal(ret.val.payload.val.caseIndex, 2);
    const asMap = Object.fromEntries(ret.val.payload.val.payload.val.map(([k, v]) => [k, v.val]));
    assert.equal(asMap.expected, 'sha256:aaa');
    assert.equal(asMap.actual, 'sha256:bbb');
});

test('makeArtifactSourceRouter: read-range plain Error (non-ArtifactSourceError) lowers as io-error', async () => {
    const codec = makeStubCodec();
    const reg = makeArtifactSourceRegistry();
    const brokenSrc = {
        len: () => 5n,
        readRange: () => { throw new Error('generic explosion'); },
        readAll: () => new Uint8Array(),
        identity: () => 'x',
    };
    const h = reg.register(brokenSrc);
    const router = makeArtifactSourceRouter({ registry: reg, codec });
    const frame = await router(1, stubArgFrame([
        codec.val.borrow(h),
        codec.val.u64(0),
        codec.val.u64(1),
    ]));
    const [ret] = frame.__frame;
    assert.equal(ret.val.isOk, false);
    assert.equal(ret.val.payload.val.case, 'io-error');
    assert.match(ret.val.payload.val.payload.val, /generic explosion/);
});

test('makeArtifactSourceRouter: len on unknown handle rethrows (not a result-shape method)', async () => {
    const codec = makeStubCodec();
    const reg = makeArtifactSourceRegistry();
    const router = makeArtifactSourceRouter({ registry: reg, codec });
    await assert.rejects(
        () => router(0, stubArgFrame([codec.val.borrow(999)])),
        /no such handle/,
    );
});

test('makeArtifactSourceRouter: unknown funcIdx raises', () => {
    const codec = makeStubCodec();
    const reg = makeArtifactSourceRegistry();
    const router = makeArtifactSourceRouter({ registry: reg, codec });
    assert.throws(() => router(99, stubArgFrame([])), /no function at slot 99/);
});

test('makeArtifactSourceRouter: accepts bare u32 handle when codec emits u32 for borrow', async () => {
    const codec = makeStubCodec();
    const reg = makeArtifactSourceRegistry();
    const h = reg.register(new InMemoryArtifactSource(HELLO, 'x'));
    const router = makeArtifactSourceRouter({ registry: reg, codec });
    // Simulate an older codec that lowers `borrow<X>` as u32.
    const frame = await router(0, stubArgFrame([codec.val.u32(h)]));
    assert.deepEqual(frame.__frame, [{ tag: 'u64', val: 5n }]);
});
