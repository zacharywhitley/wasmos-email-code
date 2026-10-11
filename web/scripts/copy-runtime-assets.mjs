// Copy the wasm assets adopt-mode needs into `web/public/runtime/` at
// build time. Called from `npm run build:adopt-assets`.
//
// Adopt mode drives the composed Inflect component through the
// `wasmcm_runtime_guest.wasm` interpreter — the wasm-cm layer-1
// runtime-guest — instead of jco. Both wasm blobs must be reachable
// from a `fetch()` at the same origin as the dev server.
//
//   * wasmcm_runtime_guest.wasm — universal core wasm from ~/git/wasm-cm.
//     Vendored via `web/scripts/vendored-binaries.json` (SHA-pinned).
//     A fresh cognition checkout can restore this file by running
//     `npm run runtime:copy-assets` as long as the wasm-cm sibling
//     checkout has been built (see the manifest's `build_cmd` for the
//     exact wasm-cm command). Passing `--accept-source` intentionally
//     bumps the manifest to whatever the wasm-cm build tree currently
//     produces — the "roll forward" recipe once wasm-cm has moved on.
//
//   * inflect.composed.wasm     — the same composed component the jco
//                                 path consumes; we re-copy it under
//                                 /runtime/ so the adopt lane can fetch it
//                                 by a stable URL that doesn't depend on
//                                 the jco transpile step. Built locally
//                                 via `scripts/compose.sh` — not tracked
//                                 in the vendored manifest since it is
//                                 not upstream-vendored.

