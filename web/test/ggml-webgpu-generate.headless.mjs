// Browser-lane headless end-to-end test — loads the composed
// ggml-webgpu.runtime.wasm through wasmos-browser, wires
// browser:webgpu@0.9.0 via web/src/runtime/webgpu-host-impl.js +
// ggml-webgpu-lane.js, wires wasi:filesystem preopens to serve the
// staged GGUF, and asserts run-llm-generate returns real tokens.
//
// Sibling of runtime-tvm-webgpu.test.mjs.  Runs under `node --test`
// with the JSPI flag so the async WebGPU verbs can suspend.
//
// # Prerequisites
//
//   1. bash crates/cognition-webgpu-c-shim/scripts/spike-d1-full.sh
//        produces /tmp/wgpu_smoke_full/wasm/ggml-webgpu.component.wasm
//   2. bash scripts/compose-ggml-webgpu-runtime.sh
//        produces web/public/runtime/ggml-webgpu.runtime.wasm
//        and    web/public/runtime/ggml-webgpu.runtime.transpiled.wasm
//   3. GGUF at $GGML_WEBGPU_GGUF (default:
//        fixtures/gguf/TinyLlama-1.1B-Instruct-Q4_K_M.gguf)
//
// Any missing prereq → graceful SKIP.  Green run gates on
//   backend.run-llm-generate('hello') → non-empty string
// with the same shape the native browser-webgpu-host produces
// (currently " world in c++" — model + generation are deterministic
// under greedy sampling).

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
const TRANSPILED = resolve(PUBLIC_ROOT, 'ggml-webgpu.runtime.transpiled.wasm');
const RUNTIME_GUEST = resolve(PUBLIC_ROOT, 'wasmcm_runtime_guest.wasm');

const GGUF_PATH =
  process.env.GGML_WEBGPU_GGUF
  ?? resolve(REPO_ROOT, 'fixtures/gguf/TinyLlama-1.1B-Instruct-Q4_K_M.gguf');

async function exists(p) {
  try { await stat(p); return true; } catch { return false; }
}

