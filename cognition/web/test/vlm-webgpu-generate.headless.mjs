// Browser-lane VLM end-to-end headless test.  Loads a SmolVLM
// GGUF pair (text + mmproj) + a test image, calls the VLM adopt
// driver's generate(), and asserts non-empty coherent output.
//
// Sibling of ggml-webgpu-generate.headless.mjs (text-only lane).
// Same composed wasm, different verbs (run-vlm-generate-start
// then the shared run-llm-generate-poll loop).
//
// # Prerequisites (auto-skip on absence)
//
//   * fixtures/gguf/vlm/SmolVLM-256M-Instruct-Q8_0.gguf
//   * fixtures/gguf/vlm/mmproj-SmolVLM-256M-Instruct-Q8_0.gguf
//   * fixtures/images/mtmd-test.jpeg
//
// # What it verifies
//
//   * libmtmd's model + mmproj load path under wasi-sdk works
//     with a real SmolVLM GGUF pair.
//   * mtmd_bitmap_init + mtmd_tokenize accept RGB bytes.
//   * The image chunk's `mtmd_encode_chunk` runs to completion
//     and `mtmd_get_output_embd` returns non-null.
//   * `llama_decode(embd batch)` succeeds for image tokens.
//   * Greedy sample loop produces at least one non-empty piece.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFile, stat } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { dirname, resolve } from 'node:path';
import sharp from 'sharp';

const HERE = dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = resolve(HERE, '..');
const REPO_ROOT = resolve(WEB_ROOT, '..');
const PUBLIC_ROOT = resolve(WEB_ROOT, 'public/runtime');

const COMPOSED = resolve(PUBLIC_ROOT, 'ggml-webgpu.runtime.wasm');
const RUNTIME_GUEST = resolve(PUBLIC_ROOT, 'wasmcm_runtime_guest.wasm');

const TEXT_GGUF = process.env.VLM_TEXT_GGUF
  ?? resolve(REPO_ROOT, 'fixtures/gguf/vlm/SmolVLM-256M-Instruct-Q8_0.gguf');
const MMPROJ_GGUF = process.env.VLM_MMPROJ_GGUF
  ?? resolve(REPO_ROOT, 'fixtures/gguf/vlm/mmproj-SmolVLM-256M-Instruct-Q8_0.gguf');
const IMAGE_PATH = process.env.VLM_IMAGE
  ?? resolve(REPO_ROOT, 'fixtures/images/mtmd-test.jpeg');

// SmolVLM's SigLIP vision encoder consumes 512×512.  Panel does
// the same via canvas; here we use sharp for the Node path.
const TARGET_SIZE = Number(process.env.VLM_TARGET_SIZE ?? 512);
const PROMPT = process.env.VLM_PROMPT ?? 'What is in this image? <__media__>';
const MAX_TOKENS = Number(process.env.VLM_MAX_TOKENS ?? 24);

async function exists(p) {
  try { await stat(p); return true; } catch { return false; }
}

async function decodeImageAsRgb(path, targetSize) {
  const buf = await readFile(path);
  const { data } = await sharp(buf)
    .resize(targetSize, targetSize, { fit: 'cover', position: 'center' })
    .removeAlpha()
    .raw()
    .toBuffer({ resolveWithObject: true });
  return new Uint8Array(data);
}

test('vlm-webgpu: SmolVLM-256M image → text end-to-end', {
  concurrency: false,
  timeout: 240_000,
}, async (t) => {
  if (!(await exists(COMPOSED))) {
    t.skip(`composed wasm missing at ${COMPOSED}`);
    return;
  }
  if (!(await exists(RUNTIME_GUEST))) {
    t.skip(`runtime-guest missing at ${RUNTIME_GUEST}`);
    return;
  }
  if (!(await exists(TEXT_GGUF))) {
    t.skip(`text GGUF missing at ${TEXT_GGUF}`);
    return;
  }
  if (!(await exists(MMPROJ_GGUF))) {
    t.skip(`mmproj GGUF missing at ${MMPROJ_GGUF}`);
    return;
  }
  if (!(await exists(IMAGE_PATH))) {
    t.skip(`image fixture missing at ${IMAGE_PATH}`);
    return;
  }

  const [composedBytesOverride, runtimeGuestBytesOverride, textBytes, mmprojBytes, imageRgb] =
    await Promise.all([
      readFile(COMPOSED).then((b) => new Uint8Array(b)),
      readFile(RUNTIME_GUEST).then((b) => new Uint8Array(b)),
      readFile(TEXT_GGUF).then((b) => new Uint8Array(b)),
      readFile(MMPROJ_GGUF).then((b) => new Uint8Array(b)),
      decodeImageAsRgb(IMAGE_PATH, TARGET_SIZE),
    ]);
  console.error(
    `[vlm-webgpu.headless] text=${(textBytes.length / 1024 / 1024).toFixed(1)}MB `
    + `mmproj=${(mmprojBytes.length / 1024 / 1024).toFixed(1)}MB `
    + `image=${TARGET_SIZE}×${TARGET_SIZE} rgb=${imageRgb.length} bytes`,
  );
  assert.equal(imageRgb.length, TARGET_SIZE * TARGET_SIZE * 3,
    'RGB byte count must equal w*h*3');

  const { getVlmWebgpuService, resetVlmWebgpuService } =
    await import('../src/adopt/vlm-webgpu.js');
  resetVlmWebgpuService();

  const service = await getVlmWebgpuService({
    modelId: 'vlm-smolvlm-256m-smoke',
    textGgufBytes: textBytes,
    mmprojGgufBytes: mmprojBytes,
    composedBytesOverride,
    runtimeGuestBytesOverride,
    onProgress: (evt) => {
      if (process.env.RUNTIME_TRACE === '1') console.error(`[stage] ${evt.stage}`);
    },
  });

  const t0 = Date.now();
  const output = await service.generate({
    prompt: PROMPT,
    imageRgb,
    imageWidth: TARGET_SIZE,
    imageHeight: TARGET_SIZE,
    maxTokens: MAX_TOKENS,
  });
  const wall = Date.now() - t0;

  console.error(`[vlm-webgpu.headless] output = ${JSON.stringify(output)}`);
  console.error(`[vlm-webgpu.headless] wall = ${wall} ms`);
  assert.equal(typeof output, 'string', 'generate() must resolve to a string');
  assert.ok(output.length > 0, `expected non-empty output; got ${JSON.stringify(output)}`);

  // Same exit-discipline as ggml-webgpu-generate.headless.mjs —
  // Dawn Node keeps the event loop alive.
  process.exit(0);
});
