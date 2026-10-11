#!/usr/bin/env node
// Feature-on sibling to `build-embed-runtime.mjs`. Produces
// `web/public/runtime/embed.runtime.artifact-service.wasm`, whose only
// difference from `embed.runtime.wasm` is that `inference-provider-ort`
// was compiled with `--features wasmos-artifact-service` — so the
// composed component imports `host:artifact-service/service@0.2.1`
// alongside the usual `host:onnx-runtime` / wasip2 / wasi-cli set.
//
// Wired end-to-end this is Phase 5.6 item 3: the browser panel loads
// this .wasm and passes `artifactServiceBackend` through the adopt-lane
// `configure(...)` seam, so the provider's `art::lookup(name).read()`
// call inside the wasm world resolves through the JS router instead of
// through `std::fs::read`. Same output bits → same cosine similarity
// against the M11 reference fixture (byte-transparency oracle).
//
// # Coexistence with the feature-off build
//
// cargo's output name for a given crate (`inference_provider_ort.wasm`)
// is stable regardless of features, so a feature-on build in the shared
// `target/` dir would clobber the feature-off .wasm the sibling
// `build-embed-runtime.mjs` script depends on. We isolate to
// `target-art/` for the ORT build only — embed_component.wasm and
// tokenizer_component.wasm don't depend on the feature and are reused
// from the shared `target/` dir.
//
// Env overrides (mirror `build-embed-runtime.mjs`):
//   TARGET_DIR                  — where feature-off wasms are staged
//                                 (defaults to <repo>/target/wasm32-wasip1/release)
//   ART_TARGET_DIR              — where the feature-on ORT wasm is staged
//                                 (defaults to <repo>/target-art/wasm32-wasip1/release)
//   TOKENIZER_COMPONENT_WASM    — override the vendored tokenizer artifact
//   TOKENIZERS_WASM_REPO        — sibling tokenizers-wasm checkout
//   WASI_RS_DIST                — wasi-rs dist dir
//   SKIP_CARGO_BUILD=1          — assume both variants are already staged

