#!/usr/bin/env node
// Adopt-mode build recipe for Milestone 17's gliner-multitask-v1.0
// zero-shot NER workload. Structural mirror of build-embed-runtime.mjs
// (same wac plug chain, same wasi_stack sharing, same self-copy of the
// final .runtime.wasm into web/public/runtime/).
//
// # Recipe
//
//   1. cargo component build gliner-component + inference-provider-ort
//      (unless the outputs are already staged at $TARGET_DIR).
//   2. Locate stringcheese_tokenizer_component_hf_source.wasm — the shared
//      tegmentum:tokenizer/tokenizer-source satisfier (built from the
//      stringcheese sibling checkout).
//      Same resolution the embed recipe uses.
//   3. wac plug gliner_component + stringcheese-hf-source + inference_provider_ort
//      -> $TARGET_DIR/gliner.composed.wasm.
//   4. wac compose wasi-stack.wac with the wasi-rs shim components
//      -> $TARGET_DIR/wasi_stack.wasm (shared across all adopt
//      workloads; skipped if already staged).
//   5. wac plug gliner.composed + wasi_stack -> $TARGET_DIR/gliner.runtime.wasm.
//   6. Copy gliner.runtime.wasm to `web/public/runtime/gliner.runtime.wasm`
//      (Vite serves /runtime/*.wasm as application/wasm).
//   7. Copy the reference fixture next to it.
//   8. Best-effort `wasm-tools component wit` print of the outer
//      imports/exports for a first-run sanity check on the composition
//      surface (must match the JS-side router-count constants in
//      web/src/runtime/gliner-common.js: PRIMITIVES_NUM_FUNCS = 19,
//      ORT_NUM_FUNCS = 3, etc. — copies from embed-common.js).
//
// Requires:
//   - cargo-component        (rustup + `cargo install cargo-component`)
//   - wac-cli                (`cargo install wac-cli`)
//   - wasm-tools             (for the imports sanity print at the end)
//   - the wasi-rs shim components (WASI_RS_DIST, defaults to
//     $HOME/git/wasi-rs/dist/)
//
// Env overrides:
//   TARGET_DIR                  — where cargo-built wasms are staged
//                                 (defaults to <repo>/target/wasm32-wasip1/release)
//   STRINGCHEESE_TOKENIZER_HF_SOURCE_WASM — override the default sibling
//                                        ../stringcheese path for the pack.
//   WASI_RS_DIST                — wasi-rs dist dir (default $HOME/git/wasi-rs/dist)
//   SKIP_CARGO_BUILD=1          — assume the gliner / inference-provider-ort
//                                 wasms are already staged (fast path
//                                 for iterating on wac + JS side).

