// M14 sub-task 14.6b — VITS encoder on WebGPU.
// M15.7 follow-up — retrofit onto `browser:webgpu/gpu@0.9.0`.
//
// # What this drives
//
// The fork emits `build/encoder_webgpu_test.wasm` (see
// `~/git/tegmentum/tvm-rt-wasm/test/encoder_webgpu_test.c` and
// `test/compile_encoder_webgpu.py`): a wasm32-wasi core module whose
// imports declare the `browser:webgpu/gpu@0.9.0` WIT surface with
// wit-bindgen-c canonical-ABI shapes (M15.3 rebridge). The module runs
// `_start`, which reads `tokens.bin` / `lengths.bin` / `length_scale.bin`
// from a WASI preopen, executes the entire VITS encoder ONNX (compiled
// to Relax bytecode dispatched through ~40 WGSL kernels — post-M14.6b
// int64→int32 rewrite reduced the kernel count vs the CPU-wasm build
// because several LegalizeOps-emitted int64 helpers disappear when the
// graph carries no int64 buffers) via `RelaxVirtualMachineRun`, and
// writes three float32 output tensors back to the preopen. This test:
//
//   1. Instantiates the module with `node:wasi` for `wasi_snapshot_preview1`
//      and `_webgpu-shim.mjs::makeBrowserWebGpuImports` for
//      `browser:webgpu/gpu@0.9.0` — the shim marshals canonical-ABI
//      params/ret-areas into `webgpu-host-impl.js`'s `WebGpuHost`.
//   2. Wraps `_start` in `WebAssembly.promising` and the async
//      browser:webgpu imports in `WebAssembly.Suspending` so the wasm
//      code observes the async surfaces synchronously — the same JSPI
//      seam plans §4 14.5/14.6b/14.7 flagged.
//   3. Compares each `wasm_<output>.bin` against the native TVM oracle
//      `oracle_<output>.bin` (the LLVM-target Relax VM the same
//      `compile_encoder_webgpu.py` writes alongside the tar) within
//      `max_abs_diff < 1e-4`. Oracle is byte-comparable to M13.3c's
//      `encoder_out/oracle_*.bin` modulo the input-dtype change
//      (uint32 tokens, int32 lengths).
//
// # Skip conditions
//
// The fork lives out-of-tree at `~/git/tegmentum/tvm-rt-wasm`. Both the
// wasm artifact and the `encoder_webgpu_out/` data dir must exist —
// they land after `test/compile_encoder_webgpu.py` + `ninja` in the
// fork. When either is missing this test skips with the reason,
// mirroring the scaffolding-first pattern `decoder-webgpu.test.mjs`
// uses.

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
const WASM_PATH = resolve(FORK_ROOT, 'build/encoder_webgpu_test.wasm');
const DATA_DIR = resolve(FORK_ROOT, 'test/encoder_webgpu_out');

// Three positional outputs — order matches `encoder-io.json`'s
// output_order (m_p_expanded, logs_p_expanded, y_mask). Same tolerance
// band M13.3c settled on for CPU-wasm and M14.7 for decoder-WebGPU.
const OUTPUTS = ['m_p_expanded', 'logs_p_expanded', 'y_mask'];

// 4 MB scratch — encoder DtoH readback per output is at most 1*128*1024*4 =
// 512 KiB; three outputs = 1.5 MiB total across the run. Matches the
// decoder allocation so scratch never wraps mid-readback.
const SCRATCH_PAGES = 64;

async function exists(p) {
  try { await stat(p); return true; } catch { return false; }
}

test('VITS encoder on WebGPU: per-tensor outputs match native TVM oracle within 1e-4', async (t) => {
  if (!(await exists(WASM_PATH))) {
    return t.skip(
      `missing fork wasm: ${WASM_PATH}. Build via `
      + `\`cd ${FORK_ROOT} && cmake --build build --target encoder_webgpu_test\`.`,
    );
  }
  for (const name of OUTPUTS) {
    const oraclePath = resolve(DATA_DIR, `oracle_${name}.bin`);
    if (!(await exists(oraclePath))) {
      return t.skip(
        `missing native oracle: ${oraclePath}. Produce via `
        + `\`cd ${FORK_ROOT} && python3 test/compile_encoder_webgpu.py\`.`,
      );
    }
  }

  const { createWebGpuHostImpl } =
    await import(new URL('../src/runtime/webgpu-host-impl.js', import.meta.url));
  const host = await createWebGpuHostImpl();

  const wasi = new WASI({
    version: 'preview1',
    args: ['encoder_webgpu_test', '/data'],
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

  // Compare each wasm_<name>.bin ↔ oracle_<name>.bin as f32 arrays.
  let allPass = true;
  for (const name of OUTPUTS) {
    const output = new Float32Array((await readFile(resolve(DATA_DIR, `wasm_${name}.bin`))).buffer);
    const oracle = new Float32Array((await readFile(resolve(DATA_DIR, `oracle_${name}.bin`))).buffer);
    assert.equal(output.length, oracle.length, `${name} length matches oracle`);
    let maxAbs = 0;
    let rms = 0;
    for (let i = 0; i < output.length; i++) {
      const d = output[i] - oracle[i];
      const abs = Math.abs(d);
      if (abs > maxAbs) maxAbs = abs;
      rms += d * d;
    }
    rms = Math.sqrt(rms / output.length);
    t.diagnostic(`${name}: elements = ${output.length}`);
    t.diagnostic(`${name}: max_abs_diff = ${maxAbs}`);
    t.diagnostic(`${name}: rms_diff = ${rms}`);
    t.diagnostic(`${name}: first 4 wasm    = ${Array.from(output.slice(0, 4)).map((v) => v.toFixed(6)).join(', ')}`);
    t.diagnostic(`${name}: first 4 oracle  = ${Array.from(oracle.slice(0, 4)).map((v) => v.toFixed(6)).join(', ')}`);
    if (!(maxAbs < 1e-4)) {
      allPass = false;
    }
  }
  assert.ok(allPass, 'every encoder output within 1e-4 of native TVM oracle');
});
