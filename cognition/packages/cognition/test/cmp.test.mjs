// Tests for the CMP loader. Run via `node --test`.

import { test } from 'node:test';
import assert from 'node:assert/strict';

import JSZip from 'jszip';
import { openCmp, Cmp } from '../src/cmp.mjs';
import { MemoryArtifactResolver } from '../src/resolver.mjs';
import { sha256Hex } from '../src/resolver.mjs';

async function synthCmp({ artifacts = [], composedWasm = null } = {}) {
    const zip = new JSZip();
    const artifactBlocks = artifacts
        .map((a) => {
            const parts = [
                '[[artifact]]',
                `name = "${a.name}"`,
                `digest = "sha256:${a.digest}"`,
                `media-type = "${a.mediaType}"`,
            ];
            if (a.path) parts.push(`path = "${a.path}"`);
            if (a.xet) parts.push(`xet = "${a.xet}"`);
            return parts.join('\n');
        })
        .join('\n\n');
    zip.file(
        'cognition.toml',
        `[package]
format = "cognition-model-package"
format-version = "1"
name = "tiny"
namespace = "tegmentum"
version = "0.1.0"
digest = "sha256:${'0'.repeat(64)}"

[[capability]]
interface = "tegmentum:ai/speech@0.1.0"
implementation = "pipeline:test"

${artifactBlocks}
`,
    );
    for (const a of artifacts) {
        if (a.path) zip.file(a.path, a.bytes);
    }
    if (composedWasm) {
        zip.file('composed/pipeline.wasm', composedWasm);
    }
    return new Uint8Array(await zip.generateAsync({ type: 'uint8array' }));
}

test('openCmp parses cognition.toml + extracts composed wasm', async () => {
    const wasm = new Uint8Array([0, 0x61, 0x73, 0x6d, 1, 0, 0, 0]); // \0asm magic
    const bytes = await synthCmp({ composedWasm: wasm });
    const cmp = await openCmp(bytes);
    assert.ok(cmp instanceof Cmp);
    assert.equal(cmp.manifest.package.name, 'tiny');
    assert.deepEqual(cmp.composedWasm, wasm);
});

test('openCmp rejects zip without cognition.toml', async () => {
    const zip = new JSZip();
    zip.file('random.txt', 'not a CMP');
    const bytes = new Uint8Array(await zip.generateAsync({ type: 'uint8array' }));
    await assert.rejects(() => openCmp(bytes), /missing cognition.toml/);
});

test('loadArtifactBytes returns path-scheme bytes from archive', async () => {
    const modelBytes = new TextEncoder().encode('fake model bytes');
    const digest = await sha256Hex(modelBytes);
    const cmp = await openCmp(
        await synthCmp({
            artifacts: [
                {
                    name: 'weights',
                    digest,
                    mediaType: 'application/octet-stream',
                    path: 'models/weights.bin',
                    bytes: modelBytes,
                },
            ],
        }),
    );
    const back = await cmp.loadArtifactBytes('weights');
    assert.deepEqual(back, modelBytes);
});

test('loadArtifactBytes routes xet-scheme through the resolver', async () => {
    const bytes = new TextEncoder().encode('xet-scheme bytes');
    const digest = await sha256Hex(bytes);
    const resolver = new MemoryArtifactResolver();
    await resolver.put(bytes);
    const cmp = await openCmp(
        await synthCmp({
            artifacts: [
                {
                    name: 'weights',
                    digest,
                    mediaType: 'application/octet-stream',
                    xet: `xet://sha256:${digest}`,
                },
            ],
        }),
    );
    const back = await cmp.loadArtifactBytes('weights', resolver);
    assert.deepEqual(back, bytes);
});

test('loadArtifactBytes throws when xet artifact + no resolver', async () => {
    const digest = 'a'.repeat(64);
    const cmp = await openCmp(
        await synthCmp({
            artifacts: [
                {
                    name: 'weights',
                    digest,
                    mediaType: 'application/octet-stream',
                    xet: `xet://sha256:${digest}`,
                },
            ],
        }),
    );
    await assert.rejects(
        () => cmp.loadArtifactBytes('weights'),
        /no resolver was provided/,
    );
});

test('hasCapability true only on exact TRI match', async () => {
    const cmp = await openCmp(await synthCmp());
    assert.ok(cmp.hasCapability('tegmentum:ai/speech@0.1.0'));
    assert.ok(!cmp.hasCapability('tegmentum:ai/transcribe@0.1.0'));
});
