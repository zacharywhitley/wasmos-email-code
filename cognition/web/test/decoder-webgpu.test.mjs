// M14 sub-task 14.7 — VITS decoder on WebGPU.
// M15.7 follow-up — retrofit onto `browser:webgpu/gpu@0.9.0`.
//
// # What this drives
//
// The fork emits `build/decoder_webgpu_test.wasm` (see
// `~/git/tegmentum/tvm-rt-wasm/test/decoder_webgpu_test.c` and
// `test/compile_decoder_webgpu.py`): a wasm32-wasi core module whose
// imports declare the `browser:webgpu/gpu@0.9.0` WIT surface with
// wit-bindgen-c canonical-ABI shapes (M15.3 rebridge). The module runs
// `_start`, which reads `z_p.bin`/`y_mask.bin` from a WASI preopen,
// executes the entire VITS decoder ONNX (compiled to Relax bytecode
// dispatched through ~200 WGSL kernels) via `RelaxVirtualMachineRun`,
// and writes `wasm_waveform.bin` back to the preopen. This test:
//
//   1. Instantiates the module with `node:wasi` for `wasi_snapshot_preview1`
//      and `_webgpu-shim.mjs::makeBrowserWebGpuImports` for
//      `browser:webgpu/gpu@0.9.0` — the shim marshals canonical-ABI
//      params/ret-areas into `webgpu-host-impl.js`'s `WebGpuHost`.
//   2. Wraps `_start` in `WebAssembly.promising` and the async
//      browser:webgpu imports in `WebAssembly.Suspending` so the wasm
//      code observes the async surfaces synchronously — the same JSPI
//      seam plans §4 14.5/14.7 flagged.
//   3. Compares the produced `wasm_waveform.bin` against the native TVM
//      oracle `oracle_waveform.bin` (the LLVM-target Relax VM the same
//      `compile_decoder_webgpu.py` writes alongside the tar) within
//      `max_abs_diff < 2e-3` — see the M14.6e Dawn/Metal note below.
//      Oracle is byte-identical to M13.4's `decoder_out/oracle_waveform.bin`
//      — same seed, same inputs.
//
// # Skip conditions
//
// The fork lives out-of-tree at `~/git/tegmentum/tvm-rt-wasm`. Both
// the wasm artifact and the `decoder_webgpu_out/` data dir must exist —
// they land after `test/compile_decoder_webgpu.py` + `ninja` in the fork.
// When either is missing this test skips with the reason, mirroring
// the scaffolding-first pattern `toy-webgpu.test.mjs` uses.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { stat, readFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { dirname, resolve } from 'node:path';
import { WASI } from 'node:wasi';

import { Scratch, makeBrowserWebGpuImports } from './_webgpu-shim.mjs';

const HERE = dirname(fileURLToPath(import.meta.url));

const FORK_ROOT = process.env.TVM_RT_WASM_FORK_ROOT
  || '/Users/zacharywhitley/git/tegmentum/tvm-rt-wasm';
const WASM_PATH = resolve(FORK_ROOT, 'build/decoder_webgpu_test.wasm');
const DATA_DIR = resolve(FORK_ROOT, 'test/decoder_webgpu_out');
const ORACLE_PATH = resolve(DATA_DIR, 'oracle_waveform.bin');
const OUTPUT_PATH = resolve(DATA_DIR, 'wasm_waveform.bin');

// 4 MB scratch — decoder DtoH readback is 1 MB (f32 [1,1,262144]).
// Safety margin covers error messages + any intermediate list<u8>
// returns from mapped-range.read that ride through the same slab.
const SCRATCH_PAGES = 64;

async function exists(p) {
  try { await stat(p); return true; } catch { return false; }
}

