#!/usr/bin/env node
// Orchestrator for the pre-`wrangler` build chain.
//
// Composes (in order):
//
//   1. wasmcm-decompose — decompose wasm/form-recovery.wasmbin into
//      wasm/form-recovery-decomposed/ (component-stripped.wasmbin,
//      manifest.json, core-modules/<hash>.{wasm,wasmbin}). Optional:
//      skipped when WASMCM_REPO is unset and the decomposer isn't on
//      PATH (in that case we assume the checked-in decomposed output
//      is current, which is the normal path for demo consumers).
//
//   2. generate:modules — emit src/generated/modules.ts from the
//      manifest. Always run.
//
// After this, `npx wrangler dev` / `npx wrangler deploy` can pick up
// the freshly generated modules. The dev/deploy npm scripts chain
// `prep` first automatically; run this by hand only when you want
// codegen without launching the isolate.
//
// # Rebuilding the workload wasm itself
//
// `wasm/form-recovery.wasmbin` is checked in. Rebuilding it requires
// `cargo component build -p wasm-continuity-example-form-recovery` in
// the wasm-continuity workspace root — deliberately not automated
// here because that build owns its own toolchain (cargo-component,
// wit-bindgen). Rerun manually when the workload's Rust changes.

import { spawnSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const scriptDir = dirname(fileURLToPath(import.meta.url));
const demoDir = resolve(scriptDir, '..');
const inputWasmbin = join(demoDir, 'wasm', 'form-recovery.wasmbin');
const outputDir = join(demoDir, 'wasm', 'form-recovery-decomposed');

function run(cmd, args, opts = {}) {
  const res = spawnSync(cmd, args, { stdio: 'inherit', ...opts });
  if (res.status !== 0) {
    process.exit(res.status ?? 1);
  }
}

// Step 1: wasmcm-decompose (best-effort).
const wasmcmRepo = process.env.WASMCM_REPO;
if (!existsSync(inputWasmbin)) {
  console.warn(
    `prep: ${inputWasmbin} not found — skipping decompose. Rebuild the workload with ` +
      `\`cargo component build -p wasm-continuity-example-form-recovery\` first.`,
  );
} else if (wasmcmRepo && existsSync(wasmcmRepo)) {
  console.log(`prep: running wasmcm-decompose (WASMCM_REPO=${wasmcmRepo})`);
  run(
    'cargo',
    [
      'run',
      '--release',
      '--quiet',
      '-p',
      'wasmcm-decompose',
      '--',
      inputWasmbin,
      '--out',
      outputDir,
    ],
    { cwd: wasmcmRepo },
  );
} else {
  console.log(
    'prep: skipping wasmcm-decompose (set WASMCM_REPO=/path/to/wasm-cm to run it). ' +
      'Using checked-in wasm/form-recovery-decomposed/ as-is.',
  );
}

// Step 2: generate:modules — always.
run('node', [join(scriptDir, 'generate-modules-import.mjs')]);

console.log('prep: done — run `npx wrangler dev` or `npx wrangler deploy`.');
