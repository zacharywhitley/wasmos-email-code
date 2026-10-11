// Tests for the pipeline module. Run via `node --test`.

import { test } from 'node:test';
import assert from 'node:assert/strict';

import { pipeline, TASK_TO_CAPABILITY } from '../src/pipeline.mjs';
import JSZip from 'jszip';

// Synthesize a minimal CMP zip in-memory: cognition.toml with
// one capability + no composed wasm. Lets us test the
// facade's task→capability check without needing a real
// archive on disk.
async function makeMinimalCmp(capabilityTri) {
    const zip = new JSZip();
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
interface = "${capabilityTri}"
implementation = "pipeline:test"
`,
    );
    return new Uint8Array(await zip.generateAsync({ type: 'uint8array' }));
}

test('TASK_TO_CAPABILITY covers the transformers.js task slugs we support', () => {
    for (const slug of [
        'automatic-speech-recognition',
        'text-to-speech',
        'feature-extraction',
        'text-generation',
    ]) {
        assert.ok(TASK_TO_CAPABILITY[slug], `${slug} should map to a capability`);
    }
});

test('pipeline() rejects unknown task with helpful message', async () => {
    await assert.rejects(
        () => pipeline('nonsense-task', new Uint8Array()),
        /unknown task/,
    );
});

test('pipeline() with matching capability returns a callable', async () => {
    const cmp = await makeMinimalCmp('tegmentum:ai/transcribe@0.1.0');
    const asr = await pipeline('automatic-speech-recognition', cmp);
    assert.equal(typeof asr, 'function');
    assert.equal(asr.task, 'automatic-speech-recognition');
    assert.equal(asr.capability, 'tegmentum:ai/transcribe@0.1.0');
});

test('pipeline() rejects when CMP does not advertise the needed capability', async () => {
    const cmp = await makeMinimalCmp('tegmentum:ai/speech@0.1.0');
    await assert.rejects(
        () => pipeline('automatic-speech-recognition', cmp),
        /needs capability tegmentum:ai\/transcribe/,
    );
});

test('mock pipeline invocation reports input summary + slice note', async () => {
    const cmp = await makeMinimalCmp('tegmentum:ai/speech@0.1.0');
    const tts = await pipeline('text-to-speech', cmp);
    const result = await tts('hello world');
    assert.equal(result.task, 'text-to-speech');
    assert.equal(result.input_summary.type, 'string');
    assert.equal(result.input_summary.length, 11);
    assert.match(result.note, /slice 10b/);
});

test('pipeline + MockInvoker dispatches through adapter to shaped output', async () => {
    // Full end-to-end: task input → adapter.prepareInput →
    // invoker.invoke → adapter.shapeOutput → task-shape return.
    const { MockInvoker } = await import('../src/invoker.mjs');
    const cmp = await makeMinimalCmp('tegmentum:ai/text-generation@0.1.0');
    const invoker = new MockInvoker({
        generate: (witParams) => {
            // Verify the adapter transformed HF-shape options
            // to WIT-shape correctly.
            assert.equal(witParams.prompt, 'Hi');
            assert.equal(witParams.options['max-tokens'], 8);
            // Return a WIT-shape event list; shapeOutput will
            // concat the tokens into generated_text.
            return [
                { token: 'Hello' },
                { token: ' world' },
                { done: 'stop-token' },
            ];
        },
    });
    const gen = await pipeline('text-generation', cmp, { invoker });
    const result = await gen('Hi', { max_new_tokens: 8 });
    assert.equal(result.generated_text, 'Hello world');
    assert.equal(result.stop_reason, 'stop-token');
});
