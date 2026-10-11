#!/usr/bin/env node
// Node-side gliner-adopt smoke — mirrors `web/test/adopt.test.mjs`'s
// speech pattern so we can iterate on the wall without a browser tab.
//
// Usage: node scripts/smoke-gliner.mjs
//
// Prereqs (all skipped-gracefully):
//   - web/public/runtime/gliner.runtime.wasm      (npm run build:component:gliner-adopt)
//   - web/public/runtime/wasmcm_runtime_guest.wasm (npm run runtime:copy-assets)
//   - $GLINER_MODEL_DIR/onnx/model_quantized.onnx + tokenizer.json
//     (defaults to ~/git/cognition-models/gliner-multitask-v1.0/;
//      produced by crates/gliner-component/scripts/fetch_and_export_model.sh)
//   - Node 22+ with --experimental-wasm-jspi, or Node 26+ (JSPI on by default)

import { readFile, stat } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { dirname, resolve } from 'node:path';

const HERE = dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = resolve(HERE, '..');
const PUBLIC_ROOT = resolve(WEB_ROOT, 'public/runtime');
const HOME = process.env.HOME || '';
const GLINER_MODEL_DIR = process.env.GLINER_MODEL_DIR
  || resolve(HOME, 'git/cognition-models/gliner_medium-v2.1');
// Prefer `onnx-community/gliner_medium-v2.1`'s `model_q4.onnx`
// (~495 MB, 4-bit weights, fp32 activations, fp32 I/O) — the smallest
// variant that both loads under `onnxruntime-web` AND produces
// correct logits (0.94-0.99 sig on the four reference entities,
// matching FP32 within 0.02). Sits well under the browser's wasm-cm
// `list<u8>` marshal cap for `session.load(bytes)`; that cap is
// tighter in the browser than in Node (see
// docs/gliner-wall-1-runtime-block.md "Wall-6 update").
//
// Rejected variants under `onnxruntime-web`:
//   - model_fp16 / model_q4f16 — session creation fails with a
//     SimplifiedLayerNormFusion graph-rewrite error. Loads fine under
//     native `onnxruntime` (Python) but not the wasm build.
//   - model_int8 / model_uint8 / model_quantized — load but produce
//     bias-only logits regardless of input (top sig ~0.07-0.12). Same
//     pathology as `gliner`'s own export_to_onnx(quantize=True). See
//     `gliner-export-to-onnx-quantize-broken` memory.
//
// Preference order below. `model_bnb4.onnx` (BitsAndBytes 4-bit, same
// 495 MB size + same accuracy) is a valid alternative if `model_q4`
// ever regresses upstream.
async function resolveOnnxModel() {
  const candidates = [
    resolve(GLINER_MODEL_DIR, 'onnx/model_q4.onnx'),
    resolve(GLINER_MODEL_DIR, 'onnx/model_bnb4.onnx'),
    resolve(GLINER_MODEL_DIR, 'onnx/model.onnx'),
    resolve(GLINER_MODEL_DIR, 'onnx/model_quantized.onnx'),
  ];
  for (const p of candidates) {
    if (await exists(p)) return p;
  }
  return candidates[candidates.length - 1];
}
// Some GLiNER repos ship tokenizer.json at the model-dir root (e.g.
// knowledgator/gliner-multitask-v1.0); others ship it under `onnx/`
// (e.g. urchade/gliner_medium-v2.1). Try root first, fall back.
async function resolveTokenizerJson() {
  const candidates = [
    resolve(GLINER_MODEL_DIR, 'tokenizer.json'),
    resolve(GLINER_MODEL_DIR, 'onnx/tokenizer.json'),
  ];
  for (const p of candidates) {
    if (await exists(p)) return p;
  }
  return candidates[0]; // caller's prereq check will report it missing
}

const REFERENCE_TEXT = 'Bill Gates founded Microsoft in Albuquerque in 1975.';
const REFERENCE_LABELS = ['person', 'organization', 'location', 'date'];
const REFERENCE_THRESHOLD = 0.5;

async function exists(p) {
  try { await stat(p); return true; } catch { return false; }
}

async function prereqsMet() {
  const tokenizerJson = await resolveTokenizerJson();
  const modelOnnx = await resolveOnnxModel();
  const need = [
    resolve(PUBLIC_ROOT, 'gliner.runtime.wasm'),
    resolve(PUBLIC_ROOT, 'wasmcm_runtime_guest.wasm'),
    modelOnnx,
    tokenizerJson,
  ];
  for (const p of need) {
    if (!(await exists(p))) return { ok: false, missing: p };
  }
  return { ok: true, tokenizerJson, modelOnnx };
}

// Same fetch shim adopt.test.mjs installs — makes `fetch('/runtime/*')`
// resolve against web/public/runtime/, and forwards `file://` URLs to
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
    throw new Error(`smoke fetch shim: refusing unsupported URL '${asString}'`);
  };
}