import { createHash } from 'node:crypto';
import { copyFile, mkdir, readFile, stat, writeFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { dirname, resolve as pathResolve } from 'node:path';

const HERE = dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = pathResolve(HERE, '..');
const REPO_ROOT = pathResolve(WEB_ROOT, '..');
const HOME = process.env.HOME || '/Users/zacharywhitley';
const MANIFEST_PATH = pathResolve(HERE, 'vendored-binaries.json');

// Locally-built artifacts (best-effort copy; not SHA-pinned because a
// cognition build itself produces these).
const LOCAL_SOURCES = [
  {
    src: pathResolve(
      REPO_ROOT,
      'target/wasm32-wasip1/release/inflect.composed.wasm',
    ),
    dst: pathResolve(WEB_ROOT, 'public/runtime/inflect.composed.wasm'),
    label: 'inflect.composed.wasm',
  },
  {
    // opencv.runtime.wasm is built by ~/git/opencv-wasm's `make web`
    // (which runs the wasi-sdk C++ compile + wraps the shim as a
    // Component then copies it to that repo's web/public/runtime/).
    // We just re-copy it here so the browser demo can serve it
    // under /runtime/.  Falls through as "missing" if opencv-wasm
    // hasn't been built — cognition's opencv panel will 404 on
    // fetch until you run `make web` in the sibling checkout.
    src: pathResolve(
      HOME, 'git', 'opencv-wasm', 'web', 'public', 'runtime', 'opencv.runtime.wasm',
    ),
    dst: pathResolve(WEB_ROOT, 'public/runtime/opencv.runtime.wasm'),
    label: 'opencv.runtime.wasm',
  },
];

const ARGS = process.argv.slice(2);
const ACCEPT_SOURCE = ARGS.includes('--accept-source');
const HELP = ARGS.includes('--help') || ARGS.includes('-h');

if (HELP) {
  process.stdout.write(
    [
      'copy-runtime-assets.mjs — restore adopt-mode wasm assets into web/public/runtime/.',
      '',
      'Usage:',
      '  node scripts/copy-runtime-assets.mjs                # verify + restore missing entries',
      '  node scripts/copy-runtime-assets.mjs --accept-source # roll manifest forward to source build',
      '',
      'Vendored entries are pinned in web/scripts/vendored-binaries.json. The',
      'script fails loudly if the source build has drifted from the pinned SHA',
      '(the recorded pin is what actually shipped in the perf-mitigation arc).',
      'Passing --accept-source rewrites the manifest to match whatever the',
      'source build tree currently produces — the recipe for bumping the',
      'pinned SHA when the upstream repo has intentionally rolled forward.',
      '',
    ].join('\n'),
  );
  process.exit(0);
}

function resolveSourceRoot(entry) {
  // Manifest declares `root_env` (env var override) + `default_root`
  // (fallback, may contain a $HOME token). Kept in the manifest so the
  // JS side has zero hard-coded upstream paths.
  const rootEnv = entry.source.root_env;
  if (rootEnv && process.env[rootEnv]) return process.env[rootEnv];
  const raw = entry.source.default_root || '';
  return raw.replace(/^\$HOME\b/, HOME);
}

function resolveSourcePath(entry) {
  return pathResolve(resolveSourceRoot(entry), entry.source.build_path);
}

function resolveDestPath(entry) {
  return pathResolve(REPO_ROOT, entry.path);
}

async function exists(path) {
  try {
    await stat(path);
    return true;
  } catch {
    return false;
  }
}

async function sha256File(path) {
  const buf = await readFile(path);
  return {
    sha256: createHash('sha256').update(buf).digest('hex'),
    size: buf.length,
  };
}

async function loadManifest() {
  const raw = await readFile(MANIFEST_PATH, 'utf8');
  return JSON.parse(raw);
}

async function saveManifest(manifest) {
  const serialized = JSON.stringify(manifest, null, 2) + '\n';
  await writeFile(MANIFEST_PATH, serialized);
}

function formatBuildHint(entry) {
  return [
    `    upstream repo:   ${entry.source.repo}`,
    `    pinned ref:      ${entry.source.ref}`,
    `    build command:   ${entry.source.build_cmd}`,
    `    source path:     ${resolveSourcePath(entry)}`,
    `    (override root:  ${entry.source.root_env}=<path-to-${entry.source.repo}-checkout>)`,
  ].join('\n');
}

async function handleVendoredEntry(entry) {
  const dst = resolveDestPath(entry);
  const src = resolveSourcePath(entry);
  const label = entry.path.split('/').pop();

  await mkdir(dirname(dst), { recursive: true });

  // Fast path — on-disk copy already matches the pinned SHA. Nothing
  // to do (and don't touch mtimes; the bench mtime freshness check in
  // scripts/bench-wasi-nn-tvm-webgpu*.sh relies on stable mtimes for
  // unrelated artifacts).
  if (await exists(dst)) {
    const onDisk = await sha256File(dst);
    if (onDisk.sha256 === entry.sha256 && onDisk.size === entry.size) {
      process.stdout.write(
        `OK   ${label}  (matches manifest sha256=${entry.sha256.slice(0, 12)}…, ${entry.size} bytes)\n`,
      );
      return;
    }
    process.stdout.write(
      `STALE ${label}  on-disk sha256=${onDisk.sha256.slice(0, 12)}… (${onDisk.size} B),\n`
        + `           manifest sha256=${entry.sha256.slice(0, 12)}… (${entry.size} B) — will restore from source\n`,
    );
  } else {
    process.stdout.write(`MISS  ${label}  not on disk — will restore from source\n`);
  }

  // Need to (re)populate from the source build tree.
  if (!(await exists(src))) {
    process.stderr.write(
      `error: source binary missing for ${label} at ${src}\n`
        + `${formatBuildHint(entry)}\n`
        + `  Build the upstream repo first (see build command above), then rerun\n`
        + `  \`npm run runtime:copy-assets\` from the cognition/web directory.\n`,
    );
    process.exit(1);
  }

  const srcHash = await sha256File(src);

  if (srcHash.sha256 !== entry.sha256 || srcHash.size !== entry.size) {
    // The upstream build tree produces a DIFFERENT binary than the one
    // cognition has pinned. Two legitimate ways to end up here:
    //   (a) wasm-cm has legitimately rolled forward — intentional bump.
    //       Rerun with --accept-source to update the manifest in place.
    //   (b) The wasm-cm checkout is on the wrong branch / commit —
    //       operator mistake. Rebuild at the pinned ref, or override
    //       the root env var to point at the correct checkout.
    if (!ACCEPT_SOURCE) {
      process.stderr.write(
        `error: source build for ${label} does NOT match the pinned manifest.\n`
          + `    source  sha256=${srcHash.sha256} (${srcHash.size} B)\n`
          + `    manifest sha256=${entry.sha256} (${entry.size} B)\n`
          + `${formatBuildHint(entry)}\n`
          + `  If the upstream repo has intentionally rolled forward and cognition\n`
          + `  should adopt the new build, rerun with --accept-source:\n`
          + `      npm run runtime:copy-assets -- --accept-source\n`
          + `  (that rewrites web/scripts/vendored-binaries.json to the new SHA.)\n`
          + `  Otherwise: check out the pinned ref in the upstream repo and rebuild.\n`,
      );
      process.exit(1);
    }
    process.stdout.write(
      `BUMP  ${label}  manifest SHA rolled forward under --accept-source:\n`
        + `      ${entry.sha256.slice(0, 12)}… → ${srcHash.sha256.slice(0, 12)}…\n`,
    );
    entry.sha256 = srcHash.sha256;
    entry.size = srcHash.size;
  }

  await copyFile(src, dst);
  const verify = await sha256File(dst);
  if (verify.sha256 !== entry.sha256 || verify.size !== entry.size) {
    process.stderr.write(
      `error: copied ${label} verification failed — post-copy sha256=${verify.sha256} (${verify.size} B) does not match manifest ${entry.sha256} (${entry.size} B). Aborting.\n`,
    );
    process.exit(1);
  }
  process.stdout.write(
    `RESTORED ${label} <- ${src} (sha256=${verify.sha256.slice(0, 12)}…, ${verify.size} B)\n`,
  );
}

async function handleLocalCopy({ src, dst, label }) {
  if (!(await exists(src))) {
    // Best-effort — this artifact is cognition-built. The build-runtime.mjs
    // recipe re-copies it from a known-good composed output. Missing
    // here is legal on a fresh clone before `scripts/compose.sh` has
    // ever run, so warn (don't fail).
    console.warn(`SKIP ${label}: source missing at ${src}`);
    return;
  }
  await copyFile(src, dst);
  console.log(`copied ${label} -> ${dst}`);
}

async function main() {
  await mkdir(pathResolve(WEB_ROOT, 'public/runtime'), { recursive: true });

  const manifest = await loadManifest();
  const entries = manifest.entries || [];
  let manifestDirty = false;

  for (const entry of entries) {
    const beforeSha = entry.sha256;
    const beforeSize = entry.size;
    await handleVendoredEntry(entry);
    if (entry.sha256 !== beforeSha || entry.size !== beforeSize) {
      manifestDirty = true;
    }
  }

  if (manifestDirty) {
    await saveManifest(manifest);
    process.stdout.write(
      `wrote ${MANIFEST_PATH} (manifest bumped under --accept-source)\n`,
    );
  }

  for (const entry of LOCAL_SOURCES) {
    await handleLocalCopy(entry);
  }
}

await main();
