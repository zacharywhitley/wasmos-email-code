// Browser-side bench that mirrors bench-runtime-ort-wasm.mjs — the
// Node+JSPI driver — but loads inside a real Chrome + JSPI process
// launched by Playwright. Bundled to a single JS file via esbuild so
// the fork's `@tegmentum/onnxruntime-wasm-js` package (and its
// wasmos-browser peer-dep) resolves without a bundler in-page.

import { InferenceSession, Tensor, configureLoader } from '@tegmentum/onnxruntime-wasm-js';

// Point the loader at the assets we staged under /ort-bench/. Both
// URLs are same-origin so fetch() needs no CORS.
configureLoader({
  runtimeGuestUrl: new URL('./runtime-guest.wasm', window.location.href).href,
  componentUrl:    new URL('./component.wasm',    window.location.href).href,
});

async function fetchBytes(url) {
  const r = await fetch(url);
  if (!r.ok) throw new Error(`fetch ${url} -> ${r.status}`);
  return new Uint8Array(await r.arrayBuffer());
}

async function main() {
  const params = new URLSearchParams(window.location.search);
  const modelName = params.get('model') || 'mobilenetv2.ort';
  const innerRuns = Math.max(1, parseInt(params.get('runs') || '20', 10));

  const log = (line) => {
    console.log(line);
    const el = document.getElementById('log');
    if (el) el.textContent += line + '\n';
  };

  log(`bench: model=${modelName} inner_runs=${innerRuns}`);
  // Report WebGPU adapter info so a slow bench doesn't look
  // mysterious — SwiftShader (headless) is many-times slower than
  // Metal / Dawn on the same box.
  try {
    if (navigator.gpu) {
      const adapter = await navigator.gpu.requestAdapter();
      if (adapter) {
        const info = adapter.info || (await adapter.requestAdapterInfo?.());
        log(`webgpu-adapter: vendor=${info?.vendor} architecture=${info?.architecture} device=${info?.device} description=${info?.description}`);
      } else {
        log('webgpu-adapter: navigator.gpu.requestAdapter() returned null');
      }
    } else {
      log('webgpu-adapter: navigator.gpu undefined');
    }
  } catch (e) { log(`webgpu-adapter probe failed: ${e}`); }

  const wallT0 = performance.now();
  const [modelBytes, sampleBytes] = await Promise.all([
    fetchBytes(`./${modelName}`),
    fetchBytes('./mobilenetv2_sample.bin'),
  ]);
  const sampleF32 = new Float32Array(
    sampleBytes.buffer, sampleBytes.byteOffset, sampleBytes.byteLength / 4,
  );

  const session = await InferenceSession.create(modelBytes, {
    executionProviders: ['webgpu'],
  });
  const input = new Tensor('float32', sampleF32, [1, 3, 224, 224]);
  const feeds = { [session.inputNames[0]]: input };

  for (let i = 0; i < innerRuns; i++) {
    const t0 = performance.now();
    const results = await session.run(feeds);
    const inferenceMs = performance.now() - t0;
    const wallMs = performance.now() - wallT0;

    const logits = results[session.outputNames[0]].data;
    let argmax = 0;
    for (let j = 1; j < logits.length; j++) {
      if (logits[j] > logits[argmax]) argmax = j;
    }
    const argmaxValue = logits[argmax];
    const samples = logits.length;

    log(
      `RUN: inference_ms=${inferenceMs.toFixed(1)} `
      + `wall_ms=${wallMs.toFixed(1)} `
      + `argmax=${argmax} argmax_value=${argmaxValue.toFixed(4)} `
      + `samples=${samples} warm=${i === 0 ? 0 : 1}`,
    );
  }

  log('BENCH_DONE');
}

main().catch((e) => {
  console.error(`bench-error: ${e && e.stack ? e.stack : e}`);
  const el = document.getElementById('log');
  if (el) el.textContent += `bench-error: ${e && e.stack ? e.stack : e}\n`;
});