async function main() {
  const pre = await prereqsMet();
  if (!pre.ok) {
    console.error(`SKIP: missing prereq: ${pre.missing}`);
    process.exit(2);
  }

  installFetchShim();
  if (!globalThis.crypto) {
    globalThis.crypto = (await import('node:crypto')).webcrypto;
  }

  const tokenizerJson = pre.tokenizerJson;
  const modelOnnx = pre.modelOnnx;
  console.log('=== loading model bytes ===');
  console.log(`  ${modelOnnx}`);
  console.log(`  ${tokenizerJson}`);
  const t0 = Date.now();
  let onnxBytes = new Uint8Array(await readFile(modelOnnx));
  const tokenizerBytes = new Uint8Array(await readFile(tokenizerJson));

  // Wall-4 diagnostic: SIZE_MB env var truncates the onnx buffer to
  // that size in MB (or 0 = full size). Not a valid ONNX model at
  // sizes < full, so predictEntities will fail after passing the
  // memfull lift — but the failure mode tells us WHETHER we made it
  // past the size-triggered trap. If SIZE_MB=1 produces "invalid
  // model" instead of "unreachable", the trap is size-triggered.
  const sizeMb = Number(process.env.SIZE_MB) || 0;
  if (sizeMb > 0) {
    const truncated = new Uint8Array(sizeMb * 1024 * 1024);
    truncated.set(onnxBytes.subarray(0, Math.min(onnxBytes.length, truncated.length)));
    console.log(`  [SIZE_MB=${sizeMb}] truncating onnx buffer from ${(onnxBytes.length / 1e9).toFixed(2)} GB → ${sizeMb} MB (WILL be invalid ONNX)`);
    onnxBytes = truncated;
  }

  console.log(`  onnx: ${(onnxBytes.length / 1e6).toFixed(1)} MB`);
  console.log(`  tokenizer: ${(tokenizerBytes.length / 1e6).toFixed(1)} MB`);
  console.log(`  loaded in ${((Date.now() - t0) / 1000).toFixed(1)}s`);

  console.log('\n=== import gliner adopt driver ===');
  const { getGlinerService, provideModelBytes, bootDiagnostic } =
    await import(new URL('../src/runtime/gliner.js', import.meta.url));

  console.log('\n=== provideModelBytes (configure + warmupSession) ===');
  const t1 = Date.now();
  try {
    await provideModelBytes('gliner_medium-v2.1', { onnxBytes, tokenizerBytes });
  } catch (e) {
    console.error(`  FAIL: provideModelBytes threw after ${((Date.now() - t1) / 1000).toFixed(1)}s`);
    console.error(`  ${e && e.message ? e.message : String(e)}`);
    process.exit(1);
  }
  console.log(`  OK in ${((Date.now() - t1) / 1000).toFixed(1)}s`);

  console.log('\n=== bootDiagnostic ===');
  const diag = await bootDiagnostic();
  for (const s of diag.stages) console.log(`  ${s}`);
  if (!diag.ok) {
    console.error('  FAIL: boot diagnostic did not complete cleanly');
    process.exit(1);
  }

  console.log('\n=== predictEntities ===');
  console.log(`  text:       ${JSON.stringify(REFERENCE_TEXT)}`);
  console.log(`  labels:     [${REFERENCE_LABELS.join(', ')}]`);
  console.log(`  threshold:  ${REFERENCE_THRESHOLD}`);
  const svc = await getGlinerService();
  const t2 = Date.now();
  let spans;
  try {
    spans = await svc.predictEntities(REFERENCE_TEXT, REFERENCE_LABELS, REFERENCE_THRESHOLD);
  } catch (e) {
    console.error(`\n  FAIL: predictEntities threw after ${((Date.now() - t2) / 1000).toFixed(1)}s`);
    // Preserve the FULL trap message; it carries the wasm stack in wasm-cm errors.
    console.error(`\n  --- error ---\n  ${(e && e.message ? e.message : String(e)).replace(/\n/g, '\n  ')}`);
    if (e && e.stack) {
      console.error(`\n  --- js stack ---\n  ${e.stack.replace(/\n/g, '\n  ')}`);
    }
    process.exit(1);
  }
  console.log(`  OK in ${((Date.now() - t2) / 1000).toFixed(1)}s`);
  console.log(`\n=== spans (${spans.length}) ===`);
  for (const s of spans) {
    const frag = REFERENCE_TEXT.slice(s.start, s.end);
    console.log(`  ${String(s.start).padStart(3)}-${String(s.end).padEnd(3)}  ${s.label.padEnd(12)}  ${s.score.toFixed(4)}  ${JSON.stringify(frag)}`);
  }
}

main().catch((e) => {
  console.error('unhandled:', e);
  process.exit(1);
});
