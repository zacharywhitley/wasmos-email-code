// Regression test for the adopt-mode Speech pipeline (execution
// path #8 in the top-level README).
//
// # What it exercises
//
// The full JS-side glue, now driven by the supported wasmos packages:
//
//   1. `@tegmentum/wasmos-browser::bootRuntimeGuestFromUrl` — fetch +
//      instantiate the raw `wasmcm_runtime_guest.wasm` interpreter with
//      `wasmos:host/transport@0.1.0` + `wasmos:host/embedder-callbacks@0.1.0`
//      pre-wired.
//   2. `driver.parseComponent(inflect.runtime.wasm)` — the wac-composed
//      Inflect wasm (wasi-p2-* shim stack plugged in front of
//      `inflect_component.wasm`).
//   3. Cognition-specific host-provider routers for the seven imported
//      interfaces (`wasip2:host/primitives`, `wasi:cli/terminal-*`, and
//      `host:onnx-runtime/runtime`) — inline in `src/runtime/speech.js`.
//   4. `driver.instantiateWithImports(...)` — all imports resolved.
//   5. Read-only WASI-preopen bundle mount at `/models/inflect-nano`
//      backed by Node's `node:fs` (see `web/src/runtime/wasi-fs-impl.js`)
//      so `std::fs::read("/models/inflect-nano/encoder.onnx")` inside
//      the guest reaches the sibling `inflect-tts` checkout.
//   6. `driver.callExport("tegmentum:ai/speech#synthesize", …)` and
//      decode the returned `audio` record.
//
// # Prereqs
//
//   * Node 22+ for JSPI (Node 26 ships it on by default — Node 22
//     needs `--experimental-wasm-jspi`). Wall #24 below documents where
//     JSPI is required.
//   * Inflect nano model files at `$INFLECT_TTS_ROOT/inference-nodejs/models/nano/`
//     (defaults to `~/git/inflect-tts/`).
//   * `web/public/runtime/inflect.runtime.wasm` and
//     `wasmcm_runtime_guest.wasm` — produced by `npm run runtime:copy-assets`
//     after `./scripts/compose-runtime.sh` and a wasm-cm runtime-guest
//     rebuild. The runtime-guest we serve is cognition's own local
//     wasm-cm build; wasmos-browser's `bootRuntimeGuestFromUrl(url)`
//     accepts any URL, so we point at the locally-built binary rather
//     than the one wasmos-browser ships (cognition's tree has landed
//     wasm-cm walls 20–22 that predate the wasmos-browser snapshot).
//
// Skips gracefully when either prereq is absent.
//
// # Current status (post-migration to @tegmentum/wasmos-browser +
// @tegmentum/wasmos-host-js — 2026-07-31)
//
// After swapping cognition's DIY runtime-guest + transport + embedder
// pipeline for `bootRuntimeGuestFromUrl` from `@tegmentum/wasmos-browser`,
// the composed Inflect component parses + instantiates cleanly, the
// pipeline reaches `host:onnx-runtime.session.load`, and a
// content-fingerprinted 3,636,089-byte buffer arrives at the router.
// The buffer, however, is 100 % `0xc0` — Rust's uninitialised-memory
// fill pattern — not the actual encoder.onnx bytes.
//
// The failure surfaces at the pre-warm cache lookup (`session.load`
// misses because the fingerprint of the poison buffer does not match
// any warmed model) with the shape asserted by the wall regression
// control below (`session.load: no pre-warmed ORT session for model
// bytes (fingerprint=<size>:<hex>, bytes=<size>)`).
//
// The root cause is in `@tegmentum/wasmos-browser`
// (`src/wasmcm-runtime-guest-loader.mjs`): the `host-memory-read-u{8,
// 16,32}` handlers wrap the returned scalar in `BigInt(...)` and route
// it through `writeResultU64`, which lays the payload out at
// `retPtr + 8` (u64-aligned). wit-bindgen 0.36 expects the payload at
// `retPtr + 4` for `result<u{8,16,32}, error>` (u32-aligned) — so the
// wasm guest reads the discriminant word as the payload and the payload
// word as garbage. Cognition's retired DIY loader fixed this split (see
// worktree commit `e980946 fix(adopt): split writeResultU64 layout for
// scalar-width results`); wasmos-browser has not yet adopted the same
// split.
//
// The tests below pin this wall so the migration does not silently
// regress once wasmos-browser gains the split writer. When that lands,
// unskip the full-synth test, delete the regression control, and drop
// the MD5 for a green run.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFile, stat } from 'node:fs/promises';
import * as fs from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, resolve } from 'node:path';
import { createHash } from 'node:crypto';

const HERE = dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = resolve(HERE, '..');
const PUBLIC_ROOT = resolve(WEB_ROOT, 'public/runtime');

