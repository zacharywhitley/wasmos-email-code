// Bench harness for the ggml-webgpu browser-lane generate loop.
//
// Runs one warm and N measure iterations of the streaming
// generate path, recording:
//
//   * boot latency (fetch + parse + register)
//   * first-token latency (start + prompt-decode + first poll)
//   * decode throughput (tokens/s over the remaining maxTokens-1
//     poll calls)
//   * total wall time
//
// The composed wasm currently hardcodes `n_gpu_layers = 99` so
// every layer routes to the WebGPU backend when a device is
// available.  Under Node the `webgpu` npm binding (Dawn Node)
// provides a real WebGPU adapter; under the CPU-fallback path
// (Chromium headless SwiftShader without shader-f16) llama.cpp
// falls back to CPU layer assignment.  The numbers below thus
// exercise whatever the runtime advertises.  A future WIT-side
// `n-gpu-layers: u32` parameter would let the bench compare
// both branches from one build; for now, capture-and-file the
// WebGPU-path numbers.
//
// Usage:
//   BENCH_GGUF=path/to/model.gguf \
//   BENCH_ITERS=3 \
//   node --test web/test/bench-ggml-webgpu-generate.mjs

import { test } from 'node:test';
import { readFile, stat } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { dirname, resolve } from 'node:path';

const HERE = dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = resolve(HERE, '..');
const REPO_ROOT = resolve(WEB_ROOT, '..');
const PUBLIC_ROOT = resolve(WEB_ROOT, 'public/runtime');

const COMPOSED = resolve(PUBLIC_ROOT, 'ggml-webgpu.runtime.wasm');
const RUNTIME_GUEST = resolve(PUBLIC_ROOT, 'wasmcm_runtime_guest.wasm');

const GGUF_PATH =
  process.env.BENCH_GGUF
  ?? process.env.GGML_WEBGPU_GGUF
  ?? resolve(REPO_ROOT, 'fixtures/gguf/SmolLM2-135M-Instruct-Q8_0.gguf');

const ITERS = Number(process.env.BENCH_ITERS ?? 3);
const MAX_TOKENS = Number(process.env.BENCH_MAX_TOKENS ?? 32);
const PROMPT = process.env.BENCH_PROMPT ?? 'The capital of France is';

async function exists(p) {
  try { await stat(p); return true; } catch { return false; }
}

function fmt(ms) {
  return `${ms.toFixed(0)} ms`;
}

test('bench: ggml-webgpu generate', { concurrency: false, timeout: 600_000 }, async (t) => {
  if (!(await exists(COMPOSED))) {
    return t.skip(`composed wasm missing at ${COMPOSED}`);
  }
  if (!(await exists(RUNTIME_GUEST))) {
    return t.skip(`runtime-guest missing at ${RUNTIME_GUEST}`);
  }
  if (!(await exists(GGUF_PATH))) {
    return t.skip(`GGUF missing at ${GGUF_PATH}`);
  }

  const ggufBytes = new Uint8Array(await readFile(GGUF_PATH));
  const composedBytesOverride = new Uint8Array(await readFile(COMPOSED));
  const runtimeGuestBytesOverride = new Uint8Array(await readFile(RUNTIME_GUEST));

  const { getLlamaWebgpuService, resetLlamaWebgpuService } =
    await import('../src/adopt/llama-webgpu.js');

  const runOnce = async (label) => {
    resetLlamaWebgpuService();
    const bootStart = performance.now();
    const service = await getLlamaWebgpuService({
      modelId: `bench-${label}`,
      ggufBytes,
      composedBytesOverride,
      runtimeGuestBytesOverride,
    });
    const bootMs = performance.now() - bootStart;

    const streamStart = performance.now();
    let firstTokenMs = null;
    let tokenCount = 0;
    const pieces = [];
    for await (const piece of service.generateStream(PROMPT, { maxTokens: MAX_TOKENS })) {
      if (tokenCount === 0) {
        firstTokenMs = performance.now() - streamStart;
      }
      pieces.push(piece);
      tokenCount += 1;
    }
    const totalStreamMs = performance.now() - streamStart;
    const decodeMs = totalStreamMs - (firstTokenMs ?? 0);
    const decodeTokens = Math.max(1, tokenCount - 1);
    const tokPerSec = (decodeTokens * 1000) / Math.max(1, decodeMs);

    return {
      label,
      bootMs,
      firstTokenMs,
      totalStreamMs,
      tokenCount,
      tokPerSec,
      output: pieces.join(''),
    };
  };

  // Warm — the first iteration pays boot + first shader compile,
  // which dominates and would skew a small-N average.
  console.error('== bench: ggml-webgpu generate ==');
  console.error(`gguf: ${GGUF_PATH.split('/').slice(-2).join('/')}`);
  console.error(`prompt: ${JSON.stringify(PROMPT)}`);
  console.error(`max-tokens: ${MAX_TOKENS}`);
  console.error(`iters: ${ITERS} (+1 warm)`);
  console.error('');

  const warm = await runOnce('warm');
  console.error(
    `warm    boot=${fmt(warm.bootMs)}  ttft=${fmt(warm.firstTokenMs ?? 0)}  `
    + `tokens=${warm.tokenCount}  total=${fmt(warm.totalStreamMs)}  `
    + `${warm.tokPerSec.toFixed(2)} tok/s`,
  );

  const runs = [];
  for (let i = 0; i < ITERS; i++) {
    const r = await runOnce(`iter-${i}`);
    runs.push(r);
    console.error(
      `iter-${i} boot=${fmt(r.bootMs)}  ttft=${fmt(r.firstTokenMs ?? 0)}  `
      + `tokens=${r.tokenCount}  total=${fmt(r.totalStreamMs)}  `
      + `${r.tokPerSec.toFixed(2)} tok/s`,
    );
  }

  // Aggregates over the measure runs (warm excluded).
  const avg = (xs) => xs.reduce((a, b) => a + b, 0) / xs.length;
  const boot = avg(runs.map((r) => r.bootMs));
  const ttft = avg(runs.map((r) => r.firstTokenMs ?? 0));
  const total = avg(runs.map((r) => r.totalStreamMs));
  const tokSec = avg(runs.map((r) => r.tokPerSec));

  console.error('');
  console.error('summary (mean across measure runs):');
  console.error(`  boot        ${fmt(boot)}`);
  console.error(`  first-token ${fmt(ttft)}`);
  console.error(`  total       ${fmt(total)}`);
  console.error(`  throughput  ${tokSec.toFixed(2)} tok/s`);
  console.error(`  sample output: ${JSON.stringify(runs[runs.length - 1].output.slice(0, 80))}`);

  // Same shutdown discipline as ggml-webgpu-generate.headless.mjs
  // — Dawn Node's WebGPU keeps the event loop alive.
  process.exit(0);
});
