// scripts/js-load-smoke.mjs
//
// Path-D validation #2 — JS-dynamic-instantiation smoke.
//
// Proves the shim's core wasm module (built via
// `cargo build -p cognition-webgpu-c-shim --target wasm32-wasip2`)
// can be loaded, structurally introspected, and instantiated by
// plain JS with a hand-wired importObject — no strict component
// encoding needed. That's the actual browser deploy path:
// `wasmos-browser` runs the module through
// `WebAssembly.instantiate(module, importObject)` where
// `importObject` maps module.import-name pairs onto JS-side
// satisfiers for `browser:webgpu/*` and `wasi:*`.
//
// This smoke stops one step short of running the module (which
// would need real WebGPU + real wasi satisfiers) — it does
// everything up to and including `WebAssembly.instantiate`
// with stubs, proving the structural bind succeeds.
//
// Run:  node scripts/js-load-smoke.mjs
//       [WASM=<path>]  # override the default target dir

import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, resolve } from 'node:path';

const HERE = dirname(fileURLToPath(import.meta.url));
const DEFAULT_WASM = resolve(
  HERE,
  '..', '..', '..',
  'target', 'wasm32-wasip2', 'debug', 'cognition_webgpu_c_shim.wasm',
);
const WASM_PATH = process.env.WASM ?? DEFAULT_WASM;

const bytes = readFileSync(WASM_PATH);
console.log(`[smoke] loaded ${bytes.length} bytes from ${WASM_PATH}`);

const module_ = new WebAssembly.Module(bytes);
const imports = WebAssembly.Module.imports(module_);
const exports_ = WebAssembly.Module.exports(module_);

console.log(`[smoke] imports: ${imports.length}`);
console.log(`[smoke] exports: ${exports_.length}`);

// Group imports by module (`browser:webgpu/gpu@0.9.0`, `wasi:cli/*`, ...).
const byModule = new Map();
for (const imp of imports) {
  const arr = byModule.get(imp.module) ?? [];
  arr.push(imp);
  byModule.set(imp.module, arr);
}

console.log('\n[smoke] Import modules (name • count):');
const sortedModules = [...byModule.entries()].sort(
  ([a], [b]) => a.localeCompare(b),
);
for (const [modName, arr] of sortedModules) {
  console.log(`  ${modName.padEnd(70)}  ${arr.length}`);
}

// Sanity — every browser:webgpu/* module we expect must appear.
const expectedWebgpuModules = [
  'browser:webgpu/gpu@0.9.0',
  'browser:webgpu-ext/adapter-has-feature@0.10.0-alpha.1',
  'browser:webgpu-ext/adapter-info-decomposed@0.10.0-alpha.1',
  'browser:webgpu-ext/buffer-mapped-range@0.10.0-alpha.1',
  'browser:webgpu-ext/compute-pass-debug-groups@0.10.0-alpha.1',
  'browser:webgpu-ext/compute-pipeline-reflection@0.10.0-alpha.1',
  'browser:webgpu-ext/error-scope@0.10.0-alpha.1',
  'browser:webgpu-ext/shader-module-compilation-info@0.10.0-alpha.1',
  'browser:webgpu-ext/timestamp-queries@0.10.0-alpha.1',
];
const missing = expectedWebgpuModules.filter((m) => !byModule.has(m));
if (missing.length > 0) {
  console.error(
    `\n[smoke] ✗ missing expected browser:webgpu modules:\n  ` +
      missing.join('\n  '),
  );
  process.exit(1);
}
console.log(
  `\n[smoke] ✓ all 9 expected browser:webgpu modules present`,
);

// Sanity — expected wgpu* exports must appear.
const wgpuExports = exports_.filter((e) => e.name.startsWith('wgpu'));
console.log(`[smoke] wgpu* exports: ${wgpuExports.length}`);
const criticalExports = [
  'wgpuCreateInstance',
  'wgpuInstanceRequestAdapter',
  'wgpuAdapterRequestDevice',
  'wgpuDeviceCreateBuffer',
  'wgpuDeviceCreateShaderModule',
  'wgpuDeviceCreateComputePipeline',
  'wgpuCommandEncoderBeginComputePass',
  'wgpuComputePassEncoderDispatchWorkgroups',
  'wgpuQueueSubmit',
];
const missingExports = criticalExports.filter(
  (name) => !exports_.some((e) => e.name === name),
);
if (missingExports.length > 0) {
  console.error(
    `\n[smoke] ✗ missing critical wgpu* exports:\n  ` +
      missingExports.join('\n  '),
  );
  process.exit(1);
}
console.log(`[smoke] ✓ all ${criticalExports.length} critical wgpu* exports present`);

// Build a stub importObject.  Every import gets a no-op function
// matching its declared kind.  For memories/globals/tables we
// build minimal fillers.  We're not running the module — this
// only proves the bind succeeds structurally.
function stubForFunc(imp) {
  // Every import in the shim's module is a function; wasi imports
  // + browser:webgpu/* imports all resolve to plain JS callables.
  return function stub(...args) {
    // Called only if the module executes — which this smoke does
    // not.  Return 0/void as a safe default.
    return 0;
  };
}

const importObject = {};
for (const imp of imports) {
  importObject[imp.module] ??= {};
  if (imp.kind === 'function') {
    importObject[imp.module][imp.name] = stubForFunc(imp);
  } else if (imp.kind === 'memory') {
    importObject[imp.module][imp.name] = new WebAssembly.Memory({
      initial: 1,
      maximum: 65_536,
    });
  } else if (imp.kind === 'global') {
    importObject[imp.module][imp.name] = new WebAssembly.Global(
      { value: 'i32', mutable: true },
      0,
    );
  } else if (imp.kind === 'table') {
    importObject[imp.module][imp.name] = new WebAssembly.Table({
      initial: 0,
      element: 'anyfunc',
    });
  } else {
    console.error(`[smoke] ✗ unknown import kind: ${imp.kind}`);
    process.exit(1);
  }
}

// Structural instantiation.  Succeeds when every import's shape
// matches its declaration — which is what we want to prove.
try {
  const instance = new WebAssembly.Instance(module_, importObject);
  console.log(`[smoke] ✓ WebAssembly.Instance built with stub importObject`);
  const instanceExports = Object.keys(instance.exports).length;
  console.log(`[smoke] ✓ instance carries ${instanceExports} exports`);
} catch (err) {
  console.error(`[smoke] ✗ instantiation failed: ${err.message}`);
  process.exit(1);
}

console.log(`\n[smoke] ✓ Path D JS-dynamic-instantiation validates.`);
console.log(
  `[smoke]   Real browser deploy: wasmos-browser instantiates`,
);
console.log(
  `[smoke]   the same module with a real satisfier importObject`,
);
console.log(
  `[smoke]   (JS-backed browser:webgpu/* + wasi:*) in place of`,
);
console.log(`[smoke]   these stubs.  No strict component encoding needed.`);
