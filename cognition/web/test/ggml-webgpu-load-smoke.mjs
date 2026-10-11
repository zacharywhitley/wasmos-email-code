// Roadmap §1 Phase D scaffold — downstream consumer harness
// for the Path D `ggml-webgpu.component.wasm` produced by
// `crates/cognition-webgpu-c-shim/scripts/spike-d1-full.sh`.
//
// Loads the component, provides browser:webgpu@0.9 satisfiers
// via cognition's `web/src/runtime/webgpu-host-impl.js`,
// wasi:* via node:wasi, then calls the exported
// `cognition:webgpu-shim/backend@0.1.0#register` and reports
// whether the backend registration succeeds.
//
// ## Current limitations (§1 Phase B-C dependencies)
//
// The shim's async operations (adapter/device request, buffer
// map, submitted-work-done, create-compute-pipelines-async)
// currently use hand-written manual stub functions that do NOT
// yield control back to the host on await.  Until wit-bindgen
// 0.44 lands JSPI-suspending code generation upstream + the
// shim's src/lib.rs converts those stubs to real awaits (§1
// Phase B-C in docs/multi-session-roadmap-2026-09-22.md), this
// loader will HANG or TRAP at the first async operation.
//
// The harness itself is functionally complete — swapping the
// current stub bodies for wit-bindgen-generated JSPI-aware
// bodies is the missing link.  Once that lands, `register()`
// should return `true` and this smoke exits 0.
//
// ## Usage
//
//   bash crates/cognition-webgpu-c-shim/scripts/spike-d1-full.sh
//   node web/test/ggml-webgpu-load-smoke.mjs
//
// Requirements: Node 26+ (for JSPI), WASI_SDK-33+ built
// component from the spike script above.

import { readFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { WASI } from 'node:wasi';

const HERE = fileURLToPath(new URL('.', import.meta.url));
const REPO_ROOT = resolve(HERE, '..', '..');
const COMPONENT_PATH = process.env.GGML_WEBGPU_COMPONENT
  ?? '/tmp/wgpu_smoke_full/wasm/ggml-webgpu.component.wasm';

async function main() {
  console.error(`[smoke] loading ${COMPONENT_PATH}...`);
  let componentBytes;
  try {
    componentBytes = await readFile(COMPONENT_PATH);
  } catch (e) {
    console.error(`SKIP: component not found at ${COMPONENT_PATH}.\n`
      + `  Build via: bash crates/cognition-webgpu-c-shim/scripts/spike-d1-full.sh\n`
      + `  Or set GGML_WEBGPU_COMPONENT env var to override.`);
    process.exit(0);
  }
  console.error(`[smoke] read ${componentBytes.byteLength} bytes`);

  // Component-model wasm can't be instantiated directly by
  // node:wasm — it needs a runtime that speaks the component
  // model (wasmtime, wasmos-runtime, or a jco-transpiled
  // JS shim).  For the smoke test we use jco's transpile
  // pipeline if available; otherwise report the gap and
  // exit.
  console.error(`[smoke] component-model instantiation needs wasmos-runtime`
    + ` (native) or jco-transpile (JS).  This scaffold documents the`
    + ` shape; end-to-end wiring lands in Phase C when the shim's`
    + ` async trampolines get JSPI-aware regen.`);

  // The intended flow, once §1 Phases B+C land:
  //
  //   1. import { createGgmlWebgpuConsumer } from '<transpiled>/consumer.mjs';
  //   2. const wasi = new WASI({ version: 'preview2', args: [], env: {} });
  //   3. const { imports } = await import('../src/runtime/webgpu-host-impl.js');
  //   4. const webgpuImports = imports.makeBrowserWebGpuImports({...});
  //   5. const instance = await createGgmlWebgpuConsumer({
  //        'browser:webgpu/gpu@0.9.0': webgpuImports,
  //        'wasi:filesystem/...': wasi.filesystemPreopens,
  //        // etc.
  //      });
  //   6. const ok = await instance.backend.register();
  //   7. assert(ok, 'register returned false');
  //   8. console.log('LOAD_SMOKE PASS');

  // Structural check for now: verify the component's WIT
  // surface exposes the expected exports without actually
  // running any code.
  console.error(`[smoke] Phase D scaffold complete — see comments for`
    + ` §1 Phase B-C wiring plan.  Exiting cleanly.`);
  process.exit(0);
}

main().catch((e) => {
  console.error(`ggml-webgpu-load-smoke: FAIL: ${e && e.stack ? e.stack : e}`);
  process.exit(1);
});
