#!/usr/bin/env node
// Adopt-mode build recipe.
//
// The parallel to `build-embed-component.mjs`, but for the runtime-
// guest-mediated Inflect pipeline:
//
//   1. Ensure the M7 `inflect.composed.wasm` exists (produced by
//      `scripts/compose.sh`).
//   2. Run `scripts/compose-runtime.sh` — it wac-composes the wasi-rs
//      shim stack into a `wasi_stack.wasm`, plugs that into
//      `inflect.composed.wasm` -> `inflect.runtime.wasm`, and
//      wasmcm-transpiles the result to
//      `inflect.adopt.transpiled.wasm`.
//   3. Copy `inflect.runtime.wasm` (raw composed component the
//      runtime-guest lane parses via `parseComponent`),
//      `inflect.adopt.transpiled.wasm` (fully-transpiled variant
//      kept for the transpile-first lane), and the raw
//      `wasmcm_runtime_guest.wasm` into `web/public/runtime/` so
//      the dev server can serve them by URL.
//
// Requires (mirrors `scripts/compose-runtime.sh`):
//   - wac-cli (`cargo install wac-cli`)
//   - wasm-tools
//   - $WASI_RS_DIST/wasi_p2_*.component.wasm (default
//     $HOME/git/wasi-rs/dist).
//   - $WASMCM_TRANSPILE and $RUNTIME_GUEST_RAW (defaults under
//     $HOME/git/wasm-cm/target/{release,wasm32-unknown-unknown/release}).
//
// After success:
//   - target/wasm32-wasip1/release/wasi_stack.wasm
//   - target/wasm32-wasip1/release/inflect.runtime.wasm
//   - target/wasm32-wasip1/release/inflect.adopt.transpiled.wasm
//   - web/public/runtime/wasmcm_runtime_guest.wasm
//   - web/public/runtime/inflect.runtime.wasm
//   - web/public/runtime/inflect.adopt.transpiled.wasm

import { spawnSync } from 'node:child_process';
import { copyFile, mkdir, stat } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { dirname, resolve as pathResolve } from 'node:path';

const HERE = dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = pathResolve(HERE, '..');
const REPO_ROOT = pathResolve(WEB_ROOT, '..');
const HOME = process.env.HOME || '/Users/zacharywhitley';

const TARGET_DIR = pathResolve(REPO_ROOT, 'target/wasm32-wasip1/release');
const RUNTIME_GUEST_RAW = process.env.RUNTIME_GUEST_RAW || pathResolve(
  HOME,
  'git/wasm-cm/target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm',
);
const INFLECT_COMPOSED = pathResolve(TARGET_DIR, 'inflect.composed.wasm');

const OUT_DIR = pathResolve(WEB_ROOT, 'public/runtime');

const COPIES = [
  {
    src: RUNTIME_GUEST_RAW,
    dst: pathResolve(OUT_DIR, 'wasmcm_runtime_guest.wasm'),
    label: 'wasmcm_runtime_guest.wasm',
  },
  {
    src: pathResolve(TARGET_DIR, 'inflect.runtime.wasm'),
    dst: pathResolve(OUT_DIR, 'inflect.runtime.wasm'),
    label: 'inflect.runtime.wasm',
  },
  {
    src: pathResolve(TARGET_DIR, 'inflect.adopt.transpiled.wasm'),
    dst: pathResolve(OUT_DIR, 'inflect.adopt.transpiled.wasm'),
    label: 'inflect.adopt.transpiled.wasm',
  },
];

async function exists(path) {
  try {
    await stat(path);
    return true;
  } catch {
    return false;
  }
}

function run(cmd, args, opts = {}) {
  process.stdout.write(`==> ${cmd} ${args.join(' ')}\n`);
  const result = spawnSync(cmd, args, { stdio: 'inherit', ...opts });
  if (result.status !== 0) {
    process.stderr.write(`command failed with status ${result.status}\n`);
    process.exit(result.status ?? 1);
  }
}

async function main() {
  if (!(await exists(INFLECT_COMPOSED))) {
    process.stderr.write(
      `error: ${INFLECT_COMPOSED} missing. Run \`bash scripts/compose.sh\` in the\n`
        + `repo root first (produces the M7 FULL composed Inflect artifact).\n`,
    );
    process.exit(1);
  }

  // Delegate the wac compose + wac plug + wasmcm-transpile steps to the
  // shared bash script so shell-side tooling (Endive / native hosts /
  // CI) can drive the same pipeline without going through node.
  run('bash', ['scripts/compose-runtime.sh'], { cwd: REPO_ROOT });

  await mkdir(OUT_DIR, { recursive: true });
  for (const { src, dst, label } of COPIES) {
    if (!(await exists(src))) {
      process.stderr.write(`error: expected ${label} at ${src} but it is missing\n`);
      process.exit(1);
    }
    await copyFile(src, dst);
    const { size } = await stat(dst);
    process.stdout.write(`copied ${label} (${size} bytes) -> ${dst}\n`);
  }
}

await main();
