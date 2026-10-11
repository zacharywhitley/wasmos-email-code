// Tests for the Artifact.read() digest-verify path added in the
// phase-2 migration.  Consumes wasmos-deployment-boot's digest layer via
// dynamic import (browser-first pattern; keeps the import off the
// synchronous module-load path so lookups without a declared
// digest don't pay the load cost).

import { test } from 'node:test';
import assert from 'node:assert/strict';
import crypto from 'node:crypto';
import { createArtifactServiceImpl } from '../src/runtime/artifact-service-impl.js';

function sha256Hex(bytes) {
    return crypto.createHash('sha256').update(bytes).digest('hex');
}

/** Minimal in-memory backend for testing. */
function makeBackend({ manifest, readBytes }) {
    return {
        async lookup(name, _hint) {
            return { tag: 'ok', val: { ...manifest, name, cachedBytes: undefined } };
        },
        async read(_name, _hint, _meta) {
            return { tag: 'ok', val: readBytes };
        },
        async listArtifacts() { return []; },
    };
}

test('artifact-service: read() verifies bytes against declared sha256 digest', async () => {
    const bytes = new TextEncoder().encode('hello wasmos artifact-service');
    const digest = `sha256:${sha256Hex(bytes)}`;
    const impl = createArtifactServiceImpl(makeBackend({
        manifest: { digest, size: bytes.length, contentType: 'application/octet-stream', role: 'model', source: '' },
        readBytes: bytes,
    }));
    const lookupR = await impl.lookup('model.bin', '');
    assert.equal(lookupR.tag, 'ok');
    const artifact = lookupR.val;
    const readR = await artifact.read();
    assert.equal(readR.tag, 'ok');
    assert.deepEqual(Array.from(readR.val), Array.from(bytes));
});

test('artifact-service: read() rejects when bytes do not match declared digest', async () => {
    const declaredBytes = new TextEncoder().encode('canonical content');
    const corruptedBytes = new TextEncoder().encode('tampered content');
    const digest = `sha256:${sha256Hex(declaredBytes)}`;
    const impl = createArtifactServiceImpl(makeBackend({
        manifest: { digest, size: declaredBytes.length, contentType: '', role: 'model', source: '' },
        readBytes: corruptedBytes,
    }));
    const artifact = (await impl.lookup('bad.bin', '')).val;
    const readR = await artifact.read();
    assert.equal(readR.tag, 'err');
    // ARTIFACT_ERROR_TAGS.IO is the "io" case index; check via the
    // wire-shape's `case` field.
    assert.match(readR.val.tag ?? readR.val.case ?? '', /io|last-operation-failed/i);
    // Confirm the message names the artifact + mentions the mismatch.
    const message = readR.val.message ?? readR.val.val ?? readR.val.payload ?? '';
    // wasmos-deployment-boot's ShimError message reads "digest mismatch: ...";
    // artifact-service wraps that in "digest verify failed for '<name>': ...".
    const asStr = typeof message === 'string' ? message : JSON.stringify(message);
    assert.match(asStr, /digest.*mismatch|digest verify failed/i);
});

test('artifact-service: read() skips verify when manifest has no digest', async () => {
    const bytes = new TextEncoder().encode('unhashed content');
    const impl = createArtifactServiceImpl(makeBackend({
        manifest: { digest: '', size: bytes.length, contentType: '', role: 'model', source: '' },
        readBytes: bytes,
    }));
    const artifact = (await impl.lookup('unhashed.bin', '')).val;
    const readR = await artifact.read();
    assert.equal(readR.tag, 'ok');
    assert.deepEqual(Array.from(readR.val), Array.from(bytes));
});

test('artifact-service: read() accepts blake3 digests too (wasmos-deployment-boot dual-algo)', async () => {
    const bytes = new TextEncoder().encode('blake3 addressed bytes');
    // Consume wasmos-deployment-boot's own computeDigestHex to build the blake3
    // hex — same path used by the verify side, so this is a
    // round-trip test through the shim's dual-algo digest layer.
    const { computeDigestHex } = await import('@tegmentum/wasmos-deployment-boot/digest');
    const hex = await computeDigestHex('blake3', bytes);
    const digest = `blake3:${hex}`;
    const impl = createArtifactServiceImpl(makeBackend({
        manifest: { digest, size: bytes.length, contentType: '', role: 'model', source: '' },
        readBytes: bytes,
    }));
    const artifact = (await impl.lookup('blake3.bin', '')).val;
    const readR = await artifact.read();
    assert.equal(readR.tag, 'ok');
});
