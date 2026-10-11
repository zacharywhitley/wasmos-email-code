// Tests for `verifyArtifactBytes` — cognition's post-fetch integrity
// check that consumes @tegmentum/wasmos-deployment-boot's digest layer.
//
// Phase 2 landing: cognition's xet-model-fetch previously hashed
// bytes via a direct `crypto.subtle.digest('SHA-256', bytes)` and
// did no post-fetch verification against the LFS-declared digest.
// The migration routes both concerns through wasmos-deployment-boot
// (computeDigestHex for hashing, verifyDigest for post-fetch
// integrity).

import { test } from 'node:test';
import assert from 'node:assert/strict';
import crypto from 'node:crypto';
import { verifyArtifactBytes } from '../src/runtime/xet-model-fetch.js';

function sha256Hex(bytes) {
    return crypto.createHash('sha256').update(bytes).digest('hex');
}

test('verifyArtifactBytes: no-op when expectedSha256Hex is falsy', async () => {
    // Non-LFS files hashed locally already match by construction;
    // caller passes undefined/null/empty string to skip.
    await verifyArtifactBytes(new Uint8Array([1, 2, 3]), undefined);
    await verifyArtifactBytes(new Uint8Array([1, 2, 3]), null);
    await verifyArtifactBytes(new Uint8Array([1, 2, 3]), '');
});

test('verifyArtifactBytes: passes when bytes match declared sha256', async () => {
    const bytes = new TextEncoder().encode('hello wasmos');
    const hex = sha256Hex(bytes);
    await verifyArtifactBytes(bytes, hex);
});

test('verifyArtifactBytes: rejects mismatch with wasmos-deployment-boot ShimError', async () => {
    const bytes = new TextEncoder().encode('actual content');
    const wrongHex = sha256Hex(new TextEncoder().encode('different content'));
    await assert.rejects(
        () => verifyArtifactBytes(bytes, wrongHex),
        (err) => {
            // ShimError has `configuration-invalid` tag and a
            // "digest mismatch" message.
            return err.tag === 'configuration-invalid'
                && /digest mismatch/i.test(err.message);
        },
    );
});

test('verifyArtifactBytes: hex is case-insensitive-normalized by parseDigest', async () => {
    const bytes = new TextEncoder().encode('mixed case digest test');
    const upperHex = sha256Hex(bytes).toUpperCase();
    // parseDigest lowercases the wire form internally; verify
    // should still succeed regardless of caller-supplied case.
    await verifyArtifactBytes(bytes, upperHex);
});