import { spawnSync } from 'node:child_process';
import { copyFileSync, existsSync, mkdirSync, statSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const HERE = dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = dirname(HERE);
const REPO_ROOT = dirname(WEB_ROOT);
const TARGET_DIR = process.env.TARGET_DIR
  || join(REPO_ROOT, 'target', 'wasm32-wasip1', 'release');
const ART_TARGET_DIR = process.env.ART_TARGET_DIR
  || join(REPO_ROOT, 'target-art', 'wasm32-wasip1', 'release');
const PUBLIC_ADOPT = join(WEB_ROOT, 'public', 'runtime');
const FIXTURE_SRC = join(
  REPO_ROOT,
  'crates',
  'embed-component',
  'tests',
  'fixtures',
  'reference_embedding.json',
);

const VENDORED_TOKENIZER_WASM = join(
  REPO_ROOT,
  'crates',
  'tokenizer-component',
  'reference',
  'tokenizer_component.wasm',
);
const TOKENIZERS_WASM_REPO = process.env.TOKENIZERS_WASM_REPO
  || join(process.env.HOME || '', 'git', 'tokenizers-wasm');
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

function ensureBuilt(file, buildPkg, extraArgs = []) {
  if (existsSync(file)) return;
  if (SKIP_CARGO_BUILD) {
    process.stderr.write(
      `error: ${file} missing and SKIP_CARGO_BUILD=1. Build it first:\n`
      + `  cargo component build --release --manifest-path ${join(REPO_ROOT, 'Cargo.toml')} -p ${buildPkg}${extraArgs.length ? ' ' + extraArgs.join(' ') : ''}\n`,
    );
    process.exit(1);
  }
  run('cargo', [
    'component', 'build', '--release',
    '--manifest-path', join(REPO_ROOT, 'Cargo.toml'),
    '-p', buildPkg,
    ...extraArgs,
  ]);
  if (!existsSync(file)) {
    process.stderr.write(`error: cargo build succeeded but ${file} is missing\n`);
    process.exit(1);
  }
}

// 1a. Feature-off embed workload + tokenizer stage go in the default
//     target-dir — shared with the sibling script (no rebuild if that
//     ran already).
const embedWasm = join(TARGET_DIR, 'embed_component.wasm');
ensureBuilt(embedWasm, 'embed-component');

// 1b. Feature-on ORT lands in a private target-dir so the feature-off
//     wasm at `${TARGET_DIR}/inference_provider_ort.wasm` stays intact
//     (both variants can coexist without cargo dirty-rebuilding on
//     every feature toggle).
const inferenceOrtWasm = join(ART_TARGET_DIR, 'inference_provider_ort.wasm');
ensureBuilt(
  inferenceOrtWasm,
  'inference-provider-ort',
  [
    '--features', 'wasmos-artifact-service',
    '--target-dir', join(REPO_ROOT, 'target-art'),
  ],
);

// 2. Resolve tokenizer_component.wasm — same three-step resolution the
//    sibling script uses.
let tokenizerWasm;
if (process.env.TOKENIZER_COMPONENT_WASM) {
  tokenizerWasm = process.env.TOKENIZER_COMPONENT_WASM;
  process.stdout.write(`==> using TOKENIZER_COMPONENT_WASM=${tokenizerWasm}\n`);
  if (!existsSync(tokenizerWasm)) {
    process.stderr.write(`error: TOKENIZER_COMPONENT_WASM points at nonexistent path ${tokenizerWasm}\n`);
    process.exit(1);
  }
} else if (existsSync(VENDORED_TOKENIZER_WASM)) {
  tokenizerWasm = VENDORED_TOKENIZER_WASM;
  process.stdout.write(`==> using vendored tokenizer artifact at ${tokenizerWasm}\n`);
} else if (existsSync(join(TOKENIZERS_WASM_REPO, 'Cargo.toml'))) {
  run('cargo', [
    'component', 'build', '--release', '--target', 'wasm32-wasip1',
    '--manifest-path', join(TOKENIZERS_WASM_REPO, 'Cargo.toml'),
    '-p', 'tokenizer-component',
  ]);
  tokenizerWasm = join(
    TOKENIZERS_WASM_REPO, 'target', 'wasm32-wasip1', 'release',
    'tokenizer_component.wasm',
  );
} else {
  process.stderr.write(
    `error: cannot locate tokenizer_component.wasm. Tried:\n`
      + `  - $TOKENIZER_COMPONENT_WASM (unset)\n`
      + `  - ${VENDORED_TOKENIZER_WASM} (missing)\n`
      + `  - $TOKENIZERS_WASM_REPO=${TOKENIZERS_WASM_REPO} (missing Cargo.toml)\n`,
  );
  process.exit(1);
}

mkdirSync(ART_TARGET_DIR, { recursive: true });

// 3. wac plug embed + tokenizer + feature-on ORT → embed.composed.artifact-service.wasm.
//    The composed component now imports host:artifact-service/service@0.2.1
//    (in addition to the usual host:onnx-runtime + wasi:* set).
const composedWasm = join(ART_TARGET_DIR, 'embed.composed.artifact-service.wasm');
run('wac', [
  'plug', embedWasm,
  '--plug', tokenizerWasm,
  '--plug', inferenceOrtWasm,
  '-o', composedWasm,
]);

// 4. wasi_stack is a workload-independent shim; reuse the copy the
//    sibling script produced (if present) or build a fresh one.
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

// 5. wac plug embed.composed.artifact-service + wasi_stack →
//    embed.runtime.artifact-service.wasm. host:artifact-service is NOT
//    satisfied by wasi_stack (nothing there declares that export), so
//    it stays in the outer imports for the JS runtime-guest to satisfy.
const adoptWasm = join(ART_TARGET_DIR, 'embed.runtime.artifact-service.wasm');
run('wac', ['plug', composedWasm, '--plug', wasiStackWasm, '-o', adoptWasm]);

// 6. Publish under web/public/runtime/. The panel fetches
//    `/runtime/embed.runtime.artifact-service.wasm` when the URL carries
//    `?artifact-service=1`.
mkdirSync(PUBLIC_ADOPT, { recursive: true });
const publishedWasm = join(PUBLIC_ADOPT, 'embed.runtime.artifact-service.wasm');
copyFileSync(adoptWasm, publishedWasm);
process.stdout.write(
  `==> published ${publishedWasm} (${statSync(publishedWasm).size} bytes)\n`,
);

// 7. Reference fixture shared with the feature-off panel path. Only
//    copy if the sibling script hasn't already staged it.
if (existsSync(FIXTURE_SRC)) {
  const publishedFixture = join(PUBLIC_ADOPT, 'embed-reference_embedding.json');
  if (!existsSync(publishedFixture)) {
    copyFileSync(FIXTURE_SRC, publishedFixture);
    process.stdout.write(`  copied ${FIXTURE_SRC} -> ${publishedFixture}\n`);
  }
}

// 8. Sanity print of outer imports — must include host:artifact-service.
if (spawnSync('wasm-tools', ['--version'], { stdio: 'ignore' }).status === 0) {
  const wt = spawnSync('wasm-tools', ['component', 'wit', publishedWasm], { encoding: 'utf8' });
  if (wt.status === 0) {
    let sawArtifactService = false;
    process.stdout.write('==> outer imports/exports:\n');
    for (const line of wt.stdout.split('\n')) {
      if (/^\s*(import|export)\s/.test(line)) {
        process.stdout.write(`  ${line.trim()}\n`);
        if (/host:artifact-service/.test(line)) sawArtifactService = true;
      }
    }
    if (!sawArtifactService) {
      process.stderr.write(
        `error: outer .wasm does NOT import host:artifact-service — feature flag did not propagate.\n`,
      );
      process.exit(1);
    }
  }
}

process.stdout.write('embed adopt-mode (artifact-service) build complete.\n');
