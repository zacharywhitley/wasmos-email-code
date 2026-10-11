// Browser-lane Speech end-to-end headless test.  Boots the ORT-
// backed `inflect.runtime.wasm` through wasmos-browser + JSPI,
// runs `tegmentum:ai/speech#synthesize`, and asserts a non-empty
// PCM audio buffer.  Sibling of `web/test/vlm-webgpu-generate.
// headless.mjs`.
//
// Corresponds to arc item 3 in
// `docs/speech-lane-retrofit-arc-2026-09-29.md`.
//
// KNOWN FAILURE (2026-09-29): the synthesize call itself traps
// on `codec: unknown value tag 28` — a wasmos-side codec DCE
// issue described in the arc plan (§4 Residual blocker).  The
// smoke still exercises the arc's coverage claim: it verifies
// (a) boot + fresh runtime-guest instantiation, (b) primitives-
// V2 wire order matches the freshly-composed inflect, (c) the
// retrofit'd 6-slot ORT router surface loads and can be
// invoked.  The trap is below the boot boundary and needs a
// wasmos fix.  Marking this SKIP would hide the arc's landed
// artifact; leaving it failing keeps the residual visible.
//
// # Prerequisites (auto-skip on absence)
//
//   * web/public/runtime/inflect.runtime.wasm — the freshly
//     composed ORT-lane component (rebuild with `bash scripts/
//     compose.sh && WASI_RS_DIST=~/git/_archive/wasi-rs/dist
//     WASM_CM_ROOT=~/git/wasmos/wasm-cm WASMCM_TRANSPILE=~/git/
//     wasmos/wasm-cm/target/release/wasmcm-transpile bash
//     scripts/compose-runtime.sh`).
//   * web/public/runtime/wasmcm_runtime_guest.wasm
//   * ~/git/inflect-tts/inference-nodejs/models/nano — encoder.
//     onnx + decoder.onnx + config.json + manifest.json.  Set
//     INFLECT_TTS_ROOT to override.
//   * crates/phonemizer-provider-piper/vendor/espeak-ng-data —
//     phonemizer runtime data.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFile, stat } from 'node:fs/promises';
import * as fs from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, resolve } from 'node:path';

const HERE = dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = resolve(HERE, '..');
const REPO_ROOT = resolve(WEB_ROOT, '..');
const PUBLIC_ROOT = resolve(WEB_ROOT, 'public/runtime');

const COMPOSED = resolve(PUBLIC_ROOT, 'inflect.runtime.wasm');
const RUNTIME_GUEST = resolve(PUBLIC_ROOT, 'wasmcm_runtime_guest.wasm');

const INFLECT_TTS_ROOT = process.env.INFLECT_TTS_ROOT
  || resolve(process.env.HOME || '/', 'git/inflect-tts');
const MODEL_DIR = resolve(INFLECT_TTS_ROOT, 'inference-nodejs/models/nano');
const ESPEAK_DATA_DIR = resolve(
  REPO_ROOT,
  'crates/phonemizer-provider-piper/vendor/espeak-ng-data',
);

const TEXT = process.env.SPEECH_TEXT || 'hello world';
const SEED = Number(process.env.SPEECH_SEED ?? 7);

async function exists(p) {
  try { await stat(p); return true; } catch { return false; }
}

