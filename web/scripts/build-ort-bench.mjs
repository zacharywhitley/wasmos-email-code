#!/usr/bin/env node
// Prepares `web/public/ort-bench/` for the Playwright driver at
// `web/test/bench-runtime-ort-wasm-browser.mjs`.
//
// Copies:
//   - Fork ORT-wasm component (../../onnxruntime-wasm/build-wasi-sdk/link/*.wasm)
//   - Fork model fixtures (mobilenetv2.ort + mobilenetv2-fused.ort + sample)
//   - wasmos-browser runtime-guest.wasm from node_modules
// Bundles:
//   - test/ort-bench-entry.mjs -> public/ort-bench/bench.js via esbuild,
//     aliasing Node-only imports (webgpu, node:*) to browser-safe
//     stubs so `@tegmentum/onnxruntime-wasm-js` loads cleanly in
//     Chrome.

import { copyFile, mkdir } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { dirname, resolve } from 'node:path';
import { spawnSync } from 'node:child_process';

const HERE = dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = resolve(HERE, '..');
const REPO_ROOT = resolve(WEB_ROOT, '..');
const ORT_WASM_ROOT = process.env.ORT_WASM_ROOT
  || resolve(REPO_ROOT, '..', 'onnxruntime-wasm');
const OUT_DIR = resolve(WEB_ROOT, 'public', 'ort-bench');

async function stage(src, dst) {
  await copyFile(src, dst);
  process.stdout.write(`  copied ${src} -> ${dst}\n`);
}

async function main() {
  await mkdir(OUT_DIR, { recursive: true });

  await stage(
    resolve(ORT_WASM_ROOT, 'build-wasi-sdk/link/onnxruntime-wasi.component.wasm'),
    resolve(OUT_DIR, 'component.wasm'),
  );
  for (const name of ['mobilenetv2.ort', 'mobilenetv2-fused.ort', 'mobilenetv2_sample.bin']) {
    await stage(
      resolve(ORT_WASM_ROOT, 'tests/fixtures', name),
      resolve(OUT_DIR, name),
    );
  }
  await stage(
    resolve(WEB_ROOT, 'node_modules/@tegmentum/wasmos-browser/runtime-guest/wasmcm_runtime_guest.wasm'),
    resolve(OUT_DIR, 'runtime-guest.wasm'),
  );

  // esbuild bundle
  const args = [
    'esbuild',
    resolve(WEB_ROOT, 'test/ort-bench-entry.mjs'),
    '--bundle',
    '--format=esm',
    `--outfile=${resolve(OUT_DIR, 'bench.js')}`,
    '--platform=browser',
    `--alias:webgpu=${resolve(WEB_ROOT, 'test/webgpu-node-stub.js')}`,
    `--alias:node:path=${resolve(WEB_ROOT, 'test/node-empty-stub.js')}`,
    `--alias:node:url=${resolve(WEB_ROOT, 'test/node-empty-stub.js')}`,
    `--alias:node:fs=${resolve(WEB_ROOT, 'test/node-empty-stub.js')}`,
    `--alias:node:fs/promises=${resolve(WEB_ROOT, 'test/node-empty-stub.js')}`,
    `--alias:node:module=${resolve(WEB_ROOT, 'test/node-empty-stub.js')}`,
    '--define:process={"env":{},"versions":{}}',
  ];
  const r = spawnSync('npx', ['--yes', ...args], {
    stdio: ['ignore', 'inherit', 'inherit'],
    cwd: WEB_ROOT,
  });
  if (r.status !== 0) {
    process.exit(r.status ?? 1);
  }
  process.stdout.write(`\nready — open http://localhost:PORT/ort-bench/ in a JSPI-enabled Chrome\n`);
}

main().catch((e) => { console.error(e); process.exit(1); });
