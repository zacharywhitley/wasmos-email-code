import { test } from 'node:test';
import assert from 'node:assert/strict';

import { TASK_ADAPTERS, findAdapter } from '../src/adapters.mjs';

test('adapter registry has one entry per shipped task', () => {
    for (const slug of [
        'automatic-speech-recognition',
        'text-to-speech',
        'feature-extraction',
        'sentence-similarity',
        'text-generation',
        'text2text-generation',
        'chat',
    ]) {
        assert.ok(findAdapter(slug), `missing adapter for ${slug}`);
    }
});

test('findAdapter returns null for unknown tasks', () => {
    assert.equal(findAdapter('nope'), null);
});

test('text-to-speech prepareInput passes through options', () => {
    const params = TASK_ADAPTERS['text-to-speech'].prepareInput('Hello', {
        voice: 'en_US-lessac',
        speed: 1.2,
    });
    assert.equal(params.text, 'Hello');
    assert.equal(params.voice, 'en_US-lessac');
    assert.equal(params.speed, 1.2);
});

test('text-to-speech rejects non-string input', () => {
    assert.throws(
        () => TASK_ADAPTERS['text-to-speech'].prepareInput(42),
        /input must be a string/,
    );
});

test('feature-extraction shapes single-string into array', () => {
    const params = TASK_ADAPTERS['feature-extraction'].prepareInput('hi');
    assert.deepEqual(params.text, ['hi']);
});

test('feature-extraction preserves array input', () => {
    const params = TASK_ADAPTERS['feature-extraction'].prepareInput([
        'a',
        'b',
    ]);
    assert.deepEqual(params.text, ['a', 'b']);
});

test('sentence-similarity requires structured input', () => {
    assert.throws(
        () => TASK_ADAPTERS['sentence-similarity'].prepareInput('just a string'),
        /source_sentence.*sentences/,
    );
});

test('sentence-similarity shapes {source_sentence, sentences} into flat list', () => {
    const params = TASK_ADAPTERS['sentence-similarity'].prepareInput({
        source_sentence: 'src',
        sentences: ['a', 'b', 'c'],
    });
    assert.deepEqual(params.text, ['src', 'a', 'b', 'c']);
});

test('sentence-similarity shapeOutput computes cosine similarity per pair', () => {
    const vectors = [
        [1, 0, 0], // src
        [1, 0, 0], // identical → 1
        [0, 1, 0], // orthogonal → 0
        [-1, 0, 0], // opposite → -1
    ];
    const result =
        TASK_ADAPTERS['sentence-similarity'].shapeOutput(vectors);
    assert.equal(result.similarities.length, 3);
    assert.equal(result.similarities[0], 1);
    assert.equal(result.similarities[1], 0);
    assert.equal(result.similarities[2], -1);
});

test('text-generation prepareInput maps HF-shape options to WIT-shape', () => {
    const params = TASK_ADAPTERS['text-generation'].prepareInput('hi', {
        max_new_tokens: 32,
        temperature: 0.7,
        top_p: 0.9,
        stop: ['\n\n'],
    });
    assert.equal(params.prompt, 'hi');
    assert.equal(params.options['max-tokens'], 32);
    assert.equal(params.options.temperature, 0.7);
    assert.equal(params.options['top-p'], 0.9);
    assert.deepEqual(params.options['stop-sequences'], ['\n\n']);
});

test('text-generation shapeOutput concatenates token events', () => {
    const witReturn = [
        { token: 'Hello' },
        { token: ' ' },
        { token: 'world' },
        { done: 'stop-token' },
    ];
    const result = TASK_ADAPTERS['text-generation'].shapeOutput(witReturn);
    assert.equal(result.generated_text, 'Hello world');
    assert.equal(result.stop_reason, 'stop-token');
});

test('chat prepareInput serializes messages into a prompt', () => {
    const params = TASK_ADAPTERS.chat.prepareInput([
        { role: 'system', content: 'You are helpful.' },
        { role: 'user', content: 'Hi.' },
    ]);
    assert.ok(params.prompt.includes('SYSTEM: You are helpful.'));
    assert.ok(params.prompt.includes('USER: Hi.'));
});

test('chat shapeOutput wraps as {message, stop_reason}', () => {
    const result = TASK_ADAPTERS.chat.shapeOutput([
        { token: 'Hello' },
        { done: 'stop-token' },
    ]);
    assert.equal(result.message.role, 'assistant');
    assert.equal(result.message.content, 'Hello');
    assert.equal(result.stop_reason, 'stop-token');
});

test('asr shapeOutput accepts plain string return', () => {
    const result = TASK_ADAPTERS['automatic-speech-recognition'].shapeOutput(
        'transcript here',
    );
    assert.equal(result.text, 'transcript here');
});

test('asr shapeOutput accepts structured return with segments', () => {
    const result = TASK_ADAPTERS['automatic-speech-recognition'].shapeOutput({
        text: 'hi',
        segments: [{ start: 0, end: 1, text: 'hi' }],
        language: 'en',
    });
    assert.equal(result.text, 'hi');
    assert.equal(result.language, 'en');
    assert.equal(result.segments.length, 1);
});