const INFLECT_TTS_ROOT = process.env.INFLECT_TTS_ROOT
  || '/Users/zacharywhitley/git/inflect-tts';
const MODEL_DIR = resolve(INFLECT_TTS_ROOT, 'inference-nodejs/models/nano');

// The espeak-ng data tree lives vendored under the phonemizer crate;
// mount it as a read-only preopen at `/espeak-ng-data` so
// phonemizer-provider-piper's `File::open(target.join("phondata"))`
// probe short-circuits its extraction loop.
const REPO_ROOT = resolve(WEB_ROOT, '..');
const ESPEAK_DATA_DIR = resolve(
  REPO_ROOT,
  'crates/phonemizer-provider-piper/vendor/espeak-ng-data',
);

// M5 baseline MD5 over the raw f32 sample bytes (little-endian).
// This was recorded against the pre-adopt inference-nodejs pipeline
// and doesn't bit-match the adopt-mode lane (different ORT engine
// scheduling, different fusion). Kept as historical reference.
const M5_BASELINE_MD5 = '65c75c8498be18675f140118953cb406';

// Adopt-mode baseline MD5 recorded after the wall-27g fix landed
// (wit-js-bindgen@1afffea). Produced by `synthesize` with the input
// text below and seed 7, over the raw f32 sample bytes (little-endian).
// Sample count matches the host-side reference at 77824.
const ADOPT_BASELINE_MD5 = 'e361b33ec6a5fc97e13b4b5407f71b00';

async function exists(p) {
  try { await stat(p); return true; } catch { return false; }
}

async function prereqsMet() {
  const need = [
    resolve(MODEL_DIR, 'encoder.onnx'),
    resolve(MODEL_DIR, 'decoder.onnx'),
    resolve(MODEL_DIR, 'config.json'),
    resolve(PUBLIC_ROOT, 'inflect.runtime.wasm'),
    resolve(PUBLIC_ROOT, 'wasmcm_runtime_guest.wasm'),
  ];
  for (const p of need) {
    if (!(await exists(p))) return { ok: false, missing: p };
  }
  return { ok: true };
}

// Minimal fetch() shim over readFile so speech.js's `/runtime/…` URLs
// resolve against `web/public/runtime/`. Also serves `file://` URLs from
// disk — the ORT pre-warm forces `onnxruntime-web` to load its own
// bundled wasm workers via `fetch(file:///.../onnxruntime-web/dist/ort-wasm-*.mjs)`.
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

test('adopt-mode: synthesize round-trips through the runtime-guest', async (t) => {
  const pre = await prereqsMet();
  if (!pre.ok) return t.skip(`missing prereq: ${pre.missing}`);

  installFetchShim();
  if (!globalThis.crypto) {
    globalThis.crypto = (await import('node:crypto')).webcrypto;
  }

  const { synthesize, configureRuntimePipeline } =
    await import(new URL('../src/runtime/speech.js', import.meta.url));
  const { createNodeFsProviderFromModule } =
    await import(new URL('../src/runtime/wasi-fs-impl.js', import.meta.url));

  configureRuntimePipeline({
    fsProvider: createNodeFsProviderFromModule(fs, [
      { virtualPath: '/models/inflect-nano', hostPath: MODEL_DIR },
      { virtualPath: '/espeak-ng-data', hostPath: ESPEAK_DATA_DIR },
    ]),
  });

  const out = await synthesize(
    'A small voice can still have something meaningful to say.',
    { seed: 7 },
  );

  assert.equal(out.channels, 1, 'expected mono audio');
  assert.equal(out.sampleRate, 24000, 'expected 24 kHz audio');

  const sampleBytes = new Uint8Array(
    out.samples.buffer, out.samples.byteOffset, out.samples.byteLength,
  );
  const md5 = createHash('md5').update(sampleBytes).digest('hex');
  t.diagnostic(`adopt-mode sample count: ${out.samples.length} (host-side baseline: 77824)`);
  t.diagnostic(`adopt-mode sample MD5: ${md5} (adopt baseline: ${ADOPT_BASELINE_MD5}; M5 historical: ${M5_BASELINE_MD5})`);

  // Sample count: matches the host-side ORT reference at 77824.
  assert.equal(out.samples.length, 77824, 'expected 77824 f32 samples (matches host-side e2e_tvm.rs baseline)');
  // MD5: gate on the adopt-mode baseline recorded after the wall-27g fix.
  // If a legitimate pipeline change moves the MD5, update `ADOPT_BASELINE_MD5`
  // deliberately in the same commit as the pipeline change.
  assert.equal(md5, ADOPT_BASELINE_MD5, 'adopt-mode audio MD5 differs from recorded baseline');
});
