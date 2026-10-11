// Node smoke tests for ./inference.js. Run with `node --test *.test.mjs`
// from this directory (see README.md).
//
// The full end-to-end path (real ONNX bytes + real ORT session) only
// runs when `web/public/models/inflect-nano/{encoder,decoder}.onnx +
// config.json` are present. If not, the model-dependent tests skip
// gracefully — same policy as
// crates/inflect-component-host/tests/e2e.rs.
//
// The parts that don't need model files (unknown-model error path,
// error-shape contract) always run.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

import * as inference from './inference.js';

const HERE = path.dirname(fileURLToPath(import.meta.url));
// web/src/host/../../public/models/inflect-nano
const MODEL_DIR = path.resolve(HERE, '..', '..', 'public', 'models', 'inflect-nano');
const HAVE_MODEL_FILES =
  fs.existsSync(path.join(MODEL_DIR, 'encoder.onnx')) &&
  fs.existsSync(path.join(MODEL_DIR, 'decoder.onnx')) &&
  fs.existsSync(path.join(MODEL_DIR, 'config.json'));

test('load() rejects unknown model with model-not-found', async () => {
  await assert.rejects(
    inference.load('not-a-real-model'),
    (err) => {
      assert.equal(err.tag, 'model-not-found');
      assert.match(err.val, /unknown model/);
      return true;
    },
  );
});

test('inference-error shape carries { tag, val } + Error message', async () => {
  try {
    await inference.load('does-not-exist');
    assert.fail('expected rejection');
  } catch (err) {
    assert.ok(err instanceof Error, 'error is an Error subclass for stack traces');
    assert.ok(typeof err.tag === 'string', 'error has a WIT variant tag');
    assert.ok(typeof err.val === 'string', 'error has a string payload');
    assert.ok(err.payload && err.payload.tag === err.tag, '`payload` mirrors tag/val');
  }
});

test('module exports match the WIT surface', () => {
  assert.equal(typeof inference.load, 'function');
  assert.equal(typeof inference.invoke, 'function');
  assert.equal(typeof inference.LoadedModel, 'function'); // exported for tests
});

test('LoadedModel methods match WIT resource shape', {
  skip: !HAVE_MODEL_FILES && 'model files not present under web/public/models/inflect-nano',
}, async () => {
  inference._clearCache();
  // Point fetch() at the local files by monkey-patching global `fetch`
  // for the duration of this test. We keep the shape node's built-in
  // fetch produces so `.arrayBuffer()`, `.ok`, etc. all work.
  const originalFetch = globalThis.fetch;
  globalThis.fetch = async (url) => {
    if (typeof url !== 'string') url = url.toString();
    if (!url.startsWith('/models/')) return originalFetch(url);
    const rel = url.replace(/^\/models\//, '');
    const abs = path.resolve(HERE, '..', '..', 'public', 'models', rel);
    const bytes = await fs.promises.readFile(abs);
    return new Response(bytes, { status: 200 });
  };
  try {
    const model = await inference.load('inflect-nano');
    assert.ok(model instanceof inference.LoadedModel);
    assert.deepEqual(model.graphs().sort(), ['decoder', 'encoder']);
    const encoderInputs = model.inputNames('encoder');
    assert.ok(encoderInputs.includes('tokens'), `encoder should accept 'tokens', got ${encoderInputs}`);
    const config = model.metadata('config.json');
    assert.ok(config instanceof Uint8Array);
    assert.ok(config.length > 0);
    assert.equal(model.metadata('unknown-key'), undefined);
  } finally {
    globalThis.fetch = originalFetch;
    inference._clearCache();
  }
});