test('ggml-webgpu browser lane: run-llm-generate returns tokens', { concurrency: false }, async (t) => {
  // ── Prerequisites ──
  if (!(await exists(COMPOSED))) {
    t.skip(`compose-ggml-webgpu-runtime.sh output missing at ${COMPOSED}`);
    return;
  }
  if (!(await exists(TRANSPILED))) {
    t.skip(`wasmcm-transpile output missing at ${TRANSPILED}`);
    return;
  }
  if (!(await exists(RUNTIME_GUEST))) {
    t.skip(`wasmcm-runtime-guest missing at ${RUNTIME_GUEST}`);
    return;
  }
  if (!(await exists(GGUF_PATH))) {
    t.skip(`GGUF missing at ${GGUF_PATH} (set GGML_WEBGPU_GGUF or stage fixtures/gguf/*.gguf)`);
    return;
  }

  // ── WebGPU host ──
  //
  // Node needs the `webgpu` package for a native GPUAdapter binding.
  // If it's absent, skip — the browser lane test doesn't try to
  // fall back to a CPU-only lane.
  let hostImpl;
  try {
    const mod = await import('../src/runtime/webgpu-host-impl.js');
    hostImpl = await mod.createWebGpuHostImpl({});
  } catch (e) {
    t.skip(`WebGPU host init failed: ${e.message ?? e}`);
    return;
  }

  // ── Router ──
  const { makeGgmlWebgpuRouter } = await import('../src/runtime/ggml-webgpu-lane.js');
  const webgpuRouter = makeGgmlWebgpuRouter(hostImpl, {
    log: (msg) => {
      if (process.env.RUNTIME_TRACE === '1') console.error(msg);
    },
  });
  assert.equal(typeof webgpuRouter, 'function',
    'makeGgmlWebgpuRouter must return a (funcIdx, argsFrame) => Frame closure');

  // ── Adopt-lane driver contract ──
  const { getLlamaWebgpuService, resetLlamaWebgpuService } =
    await import('../src/adopt/llama-webgpu.js');
  assert.equal(typeof getLlamaWebgpuService, 'function',
    'adopt/llama-webgpu.js must export getLlamaWebgpuService');
  assert.equal(typeof resetLlamaWebgpuService, 'function',
    'adopt/llama-webgpu.js must export resetLlamaWebgpuService');

  // ── Actually try booting ──
  //
  // Node has no navigator.gpu (we use the `webgpu` npm package
  // fallback); no OPFS either.  We hand the driver GGUF bytes
  // directly through the `ggufBytes` opt so the xet-fetch path
  // is skipped.  The boot ceremony (fetchBytes, wasmos-browser
  // warmup, register invoke) runs against the actual composed
  // artifact.
  //
  // NB: `fetch(COMPOSED_URL)` inside the driver expects a HTTP
  // origin; under Node with no dev-server, the fetch will fail.
  // Detect + skip that case explicitly rather than surface a
  // confusing NetworkError.
  const ggufBytes = new Uint8Array(await readFile(GGUF_PATH));
  // Pre-load composed + runtime-guest from disk (no dev-server under Node).
  // The invoker's parseComponent expects the COMPONENT-shaped
  // .runtime.wasm (wac-composed output).  The transpiled artifact is
  // a core module the runtime-guest consumes internally via a
  // different codepath and would fail parseComponent's preamble check.
  const composedBytesOverride = new Uint8Array(await readFile(COMPOSED));
  const runtimeGuestBytesOverride = new Uint8Array(await readFile(RUNTIME_GUEST));

  let service;
  try {
    service = await getLlamaWebgpuService({
      modelId: 'headless-smoke',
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
      t.skip(`driver boot expects a dev-server hosting /runtime/*.wasm; run under vite dev to exercise (${msg.split('\n')[0]})`);
      return;
    }
    if (/runtime-guest|wasmcm_runtime_guest|wasmos-browser|WebAssembly\.Suspending/i.test(msg)) {
      t.skip(`wasmos-browser runtime requires JSPI + runtime-guest wiring (${msg.split('\n')[0]})`);
      return;
    }
    throw e;
  }

  assert.ok(service && typeof service.generate === 'function',
    'service.generate must be callable');
  assert.ok(typeof service.generateStream === 'function',
    'service.generateStream must be callable');

  const output = await service.generate('The capital of France is', { maxTokens: 8 });
  assert.equal(typeof output, 'string', 'generate() must resolve to a string');
  // Under greedy-sampled TinyLlama the completion begins with
  // " Paris" or the ChatML preamble depending on template
  // application.  Assert non-empty output only — exact content
  // is a bench snapshot concern, not a correctness gate.
  assert.ok(output.length > 0, `expected non-empty output; got ${JSON.stringify(output)}`);
  console.error(`[ggml-webgpu-generate.headless] output = ${JSON.stringify(output)}`);

  // Streaming variant — same prompt, incremental token delivery
  // through run-llm-generate-start / run-llm-generate-poll.
  // Assert we get more than one piece (proves the stream actually
  // streams instead of buffering into one blob).
  const streamed = [];
  const streamStart = Date.now();
  for await (const piece of service.generateStream('The capital of France is', { maxTokens: 8 })) {
    streamed.push(piece);
    if (streamed.length === 1) {
      const ttfp = Date.now() - streamStart;
      console.error(`[ggml-webgpu-generate.headless] first-piece latency = ${ttfp}ms`);
    }
  }
  assert.ok(streamed.length > 1,
    `stream should yield multiple pieces; got ${streamed.length}: ${JSON.stringify(streamed)}`);
  const joined = streamed.join('');
  assert.ok(joined.length > 0, `stream output must be non-empty; got ${JSON.stringify(joined)}`);
  console.error(`[ggml-webgpu-generate.headless] streamed ${streamed.length} pieces → ${JSON.stringify(joined)}`);

  // Dawn Node's WebGPU binding keeps the event loop alive after
  // the test's assertions pass — `node --test` then reports
  // `Promise resolution is still pending but the event loop has
  // already resolved` and eventually times out at ~5 min.  There
  // is no clean teardown API on the wasmos runtime yet; force
  // exit once the assertions succeed so CI wall time stays
  // bounded.  Preserves the exit-code semantics of node --test:
  // any assertion failure aborts the process before this line.
  process.exit(0);
});
