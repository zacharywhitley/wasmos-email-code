// Regression test for the M17 GLiNER adopt-mode NER pipeline —
// establishes the pattern the plan doc's "Deferred to v1.1" section
// called out (a headless smoke that embed also lacks today).
//
// # What it exercises
//
//   1. `provideModelBytes` — the JS-side ORT session pre-warm +
//      adopt-sentinel aliasing (Wall-7): warms the real q4 model
//      bytes, aliases the resulting session under the sentinel
//      fingerprint, mounts the ~33-byte sentinel as `model.onnx` in
//      the in-memory WASI FS provider.
//   2. `bootDiagnostic` — runtime-guest fetch + parse + provider
//      registration + composed-component instantiation.
//   3. `predictEntities(text, labels, threshold)` — the full round
//      trip through wasm-cm: WASI-side FS chunk reads, sentinel
//      lift, JS-side session.load cache hit, ORT run, decode.
//
// The assertions cover the four gliner_medium-v2.1 reference spans
// (Bill Gates / Microsoft / Albuquerque / 1975) with exact char
// offsets, correct labels, and sig >= 0.5.
//
// # Prereqs (auto-skip on absence)
//
//   * Node 22+ for JSPI (Node 26 ships it on by default; Node 22
//     needs `--experimental-wasm-jspi`).
//   * `web/public/runtime/gliner.runtime.wasm` + `wasmcm_runtime_guest.wasm`
//     (npm run build:component:gliner-runtime + runtime:copy-assets).
//   * The q4 model bundle staged at
//     `$GLINER_MODEL_DIR/onnx/model_q4.onnx` + `tokenizer.json`
//     (defaults to `~/git/cognition-models/gliner_medium-v2.1/`).
//
// The runnable-in-isolation sibling `web/scripts/smoke-gliner.mjs`
// shares the fetch-shim + prereq helpers; this test file is the
// `node --test test/` regression path.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFile, stat } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { dirname, resolve } from 'node:path';

const HERE = dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = resolve(HERE, '..');
const PUBLIC_ROOT = resolve(WEB_ROOT, 'public/runtime');
const HOME = process.env.HOME || '';
const GLINER_MODEL_DIR = process.env.GLINER_MODEL_DIR
  || resolve(HOME, 'git/cognition-models/gliner_medium-v2.1');

// Prefer `model_q4.onnx` (~495 MB) — the smallest onnx-community
// variant that both loads under onnxruntime-web AND produces correct
// logits. Falls back to `model.onnx` (782 MB FP32) if q4 is missing;
// see `web/scripts/smoke-gliner.mjs::resolveOnnxModel` for the full
// preference-order rationale.
async function resolveOnnxModel() {
  const candidates = [
    resolve(GLINER_MODEL_DIR, 'onnx/model_q4.onnx'),
    resolve(GLINER_MODEL_DIR, 'onnx/model_bnb4.onnx'),
    resolve(GLINER_MODEL_DIR, 'onnx/model.onnx'),
  ];
  for (const p of candidates) {
    if (await exists(p)) return p;
  }
  return null;
}

async function resolveTokenizerJson() {
  const candidates = [
    resolve(GLINER_MODEL_DIR, 'tokenizer.json'),
    resolve(GLINER_MODEL_DIR, 'onnx/tokenizer.json'),
  ];
  for (const p of candidates) {
    if (await exists(p)) return p;
  }
  return null;
}

const REFERENCE_TEXT = 'Bill Gates founded Microsoft in Albuquerque in 1975.';
const REFERENCE_LABELS = ['person', 'organization', 'location', 'date'];
const REFERENCE_THRESHOLD = 0.5;

// Ground truth from crates/gliner-component/tests/fixtures/reference_gliner.json
// (pytorch-native; our shipped q4 path lands within ~0.02 sig of these).
const REFERENCE_SPANS = [
  { start: 0, end: 10, label: 'person' },
  { start: 19, end: 28, label: 'organization' },
  { start: 32, end: 43, label: 'location' },
  { start: 47, end: 51, label: 'date' },
];

async function exists(p) {
  try { await stat(p); return true; } catch { return false; }
}

