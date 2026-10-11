#!/usr/bin/env node
// Stage the espeak-ng-data tree the phonemizer-provider-piper wasm
// needs into web/public/espeak-ng-data/ AND emit a flat file listing
// under web/src/runtime/espeak-data-manifest.json so the browser fs
// provider can fetch the tree without a directory-listing endpoint.
//
// Under Node the phonemizer runs against a Node-fs preopen pointing at
// `crates/phonemizer-provider-piper/vendor/espeak-ng-data/`. In the
// browser we can't hand it a filesystem, so we mirror that vendor
// dir under `web/public/espeak-ng-data/` (Vite serves /public/* at
// the site root), then have the SpeechRuntimePanel prefetch every
// listed file into `createFetchFsProvider`'s per-mount cache.
//
// This is a repo-local recipe — the vendor dir + the destination
// dir are both gitignored (~1.3 MB, ~113 files).
//
// Called by `npm run runtime:copy-espeak-data`, plus wired into
// `postinstall` / `predev` so fresh checkouts get it automatically.

import { copyFileSync, existsSync, mkdirSync, readdirSync, statSync, writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, join, resolve, relative } from 'node:path';

const HERE = dirname(fileURLToPath(import.meta.url));
const WEB_ROOT = resolve(HERE, '..');
const REPO_ROOT = resolve(WEB_ROOT, '..');

const SRC_ROOT = join(REPO_ROOT, 'crates', 'phonemizer-provider-piper', 'vendor', 'espeak-ng-data');
const DEST_ROOT = join(WEB_ROOT, 'public', 'espeak-ng-data');
const MANIFEST_PATH = join(WEB_ROOT, 'src', 'adopt', 'espeak-data-manifest.json');

if (!existsSync(SRC_ROOT)) {
  console.error(
    `[copy-espeak-data] source tree missing: ${SRC_ROOT}\n`
    + `  expected the vendored espeak-ng-data slice under\n`
    + `  crates/phonemizer-provider-piper/vendor/espeak-ng-data/ — that\n`
    + `  ships with the phonemizer-provider-piper crate.`,
  );
  process.exit(1);
}

function walk(dir, out = []) {
  for (const name of readdirSync(dir)) {
    const abs = join(dir, name);
    const st = statSync(abs);
    if (st.isDirectory()) walk(abs, out);
    else if (st.isFile()) out.push(abs);
  }
  return out;
}

const files = walk(SRC_ROOT);
const relPaths = files.map((abs) => relative(SRC_ROOT, abs).replace(/\\/g, '/'));

let copied = 0;
for (const rel of relPaths) {
  const src = join(SRC_ROOT, rel);
  const dst = join(DEST_ROOT, rel);
  mkdirSync(dirname(dst), { recursive: true });
  copyFileSync(src, dst);
  copied += 1;
}

writeFileSync(
  MANIFEST_PATH,
  `${JSON.stringify({ files: relPaths.sort() }, null, 2)}\n`,
);

console.log(
  `[copy-espeak-data] staged ${copied} files under ${DEST_ROOT.replace(REPO_ROOT + '/', '')}`
  + `\n[copy-espeak-data] manifest → ${MANIFEST_PATH.replace(REPO_ROOT + '/', '')}`,
);
