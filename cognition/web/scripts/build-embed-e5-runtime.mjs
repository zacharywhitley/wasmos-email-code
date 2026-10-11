#!/usr/bin/env node
// Adopt-mode build recipe for the M12 intfloat/e5-small-v2 workload.
//
// Sibling of `build-embed-runtime.mjs` (M11 nomic) — byte-identical
// recipe modulo three workload-specific deltas:
//
//   1. Builds `embed-e5-component` instead of `embed-component`.
//   2. Emits `embed-e5.composed.wasm` and `embed-e5.runtime.wasm` under
//      `$TARGET_DIR` / `web/public/runtime/`.
//   3. Copies the ground-truth fixture from
//      `crates/embed-e5-component/tests/fixtures/reference_embedding.json`.
//
// See `build-embed-runtime.mjs`'s header for the full recipe rationale +
// env-var overrides — the two scripts share every mechanical step
// (tokenizer resolution, wac-plug, wasi-stack compose, publish under
// web/public/runtime/). Kept as sibling files (rather than one
// parametrised script) so each workload's build entry point stays
// grep-visible at first read.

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
  'embed-e5-component',
  'tests',
  'fixtures',
  'reference_embedding.json',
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

const embedE5Wasm = join(TARGET_DIR, 'embed_e5_component.wasm');
const inferenceOrtWasm = join(TARGET_DIR, 'inference_provider_ort.wasm');
ensureBuilt(embedE5Wasm, 'embed-e5-component');
ensureBuilt(inferenceOrtWasm, 'inference-provider-ort');

// Post-retrofit (world embedder-e5 imports tegmentum:tokenizer/
// tokenizer-source@0.1.0 instead of hf:tokenizers/tokenizer-
// interface), the plugged tokenizer is the runtime-bytes shared
// satisfier from stringcheese; the vendored tokenizer_component
// .wasm is no longer part of this recipe.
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

const composedWasm = join(TARGET_DIR, 'embed-e5.composed.wasm');
run('wac', [
  'plug', embedE5Wasm,
  '--plug', tokenizerWasm,
  '--plug', inferenceOrtWasm,
  '-o', composedWasm,
]);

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
        + `       Set WASI_RS_DIST=/path/to/wasi-rs/dist (see scripts/compose-runtime.sh).\n`,
      );
      process.exit(1);
    }
    wacArgs.push('-d', `${depName}=${abs}`);
  }
  wacArgs.push('-o', wasiStackWasm);
  run('wac', wacArgs);
}

const adoptWasm = join(TARGET_DIR, 'embed-e5.runtime.wasm');
run('wac', ['plug', composedWasm, '--plug', wasiStackWasm, '-o', adoptWasm]);

mkdirSync(PUBLIC_ADOPT, { recursive: true });
const publishedWasm = join(PUBLIC_ADOPT, 'embed-e5.runtime.wasm');
copyFileSync(adoptWasm, publishedWasm);
process.stdout.write(
  `==> published ${publishedWasm} (${statSync(publishedWasm).size} bytes)\n`,
);

if (existsSync(FIXTURE_SRC)) {
  const publishedFixture = join(PUBLIC_ADOPT, 'embed-e5-reference_embedding.json');
  copyFileSync(FIXTURE_SRC, publishedFixture);
  process.stdout.write(`  copied ${FIXTURE_SRC} -> ${publishedFixture}\n`);
} else {
  process.stderr.write(
    `warning: reference fixture not found at ${FIXTURE_SRC}; the panel's cosine-similarity readout will fall through as "no reference".\n`,
  );
}

if (spawnSync('wasm-tools', ['--version'], { stdio: 'ignore' }).status === 0) {
  const wt = spawnSync('wasm-tools', ['component', 'wit', publishedWasm], { encoding: 'utf8' });
  if (wt.status === 0) {
    process.stdout.write('==> outer imports/exports:\n');
    for (const line of wt.stdout.split('\n')) {
      if (/^\s*(import|export)\s/.test(line)) process.stdout.write(`  ${line.trim()}\n`);
    }
  }
}

process.stdout.write('embed-e5 adopt-mode build complete.\n');