async function prereqsMet() {
  const modelOnnx = await resolveOnnxModel();
  const tokenizerJson = await resolveTokenizerJson();
  const need = [
    resolve(PUBLIC_ROOT, 'gliner.runtime.wasm'),
    resolve(PUBLIC_ROOT, 'wasmcm_runtime_guest.wasm'),
    modelOnnx,
    tokenizerJson,
  ];
  for (const p of need) {
    if (!p || !(await exists(p))) return { ok: false, missing: p || 'model or tokenizer' };
  }
  return { ok: true, modelOnnx, tokenizerJson };
}

// Same shim runtime.test.mjs installs — makes `fetch('/runtime/*')`
// resolve against `web/public/runtime/` and forwards `file://` URLs to
// disk (onnxruntime-web loads its bundled workers this way).
function installFetchShim() {
  globalThis.fetch = async (url) => {
    const asString = typeof url === 'string'
      ? url
      : (url && typeof url.href === 'string' ? url.href : String(url));
    if (asString.startsWith('/runtime')) {
      const path = `${PUBLIC_ROOT}${asString.slice('/runtime'.length)}`;
      const bytes = await readFile(path);
      return {
        ok: true,
        status: 200,
        statusText: 'OK',
        arrayBuffer: async () =>
          bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength),
        text: async () => bytes.toString('utf-8'),
        blob: async () => new Blob([bytes]),
      };
    }
    if (asString.startsWith('file://')) {
      const path = fileURLToPath(asString);
      const bytes = await readFile(path);
      return {
        ok: true,
        status: 200,
        statusText: 'OK',
        arrayBuffer: async () =>
          bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength),
        text: async () => bytes.toString('utf-8'),
        blob: async () => new Blob([bytes]),
      };
    }
    throw new Error(`test fetch shim: refusing unsupported URL '${asString}'`);
  };
}

test('gliner-runtime: predictEntities round-trips through the runtime-guest', async (t) => {
  const pre = await prereqsMet();
  if (!pre.ok) return t.skip(`missing prereq: ${pre.missing}`);

  installFetchShim();
  if (!globalThis.crypto) {
    globalThis.crypto = (await import('node:crypto')).webcrypto;
  }

  const onnxBytes = new Uint8Array(await readFile(pre.modelOnnx));
  const tokenizerBytes = new Uint8Array(await readFile(pre.tokenizerJson));

  const { getGlinerService, provideModelBytes, bootDiagnostic } =
    await import(new URL('../src/runtime/gliner.js', import.meta.url));

  await provideModelBytes('gliner_medium-v2.1', { onnxBytes, tokenizerBytes });

  const diag = await bootDiagnostic();
  assert.equal(diag.ok, true, `bootDiagnostic did not complete cleanly: ${JSON.stringify(diag.stages)}`);

  const svc = await getGlinerService();
  const spans = await svc.predictEntities(
    REFERENCE_TEXT, REFERENCE_LABELS, REFERENCE_THRESHOLD,
  );

  assert.equal(
    spans.length, REFERENCE_SPANS.length,
    `expected ${REFERENCE_SPANS.length} spans, got ${spans.length}: ${JSON.stringify(spans)}`,
  );

  // Match each reference span by (start, end, label). Order isn't
  // asserted — the decoder sorts by start ascending, but we compare
  // as a set so a reordering doesn't flake the test.
  const key = (s) => `${s.start}-${s.end}-${s.label}`;
  const gotKeys = new Set(spans.map(key));
  for (const ref of REFERENCE_SPANS) {
    assert.ok(
      gotKeys.has(key(ref)),
      `missing span ${key(ref)} — got: ${[...gotKeys].join(', ')}`,
    );
  }

  // Score sanity — every span above the caller's threshold, well
  // above the sigmoid midpoint. q4 drift caps around ~0.02 vs FP32,
  // so 0.5 is a comfortable lower bound and everything actually
  // lands in the 0.94-0.99 range.
  for (const s of spans) {
    assert.ok(
      s.score >= REFERENCE_THRESHOLD,
      `span ${key(s)} has score ${s.score} below threshold ${REFERENCE_THRESHOLD}`,
    );
    assert.ok(
      s.score <= 1.0,
      `span ${key(s)} has score ${s.score} above 1.0`,
    );
  }
});
