// Headless end-to-end test for the Decision panel's real-backend
// (shim) lane. Boots the ggml-webgpu shim through the browser
// adopt lane, drives `createShimDecisionClient` over it, and
// asserts the client returns a real (non-uniform) distribution.
//
// Same skip-on-missing-prereq shape as ggml-webgpu-generate.headless.mjs;
// runs under `node --test` with the JSPI flag.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFile, stat } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { dirname, resolve } from 'node:path';

const HERE = dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = resolve(HERE, '..');
const REPO_ROOT = resolve(WEB_ROOT, '..');
const PUBLIC_ROOT = resolve(WEB_ROOT, 'public/runtime');

const COMPOSED = resolve(PUBLIC_ROOT, 'ggml-webgpu.runtime.wasm');
const RUNTIME_GUEST = resolve(PUBLIC_ROOT, 'wasmcm_runtime_guest.wasm');

// A small GGUF that fits in the shim's 512-token context.
// SmolLM2-135M has the smallest footprint and is already in the
// fixtures tree; the CLI-lane real-backend test uses the same
// one.  Callers may override with GGML_WEBGPU_GGUF.
const GGUF_PATH =
  process.env.GGML_WEBGPU_GGUF
  ?? resolve(REPO_ROOT, 'fixtures/gguf/SmolLM2-135M-Instruct-Q8_0.gguf');

async function exists(p) {
  try { await stat(p); return true; } catch { return false; }
}

test('decision shim lane: candidate-logprob → non-uniform distribution', { concurrency: false }, async (t) => {
  for (const [name, p] of [['composed', COMPOSED], ['runtime-guest', RUNTIME_GUEST], ['gguf', GGUF_PATH]]) {
    if (!(await exists(p))) {
      t.skip(`${name} missing at ${p}`);
      return;
    }
  }

  // Boot the llama-webgpu adopt-lane service.
  const { getLlamaWebgpuService } = await import('../src/adopt/llama-webgpu.js');
  const { createShimDecisionClient } = await import('../src/decision/shim-client.js');

  const ggufBytes = new Uint8Array(await readFile(GGUF_PATH));
  const composedBytesOverride = new Uint8Array(await readFile(COMPOSED));
  const runtimeGuestBytesOverride = new Uint8Array(await readFile(RUNTIME_GUEST));

  let service;
  try {
    service = await getLlamaWebgpuService({
      modelId: 'decision-shim-smoke',
      ggufBytes,
      composedBytesOverride,
      runtimeGuestBytesOverride,
      onProgress: (evt) => {
        if (process.env.RUNTIME_TRACE === '1') console.error(`[stage] ${evt.stage}`);
      },
    });
  } catch (e) {
    const msg = e.message ?? String(e);
    if (/fetch|ENOTFOUND|ECONNREFUSED|Failed to fetch|Invalid URL|Failed to parse URL/i.test(msg)) {
      t.skip(`driver boot expects a dev-server; skipping under Node (${msg.split('\n')[0]})`);
      return;
    }
    if (/runtime-guest|wasmcm_runtime_guest|wasmos-browser|WebAssembly\.Suspending/i.test(msg)) {
      t.skip(`wasmos-browser runtime requires JSPI (${msg.split('\n')[0]})`);
      return;
    }
    throw e;
  }

  assert.ok(typeof service.candidateLogprob === 'function',
    'service.candidateLogprob must be callable');

  const client = createShimDecisionClient(service, { modelLabel: 'SmolLM2-135M' });

  // Match the CLI-lane test's ticket-routing scenario so the
  // browser and CLI paths score the same prompt against the
  // same candidate set.  The CLI produced billing 73% / tech
  // 0.2% / sales 26% at SmolLM2-135M; the browser lane should
  // land in the same qualitative shape (billing > sales > tech).
  const state = {
    tag: 'text',
    val: 'Customer wants to change credit card. The billing update form fails with "please try later".',
  };
  const question = {
    instructions: 'Which department should handle this ticket?',
    candidates: [
      { id: 'billing', description: 'Refunds, invoices, subscription changes.' },
      { id: 'technical', description: 'Bugs, broken features, integration help.' },
      { id: 'sales', description: 'New purchases, upgrades, product questions.' },
    ],
  };
  const result = await client.choose(state, question);

  console.error(`[decision-shim] winner=${result.winner} confidence=${result.confidence}`);
  for (const entry of result.distribution) {
    console.error(`  ${entry.id}: ${(entry.probability * 100).toFixed(2)}%`);
  }

  // Correctness checks:
  // 1. Distribution sums to ~1.
  const totalP = result.distribution.reduce((s, e) => s + e.probability, 0);
  assert.ok(Math.abs(totalP - 1) < 1e-6, `distribution should sum to 1, got ${totalP}`);
  // 2. Non-uniform — at least one entry differs from 1/3 by >5%.
  //    Uniform (1/3 each) would signal the shim returned the same
  //    logprob for every candidate, i.e. scoring didn't actually
  //    reach the model.  A real model produces meaningful spread.
  const uniformDelta = result.distribution.some(
    (e) => Math.abs(e.probability - 1 / 3) > 0.05,
  );
  assert.ok(uniformDelta,
    `distribution appears uniform — model scoring likely no-op: ${JSON.stringify(result.distribution)}`);
  // 3. Winner is one of the declared candidates.
  const winnerIds = new Set(question.candidates.map((c) => c.id));
  assert.ok(winnerIds.has(result.winner),
    `winner must be a declared candidate id; got ${result.winner}`);

  process.exit(0);
});
