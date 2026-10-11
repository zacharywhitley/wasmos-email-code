// §33 Transformers.js compatibility facade — offline tests.
//
// Exercises the facade's task-resolution + dispatch layer without
// booting any real adopt-mode Wasm component. Real driver modules
// are replaced by `injectDrivers` fakes so the pipeline callable
// returns synthetic output whose SHAPE matches Transformers.js
// (which is exactly what the facade is contractually promising).

import { test } from 'node:test';
import assert from 'node:assert/strict';

import {
  pipeline,
  resolveTask,
  listSupportedTasks,
  injectDrivers,
  resetDrivers,
} from '../src/transformers-facade/index.js';

function fakeBytes() {
  return new Uint8Array([0]);
}

test('resolveTask accepts canonical name', () => {
  const b = resolveTask('feature-extraction');
  assert.equal(b?.capability, 'cognition:embed@1.0.0');
  assert.equal(b?.driver, 'embed');
});

test('resolveTask accepts aliases case-insensitively', () => {
  assert.equal(resolveTask('embeddings')?.driver, 'embed');
  assert.equal(resolveTask('EMBEDDINGS')?.driver, 'embed');
  assert.equal(resolveTask('  ner  ')?.driver, 'gliner');
  assert.equal(resolveTask('tts')?.driver, 'speech');
});

test('resolveTask returns null for unknown', () => {
  assert.equal(resolveTask('image-segmentation'), null);
  assert.equal(resolveTask(''), null);
  assert.equal(resolveTask(42), null);
});

test('listSupportedTasks includes every canonical + alias', () => {
  const tasks = listSupportedTasks();
  assert.ok(tasks.includes('feature-extraction'));
  assert.ok(tasks.includes('embeddings'));
  assert.ok(tasks.includes('token-classification'));
  assert.ok(tasks.includes('ner'));
  assert.ok(tasks.includes('text-to-speech'));
  assert.ok(tasks.includes('text-generation'));
});

test('pipeline rejects unknown task with legible list', async () => {
  await assert.rejects(
    () => pipeline('unknown-task', 'foo/bar', { modelPayload: {} }),
    /unsupported task/,
  );
});

test('pipeline rejects missing modelPayload', async () => {
  await assert.rejects(
    () => pipeline('feature-extraction', 'nomic-ai/nomic-embed-text-v1.5'),
    /modelPayload is required/,
  );
});

test('feature-extraction returns { data: Float32Array, dims: [1, N] }', async () => {
  resetDrivers();
  let provided = null;
  injectDrivers({
    embed: {
      provideModelBytes: async (name, payload) => {
        provided = { name, payload };
      },
      getEmbedService: async () => ({
        embed: async (text) => Array.from(text).map((_, i) => i * 0.1),
      }),
    },
  });
  try {
    const pipe = await pipeline(
      'feature-extraction',
      'nomic-ai/nomic-embed-text-v1.5',
      {
        modelPayload: {
          onnxBytes: fakeBytes(),
          tokenizerBytes: fakeBytes(),
        },
      },
    );
    const out = await pipe('hello');
    assert.equal(provided.name, 'nomic-embed-text-v1.5');
    assert.ok(out.data instanceof Float32Array);
    assert.deepEqual(out.dims, [1, 5]);
    assert.equal(out.data.length, 5);
    assert.ok(Math.abs(out.data[1] - 0.1) < 1e-6);
  } finally {
    resetDrivers();
  }
});

test('token-classification returns Transformers.js-shape entities', async () => {
  resetDrivers();
  injectDrivers({
    gliner: {
      provideModelBytes: async () => {},
      getGlinerService: async () => ({
        predictEntities: async (_text, _opts) => [
          { start: 0, end: 4, label: 'person', score: 0.9 },
          { start: 19, end: 28, label: 'organization', score: 0.8 },
        ],
      }),
    },
  });
  try {
    const pipe = await pipeline('token-classification', 'urchade/gliner_medium-v2.1', {
      modelPayload: {
        onnxBytes: fakeBytes(),
        tokenizerBytes: fakeBytes(),
      },
    });
    const out = await pipe('Bill Gates founded Microsoft in 1975.', {
      labels: ['person', 'organization'],
    });
    assert.equal(out.length, 2);
    assert.equal(out[0].entity, 'person');
    assert.equal(out[0].start, 0);
    assert.equal(out[0].end, 4);
    assert.equal(out[0].word, 'Bill');
    assert.equal(out[0].score, 0.9);
    assert.equal(out[1].word, 'Microsoft');
  } finally {
    resetDrivers();
  }
});

test('token-classification requires onnx + tokenizer bytes', async () => {
  resetDrivers();
  injectDrivers({
    gliner: {
      provideModelBytes: async () => {},
      getGlinerService: async () => ({ predictEntities: async () => [] }),
    },
  });
  try {
    await assert.rejects(
      () =>
        pipeline('token-classification', 'urchade/gliner_medium-v2.1', {
          modelPayload: { onnxBytes: fakeBytes() },
        }),
      /token-classification requires/,
    );
  } finally {
    resetDrivers();
  }
});

test('text-to-speech returns { audio, sampling_rate }', async () => {
  resetDrivers();
  injectDrivers({
    speech: {
      synthesize: async (_text) => ({
        sampleRate: 22050,
        samples: new Int16Array([0, 1, 2, 3]),
      }),
    },
  });
  try {
    const pipe = await pipeline('text-to-speech', 'inflect/nano', {
      modelPayload: {},
    });
    const out = await pipe('hello world');
    assert.equal(out.sampling_rate, 22050);
    assert.equal(out.audio.length, 4);
  } finally {
    resetDrivers();
  }
});

test('text-generation returns [{ generated_text }]', async () => {
  resetDrivers();
  injectDrivers({
    llama: {
      generate: async (prompt, _opts) => ({
        text: prompt + ' — the rest is history.',
      }),
    },
  });
  try {
    const pipe = await pipeline('text-generation', 'meta-llama/Llama-3', {
      modelPayload: {},
    });
    const out = await pipe('It was a dark and stormy night');
    assert.equal(out.length, 1);
    assert.equal(
      out[0].generated_text,
      'It was a dark and stormy night — the rest is history.',
    );
  } finally {
    resetDrivers();
  }
});
