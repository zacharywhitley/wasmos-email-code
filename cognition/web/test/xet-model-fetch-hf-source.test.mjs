// Tests that xet-model-fetch's HF file-API path went through the
// wasmos-huggingface-source migration cleanly.
//
// The previous in-file `hfRepoTree` / `hfResolveUrl` / `artifactMeta`
// helpers were replaced by `_hfSource.getTree` / `.resolveUrl` /
// `.getArtifactMeta` from @tegmentum/wasmos-huggingface-source
// (wasmos commit 2b4265f).  This test file locks in that the
// package export is reachable + the URL-construction contract
// hasn't drifted.

import { test } from 'node:test';
import assert from 'node:assert/strict';

test('wasmos-huggingface-source: reachable via @tegmentum/wasmos-huggingface-source', async () => {
    const mod = await import('@tegmentum/wasmos-huggingface-source');
    assert.equal(typeof mod.HuggingFaceSource, 'function');
    assert.equal(typeof mod.createHuggingFaceSource, 'function');
});

test('wasmos-huggingface-source: HuggingFaceSource exposes tree + meta + verify surface', async () => {
    const { createHuggingFaceSource } = await import('@tegmentum/wasmos-huggingface-source');
    const src = createHuggingFaceSource();
    assert.equal(typeof src.getTree, 'function');
    assert.equal(typeof src.getArtifactMeta, 'function');
    assert.equal(typeof src.resolveUrl, 'function');
    assert.equal(typeof src.fetchAndVerify, 'function');
});

test('wasmos-huggingface-source: resolveUrl matches cognition\'s prior in-file hfResolveUrl format', async () => {
    const { createHuggingFaceSource } = await import('@tegmentum/wasmos-huggingface-source');
    const src = createHuggingFaceSource();
    // Prior format: https://huggingface.co/${repo}/resolve/${revision}/${path}
    assert.equal(
        src.resolveUrl('Xenova/gpt2', 'main', 'tokenizer.json'),
        'https://huggingface.co/Xenova/gpt2/resolve/main/tokenizer.json',
    );
});

test('xet-model-fetch: module loads with the wasmos-huggingface-source dep', async () => {
    const mod = await import('../src/runtime/xet-model-fetch.js');
    // Public API surface unchanged after the migration.
    assert.equal(typeof mod.fetchModelViaXet, 'function');
    assert.equal(typeof mod.verifyArtifactBytes, 'function');
    assert.equal(typeof mod.clearXetCache, 'function');
    assert.equal(typeof mod.putBytesIntoXet, 'function');
    assert.equal(typeof mod.probeModelInCache, 'function');
});
