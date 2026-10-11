// M14 sub-task 14.5 — first WebGPU end-to-end correctness gate.
// M15.7 follow-up — retrofit onto `browser:webgpu/gpu@0.9.0`.
//
// # What this drives
//
// The fork emits `build/toy_webgpu_test.wasm` (see
// `~/git/tegmentum/tvm-rt-wasm/test/toy_webgpu_test.c` and
// `test/toy_webgpu.py`): a wasm32-wasi core module whose imports
// declare the `browser:webgpu/gpu@0.9.0` WIT surface with
// wit-bindgen-c canonical-ABI shapes (M15.3 rebridge). The module
// runs `_start`, which reads `x.bin`/`w.bin`/`b.bin` from a WASI
// preopen, executes `f(x, w, b) = matmul(x, w) + b` through the Relax
// VM (fused kernel dispatched to WebGPU via WIT), and writes
// `output.bin` back to the preopen. This test:
//
//   1. Instantiates the module with `node:wasi` for `wasi_snapshot_preview1`
//      and `_webgpu-shim.mjs::makeBrowserWebGpuImports` for
//      `browser:webgpu/gpu@0.9.0` — the shim marshals canonical-ABI
//      params/ret-areas into `webgpu-host-impl.js`'s `WebGpuHost`.
//   2. Wraps `_start` in `WebAssembly.promising` and the async
//      browser:webgpu imports in `WebAssembly.Suspending` so the wasm
//      code observes the async surfaces synchronously — the same JSPI
//      seam plans §4 14.5 flagged.
//   3. Compares the produced `output.bin` against the native TVM
//      oracle `oracle.bin` (the LLVM-target Relax VM the same
//      `toy_webgpu.py` writes alongside the tar) within `max_abs_diff
//      < 1e-4`.
//
// # Skip conditions
//
// The fork lives out-of-tree at `~/git/tegmentum/tvm-rt-wasm`. Both
// the wasm artifact and the `toy_webgpu_out/` data dir must exist —
// they land after `test/toy_webgpu.py` + `ninja` in the fork. When
// either is missing this test skips with the reason, mirroring the
// scaffolding-first pattern `runtime-tvm-wasm.test.mjs` uses.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { stat, readFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { dirname, resolve } from 'node:path';
import { WASI } from 'node:wasi';

import { Scratch, makeBrowserWebGpuImports } from './_webgpu-shim.mjs';

const HERE = dirname(fileURLToPath(import.meta.url));

// Fork paths — the toy_webgpu artifact is produced in the fork's
// build tree, not vendored into cognition. The plan (§4 14.5) is
// explicit about the fork living out-of-tree; the test skips when the
// artifact isn't present.
const FORK_ROOT = process.env.TVM_RT_WASM_FORK_ROOT
  || '/Users/zacharywhitley/git/tegmentum/tvm-rt-wasm';
const WASM_PATH = resolve(FORK_ROOT, 'build/toy_webgpu_test.wasm');
const DATA_DIR = resolve(FORK_ROOT, 'test/toy_webgpu_out');
const ORACLE_PATH = resolve(DATA_DIR, 'oracle.bin');
const OUTPUT_PATH = resolve(DATA_DIR, 'output.bin');

// 256 KiB scratch — bounded even under a pathological error-message
// parade. The toy program's readback is a single 32-byte f32 tensor,
// so this is deep overkill.
const SCRATCH_PAGES = 4;

async function exists(p) {
  try { await stat(p); return true; } catch { return false; }
}

test('toy WebGPU: matmul+add matches native TVM CPU oracle within 1e-4', async (t) => {
  if (!(await exists(WASM_PATH))) {
    return t.skip(
      `missing fork wasm: ${WASM_PATH}. Build via `
      + `\`cd ${FORK_ROOT} && ninja -C build toy_webgpu_test\`.`,
    );
  }
  if (!(await exists(ORACLE_PATH))) {
    return t.skip(
      `missing native oracle: ${ORACLE_PATH}. Produce via `
      + `\`cd ${FORK_ROOT} && python3 test/toy_webgpu.py\`.`,
    );
  }

  const { createWebGpuHostImpl } =
    await import(new URL('../src/runtime/webgpu-host-impl.js', import.meta.url));
  const host = await createWebGpuHostImpl();

  // WASI — one preopen for the fork's data dir. Same argv shape the
  // C driver expects: `<argv0> /data`. `_start` reads x/w/b from
  // `/data`, writes `output.bin` back into the same preopen.
  const wasi = new WASI({
    version: 'preview1',
    args: ['toy_webgpu_test', '/data'],
    env: {},
    preopens: { '/data': DATA_DIR },
    returnOnExit: true,
  });

  const wasmBytes = await readFile(WASM_PATH);
  const module = await WebAssembly.compile(wasmBytes);

  // Two-pass instantiation: first pass to get the memory export so
  // the browser:webgpu shims can read/write via it. We can't rely on
  // Node's `Instance` to be constructible without imports up-front,
  // so use a lazy accessor: create the shim closures over a
  // `memoryRef` that we fill in after instantiate returns.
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

  // JSPI: `_start` is a sync export from wasm's POV, but internally
  // calls Suspending imports. `WebAssembly.promising` wraps the
  // export so its top-level continuation is a Promise.
  const promisingStart = typeof WebAssembly.promising === 'function'
    ? WebAssembly.promising(instance.exports._start)
    : instance.exports._start;

  // `wasi.start` normally does this via `_start` — but its glue is
  // sync-only. We need to drive the module through the promising
  // wrapper for JSPI to work. Do the wasi initialize dance ourselves:
  wasi.initialize({
    exports: {
      // WASI needs `memory` and `_initialize` (for reactor) or
      // `_start` — but we've already got `_start`. Force reactor
      // shape by exposing only what wasi checks.
      memory: instance.exports.memory,
      _initialize: () => {},
    },
  });

  try {
    await promisingStart();
  } catch (e) {
    // `_start` calling `proc_exit(0)` bubbles as an exception in
    // Node's WASI implementation (a synthetic error with code
    // `WASI_EXIT`). Treat clean exit as success.
    if (!(e && (e.code === 'WASI_EXIT' || String(e).includes('WASI_EXIT'))
              && (e.status === 0 || e.exitCode === 0))) {
      throw e;
    }
  }

  // Compare output.bin ↔ oracle.bin as f32 arrays.
  const output = new Float32Array((await readFile(OUTPUT_PATH)).buffer);
  const oracle = new Float32Array((await readFile(ORACLE_PATH)).buffer);
  assert.equal(output.length, oracle.length, 'output length matches oracle');
  let maxAbs = 0;
  for (let i = 0; i < output.length; i++) {
    const d = Math.abs(output[i] - oracle[i]);
    if (d > maxAbs) maxAbs = d;
  }
  t.diagnostic(`max_abs_diff = ${maxAbs}`);
  t.diagnostic(`output = ${Array.from(output).map((v) => v.toFixed(6)).join(', ')}`);
  t.diagnostic(`oracle = ${Array.from(oracle).map((v) => v.toFixed(6)).join(', ')}`);
  assert.ok(maxAbs < 1e-4, `max_abs_diff ${maxAbs} exceeds 1e-4 tolerance`);
});