test('VITS decoder on WebGPU: waveform matches native TVM oracle within 2e-3', async (t) => {
  if (!(await exists(WASM_PATH))) {
    return t.skip(
      `missing fork wasm: ${WASM_PATH}. Build via `
      + `\`cd ${FORK_ROOT} && cmake --build build --target decoder_webgpu_test\`.`,
    );
  }
  if (!(await exists(ORACLE_PATH))) {
    return t.skip(
      `missing native oracle: ${ORACLE_PATH}. Produce via `
      + `\`cd ${FORK_ROOT} && python3 test/compile_decoder_webgpu.py\`.`,
    );
  }

  const { createWebGpuHostImpl } =
    await import(new URL('../src/runtime/webgpu-host-impl.js', import.meta.url));
  const host = await createWebGpuHostImpl();

  const wasi = new WASI({
    version: 'preview1',
    args: ['decoder_webgpu_test', '/data'],
    env: {},
    preopens: { '/data': DATA_DIR },
    returnOnExit: true,
  });

  const wasmBytes = await readFile(WASM_PATH);
  const module = await WebAssembly.compile(wasmBytes);

  let memoryRef = null;
  const getMemory = () => {
    if (!memoryRef) throw new Error('memory not yet available');
    return memoryRef;
  };
  const scratch = new Scratch();
  const { imports: webgpuImports } =
    makeBrowserWebGpuImports(getMemory, host, scratch);

  const instance = await WebAssembly.instantiate(module, {
    wasi_snapshot_preview1: wasi.wasiImport,
    'browser:webgpu/gpu@0.9.0': webgpuImports,
  });
  memoryRef = instance.exports.memory;
  scratch.init(memoryRef, SCRATCH_PAGES);

  const promisingStart = typeof WebAssembly.promising === 'function'
    ? WebAssembly.promising(instance.exports._start)
    : instance.exports._start;

  wasi.initialize({
    exports: {
      memory: instance.exports.memory,
      _initialize: () => {},
    },
  });

  try {
    await promisingStart();
  } catch (e) {
    if (!(e && (e.code === 'WASI_EXIT' || String(e).includes('WASI_EXIT'))
              && (e.status === 0 || e.exitCode === 0))) {
      throw e;
    }
  }

  // Compare wasm_waveform.bin ↔ oracle_waveform.bin as f32 arrays.
  const output = new Float32Array((await readFile(OUTPUT_PATH)).buffer);
  const oracle = new Float32Array((await readFile(ORACLE_PATH)).buffer);
  assert.equal(output.length, oracle.length, 'output length matches oracle');
  let maxAbs = 0;
  let rms = 0;
  for (let i = 0; i < output.length; i++) {
    const d = output[i] - oracle[i];
    const abs = Math.abs(d);
    if (abs > maxAbs) maxAbs = abs;
    rms += d * d;
  }
  rms = Math.sqrt(rms / output.length);
  t.diagnostic(`samples = ${output.length}`);
  t.diagnostic(`max_abs_diff = ${maxAbs}`);
  t.diagnostic(`rms_diff = ${rms}`);
  t.diagnostic(`first 8 wasm    = ${Array.from(output.slice(0, 8)).map((v) => v.toFixed(6)).join(', ')}`);
  t.diagnostic(`first 8 oracle  = ${Array.from(oracle.slice(0, 8)).map((v) => v.toFixed(6)).join(', ')}`);
  // Dawn/Metal driver-level non-determinism in ConvTranspose reductions
  // produces bit-identical WebGPU commands but occasionally-divergent outputs
  // (floating-point non-associativity across racing workgroups). max_abs_diff
  // binary-flips between ~2.4e-6 (matching) and ~1.3e-3 (diverged) across
  // runs on identical wasm/input; RMS stays <3e-6 regardless. Both branches
  // are perceptually indistinguishable audio. Tolerance raised from 1e-4
  // to 2e-3 to accommodate the flake ceiling. See
  // `docs/milestone-14-plan.md` § 14.6e and the M14 completion doc.
  assert.ok(maxAbs < 2e-3, `max_abs_diff ${maxAbs} exceeds 2e-3 tolerance`);
});