// The panel loads composed / runtime-guest bytes through fetch()
// against the vite dev server; Node has no dev server, so shim
// fetch() to read `/runtime/*` paths straight from disk.  Same
// pattern as bench-runtime-tvm-wasm.mjs uses.
function installFetchShim() {
  globalThis.fetch = async (url) => {
    const asString = typeof url === 'string'
      ? url
      : (url && typeof url.href === 'string' ? url.href : String(url));
    if (asString.startsWith('/runtime')) {
      const rel = asString.slice('/runtime'.length);
      const path = `${PUBLIC_ROOT}${rel}`;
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
    throw new Error(`speech-generate.headless fetch shim: refusing unsupported URL '${asString}'`);
  };
}

test('speech: inflect.runtime.wasm end-to-end synthesize', {
  concurrency: false,
  timeout: 120_000,
}, async (t) => {
  if (!(await exists(COMPOSED))) {
    t.skip(`composed wasm missing at ${COMPOSED}`);
    return;
  }
  if (!(await exists(RUNTIME_GUEST))) {
    t.skip(`runtime-guest missing at ${RUNTIME_GUEST}`);
    return;
  }
  if (!(await exists(resolve(MODEL_DIR, 'encoder.onnx')))) {
    t.skip(`ORT model dir missing at ${MODEL_DIR} (set INFLECT_TTS_ROOT to override)`);
    return;
  }
  if (!(await exists(ESPEAK_DATA_DIR))) {
    t.skip(`espeak-ng-data missing at ${ESPEAK_DATA_DIR}`);
    return;
  }

  installFetchShim();
  if (!globalThis.crypto) {
    globalThis.crypto = (await import('node:crypto')).webcrypto;
  }

  const {
    configureRuntimePipeline,
    synthesize,
  } = await import(new URL('../src/runtime/speech.js', import.meta.url));
  const { createNodeFsProviderFromModule } =
    await import(new URL('../src/runtime/wasi-fs-impl.js', import.meta.url));

  configureRuntimePipeline({
    fsProvider: createNodeFsProviderFromModule(fs, [
      { virtualPath: '/models/inflect-nano', hostPath: MODEL_DIR },
      { virtualPath: '/espeak-ng-data', hostPath: ESPEAK_DATA_DIR },
    ]),
    // Wire order verified via `wasm-tools print
    // inflect.runtime.wasm` — mirrors SpeechRuntimePanel.jsx.
    primitivesNames: [
      'fs-open', 'fs-close', 'fs-stat', 'fs-preopen-count', 'fs-preopen-name',
      'fs-pread', 'fs-pwrite', 'fs-stat-at',
      'args-count', 'args-get', 'env-count', 'env-get-at', 'proc-exit',
      'clock-monotonic-now-ns', 'clock-wall-now-ns', 'clock-monotonic-resolution-ns',
      'stream-stdin-read', 'stream-stdout-write', 'stream-stderr-write',
      'fs-read', 'fs-write', 'random-get-bytes',
    ],
    skipInterfaces: [
      'wasi:cli/terminal-input@0.2.3',
      'wasi:cli/terminal-output@0.2.3',
      'wasi:cli/terminal-stdin@0.2.3',
      'wasi:cli/terminal-stdout@0.2.3',
      'wasi:cli/terminal-stderr@0.2.3',
    ],
  });

  const t0 = Date.now();
  const audio = await synthesize(TEXT, { seed: SEED });
  const wall = Date.now() - t0;

  assert.ok(audio, 'synthesize should return an audio record');
  assert.ok(audio.samples instanceof Float32Array || Array.isArray(audio.samples),
    `expected samples buffer (got ${typeof audio.samples})`);
  const samples = audio.samples instanceof Float32Array
    ? audio.samples
    : Float32Array.from(audio.samples);
  assert.ok(samples.length > 0,
    `expected non-empty audio samples, got ${samples.length}`);
  assert.equal(typeof audio.sampleRate, 'number',
    'audio.sampleRate must be a number');
  assert.ok(audio.sampleRate >= 8000 && audio.sampleRate <= 96000,
    `sampleRate ${audio.sampleRate} out of plausible range`);

  // Amplitude check — silent output ("3 seconds of nothing") is a
  // real regression that a length-only assertion would miss.
  let peak = 0;
  let sumsq = 0;
  for (let i = 0; i < samples.length; i++) {
    const x = Math.abs(samples[i]);
    if (x > peak) peak = x;
    sumsq += samples[i] * samples[i];
  }
  const rms = Math.sqrt(sumsq / samples.length);

  const audioSec = samples.length / audio.sampleRate;
  console.error(
    `[speech.headless] text=${JSON.stringify(TEXT)} `
    + `samples=${samples.length} rate=${audio.sampleRate} `
    + `duration=${audioSec.toFixed(2)}s wall=${wall}ms `
    + `peak=${peak.toFixed(4)} rms=${rms.toFixed(4)}`,
  );
  assert.ok(peak > 0.01,
    `audio is silent — peak amplitude ${peak.toFixed(6)} (expected > 0.01). `
    + `Sample count is fine (${samples.length}) but content is zeros.`);

  // wgpu-native / ORT-wasm keep the event loop alive; force-exit
  // so `node --test` returns.  Mirrors vlm-webgpu-generate.
  process.exit(0);
});
