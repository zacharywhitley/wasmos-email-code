// Playwright-driven Chrome + JSPI bench for the fork's ORT-wasm
// MobileNetV2 path — the actual browser number we've been trying to
// approximate via the Node+JSPI proxy at bench-runtime-ort-wasm.mjs.
//
// Companion to `web/public/ort-bench/` (index.html + bench.js).
// Boots vite preview OR reuses `ORT_BENCH_BASE_URL`, opens Chromium
// with `--enable-experimental-webassembly-features` +
// `--js-flags=--experimental-wasm-jspi`, navigates to
// `/ort-bench/?model=<name>&runs=<N>`, and scrapes `RUN:` lines from
// console output.
//
// Usage:
//   npm run build && npm run preview  # in one shell
//   ORT_BENCH_BASE_URL=http://localhost:4173 \
//     node test/bench-runtime-ort-wasm-browser.mjs
//
// Or fully-automated (spins vite preview itself, expects `npm run
// build` first):
//   node test/bench-runtime-ort-wasm-browser.mjs
//
// Env:
//   ORT_BENCH_BASE_URL — reuse an existing server; skip vite spin-up.
//   ORT_BENCH_MODEL    — `mobilenetv2.ort` (default) or
//                        `mobilenetv2-fused.ort`.
//   ORT_BENCH_INNER_RUNS — 20 by default.

import { spawn } from 'node:child_process';
import { setTimeout as delay } from 'node:timers/promises';

const BASE_URL = process.env.ORT_BENCH_BASE_URL;
const MODEL = process.env.ORT_BENCH_MODEL || 'mobilenetv2.ort';
const INNER_RUNS = parseInt(process.env.ORT_BENCH_INNER_RUNS || '20', 10);

async function serverReachable(url) {
  try {
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), 800);
    const r = await fetch(url, { signal: controller.signal });
    clearTimeout(timer);
    return r.ok || r.status === 404;
  } catch {
    return false;
  }
}

async function bootPreview() {
  const port = 4880;
  const url = `http://localhost:${port}`;
  console.log('[bench-browser] booting python http.server on', port);
  // The bench.js under `public/ort-bench/` is pre-bundled by esbuild;
  // no transform pass is needed, so a plain static server is enough
  // (and avoids vite trying to transpile the sibling React app).
  const proc = spawn(
    'python3', ['-m', 'http.server', String(port), '--bind', '127.0.0.1'],
    {
      stdio: ['ignore', 'inherit', 'inherit'],
      cwd: `${process.cwd()}/public`,
    },
  );
  const start = Date.now();
  while (Date.now() - start < 30_000) {
    if (await serverReachable(url)) return { proc, url };
    await delay(250);
  }
  proc.kill('SIGTERM');
  throw new Error('vite preview did not come up within 30s');
}

async function main() {
  const { chromium } = await import('playwright');

  let url = BASE_URL;
  let previewProc = null;
  if (!url) {
    const boot = await bootPreview();
    url = boot.url;
    previewProc = boot.proc;
  }

  // Playwright's `chromium-headless-shell` falls back to SwiftShader
  // (software rendering) for WebGPU. To hit Metal on macOS we need
  // "new-headless" mode + system Chrome (or the full Chromium build).
  // `channel: 'chromium'` opts into Playwright's full Chromium; setting
  // `headless: false` also works but is visible.
  // headless: false gets us hardware WebGPU (Metal on macOS) —
  // Playwright's chromium-headless-shell falls back to SwiftShader
  // for WebGPU and runs ~10× slower.
  const browser = await chromium.launch({
    headless: process.env.ORT_BENCH_HEADFUL === '0',
    channel: process.env.ORT_BENCH_CHANNEL || undefined,
    args: [
      '--enable-experimental-webassembly-features',
      '--js-flags=--experimental-wasm-jspi',
      '--enable-features=WebGPU',
      '--enable-unsafe-webgpu',
    ],
  });
  const context = await browser.newContext();
  const page = await context.newPage();

  const runLines = [];
  const errorLines = [];
  page.on('console', (msg) => {
    const text = msg.text();
    if (text.startsWith('RUN:')) runLines.push(text);
    if (msg.type() === 'error') errorLines.push(text);
    process.stdout.write(text + '\n');
  });
  page.on('pageerror', (e) => {
    errorLines.push(String(e));
    process.stderr.write(`pageerror: ${e}\n`);
  });

  const benchUrl = `${url}/ort-bench/?model=${encodeURIComponent(MODEL)}&runs=${INNER_RUNS}`;
  console.log('[bench-browser] navigating', benchUrl);
  await page.goto(benchUrl, { waitUntil: 'domcontentloaded' });

  // Wait until BENCH_DONE appears in the on-page log, or timeout.
  const deadline = Date.now() + 5 * 60_000;
  while (Date.now() < deadline) {
    const done = await page.evaluate(() => {
      const el = document.getElementById('log');
      return el ? el.textContent.includes('BENCH_DONE') : false;
    });
    if (done) break;
    await delay(500);
  }

  await browser.close();
  if (previewProc) previewProc.kill('SIGTERM');

  if (errorLines.length > 0) {
    console.error('[bench-browser] page errors:');
    for (const e of errorLines) console.error('  ', e);
    process.exitCode = 1;
  }
  console.log(`[bench-browser] collected ${runLines.length} RUN: lines`);
}

main().catch((e) => {
  console.error('[bench-browser] failed:', e);
  process.exit(1);
});