import { spawnSync } from 'node:child_process';
import { copyFileSync, existsSync, mkdirSync, statSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const HERE = dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = dirname(HERE);
const REPO_ROOT = dirname(WEB_ROOT);
const TARGET_DIR = process.env.TARGET_DIR
  || join(REPO_ROOT, 'target', 'wasm32-wasip1', 'release');
const PUBLIC_ADOPT = join(WEB_ROOT, 'public', 'runtime');
const FIXTURE_SRC = join(
  REPO_ROOT,
  'crates',
  'gliner-component',
  'tests',
  'fixtures',
  'reference_gliner.json',
);

// Runtime-bytes satisfier for tegmentum:tokenizer/tokenizer-source.
// Built from the stringcheese sibling checkout via
//   cd ../stringcheese/crates/stringcheese-tokenizer-component-hf-source
//   cargo component build --release --target wasm32-wasip1 \
//       --features wit-component
// Override with STRINGCHEESE_TOKENIZER_HF_SOURCE_WASM=... to point
// at a build elsewhere.
const STRINGCHEESE_HF_SOURCE_WASM = process.env.STRINGCHEESE_TOKENIZER_HF_SOURCE_WASM
  || join(
    REPO_ROOT,
    '..',
    'stringcheese',
    'crates',
    'stringcheese-tokenizer-component-hf-source',
    'target',
    'wasm32-wasip1',
    'release',
    'stringcheese_tokenizer_component_hf_source.wasm',
  );
const WASI_RS_DIST = process.env.WASI_RS_DIST
  || join(process.env.HOME || '', 'git', 'wasi-rs', 'dist');

const SKIP_CARGO_BUILD = process.env.SKIP_CARGO_BUILD === '1';

function run(cmd, args, opts = {}) {
  process.stdout.write(`==> ${cmd} ${args.join(' ')}\n`);
  const result = spawnSync(cmd, args, { stdio: 'inherit', ...opts });
  if (result.status !== 0) {
    process.stderr.write(`command failed with status ${result.status}\n`);
    process.exit(result.status ?? 1);
  }
}

function ensureBuilt(file, buildPkg) {
  if (existsSync(file)) return;
  if (SKIP_CARGO_BUILD) {
    process.stderr.write(
      `error: ${file} missing and SKIP_CARGO_BUILD=1. Build it first:\n`
      + `  cargo component build --release --manifest-path ${join(REPO_ROOT, 'Cargo.toml')} -p ${buildPkg}\n`,
    );
    process.exit(1);
  }
  run('cargo', [
    'component', 'build', '--release',
    '--manifest-path', join(REPO_ROOT, 'Cargo.toml'),
    '-p', buildPkg,
  ]);
  if (!existsSync(file)) {
    process.stderr.write(`error: cargo build succeeded but ${file} is missing\n`);
    process.exit(1);
  }
}

// 1. Locate / build the gliner workload component + the ORT inference
//    provider. If SKIP_CARGO_BUILD=1 both must already be staged.
const glinerWasm = join(TARGET_DIR, 'gliner_component.wasm');
const inferenceOrtWasm = join(TARGET_DIR, 'inference_provider_ort.wasm');
ensureBuilt(glinerWasm, 'gliner-component');
ensureBuilt(inferenceOrtWasm, 'inference-provider-ort');

// 2. Resolve the tegmentum:tokenizer/tokenizer-source satisfier —
//    stringcheese-tokenizer-component-hf-source.wasm.  Post-
//    retrofit (world embedder-gliner imports tegmentum:tokenizer/
//    tokenizer-source@0.1.0 instead of hf:tokenizers/tokenizer-
//    interface), the plugged tokenizer is the runtime-bytes shared
//    satisfier from stringcheese; no vendored artifact is part of
//    this recipe any more.
const tokenizerWasm = STRINGCHEESE_HF_SOURCE_WASM;
if (!existsSync(tokenizerWasm)) {
  process.stderr.write(
    `error: tokenizer-source satisfier not found at ${tokenizerWasm}\n`
      + `Build the stringcheese sibling with:\n`
      + `  cd ../stringcheese/crates/stringcheese-tokenizer-component-hf-source\n`
      + `  cargo component build --release --target wasm32-wasip1 --features wit-component\n`
      + `or set STRINGCHEESE_TOKENIZER_HF_SOURCE_WASM=/path/to/other.wasm to override.\n`,
  );
  process.exit(1);
}
process.stdout.write(`==> using tokenizer-source satisfier at ${tokenizerWasm}\n`);

mkdirSync(TARGET_DIR, { recursive: true });

// 3. wac plug gliner + tokenizer + inference-provider-ort → gliner.composed.wasm.
const composedWasm = join(TARGET_DIR, 'gliner.composed.wasm');
run('wac', [
  'plug', glinerWasm,
  '--plug', tokenizerWasm,
  '--plug', inferenceOrtWasm,
  '-o', composedWasm,
]);

// 4. wac compose the wasi-rs shim stack. Shared across every adopt-
//    mode workload — build once and stash under TARGET_DIR.
const wasiStackWasm = join(TARGET_DIR, 'wasi_stack.wasm');
if (!existsSync(wasiStackWasm)) {
  const wacFile = join(REPO_ROOT, 'scripts', 'wasi-stack.wac');
  const need = [
    ['wasi-rs:io',         'wasi_p2_io.component.wasm'],
    ['wasi-rs:cli',        'wasi_p2_cli.component.wasm'],
    ['wasi-rs:clocks',     'wasi_p2_clocks.component.wasm'],
    ['wasi-rs:random',     'wasi_p2_random.component.wasm'],
    ['wasi-rs:filesystem', 'wasi_p2_filesystem.component.wasm'],
  ];
  const wacArgs = ['compose', wacFile];
  for (const [depName, file] of need) {
    const abs = join(WASI_RS_DIST, file);
    if (!existsSync(abs)) {
      process.stderr.write(
        `error: wasi-rs shim missing: ${abs}\n`
        + `       Set WASI_RS_DIST=/path/to/wasi-rs/dist.\n`,
      );
      process.exit(1);
    }
    wacArgs.push('-d', `${depName}=${abs}`);
  }
  wacArgs.push('-o', wasiStackWasm);
  run('wac', wacArgs);
}

// 5. wac plug gliner.composed + wasi_stack → gliner.runtime.wasm.
const adoptWasm = join(TARGET_DIR, 'gliner.runtime.wasm');
run('wac', ['plug', composedWasm, '--plug', wasiStackWasm, '-o', adoptWasm]);

// 6. Publish under web/public/runtime/. Vite serves /runtime/*.wasm as
//    application/wasm; the driver at web/src/runtime/gliner.js fetches
//    `/runtime/gliner.runtime.wasm` at boot time.
mkdirSync(PUBLIC_ADOPT, { recursive: true });
const publishedWasm = join(PUBLIC_ADOPT, 'gliner.runtime.wasm');
copyFileSync(adoptWasm, publishedWasm);
process.stdout.write(
  `==> published ${publishedWasm} (${statSync(publishedWasm).size} bytes)\n`,
);

// 7. Copy the reference fixture next to it. The panel fetches
//    /runtime/gliner-reference_gliner.json for its regression readout;
//    absent → the check gracefully falls through as "no reference".
if (existsSync(FIXTURE_SRC)) {
  const publishedFixture = join(PUBLIC_ADOPT, 'gliner-reference_gliner.json');
  copyFileSync(FIXTURE_SRC, publishedFixture);
  process.stdout.write(`  copied ${FIXTURE_SRC} -> ${publishedFixture}\n`);
} else {
  process.stderr.write(
    `warning: reference fixture not found at ${FIXTURE_SRC}; the panel's regression readout will fall through as "no reference". Run:\n`
    + `  python3 crates/gliner-component/scripts/compute_gliner_reference.py\n`
    + `to generate it once the model has been fetched + exported.\n`,
  );
}

// 8. Best-effort sanity print of the outer imports. Expected shape
//    (matches embed.runtime.wasm's surface — same wac plug chain, same
//    external primitives):
//      import wasi:cli/terminal-{input,output,stdin,stdout,stderr}@0.2.3
//      import host:onnx-runtime/runtime@0.1.0
//      import wasip2:host/primitives@0.1.0
//      export tegmentum:ai/ner
if (spawnSync('wasm-tools', ['--version'], { stdio: 'ignore' }).status === 0) {
  const wt = spawnSync('wasm-tools', ['component', 'wit', publishedWasm], { encoding: 'utf8' });
  if (wt.status === 0) {
    process.stdout.write('==> outer imports/exports:\n');
    for (const line of wt.stdout.split('\n')) {
      if (/^\s*(import|export)\s/.test(line)) process.stdout.write(`  ${line.trim()}\n`);
    }
  }
}

process.stdout.write('gliner adopt-mode build complete.\n');
