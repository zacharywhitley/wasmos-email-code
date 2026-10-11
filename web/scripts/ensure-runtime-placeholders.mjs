// Postinstall / pre-dev step: seed placeholder files that keep Vite's
// transform-time import-analyzer happy in a fresh checkout.
//
// # 2026-08 embed migration
//
// This script historically also seeded jco placeholders for
// `src/embed/embed.partial.js` and `src/embed-e5/embed-e5.partial.js`.
// Those went away when the embed panels migrated to adopt-mode
// (`web/src/runtime/embed{,-e5}.js` + `web/scripts/build-embed{,-e5}-
// adopt.mjs`); the panel no longer dynamic-imports anything at build
// time — the composed wasm is fetched at runtime from
// `/runtime/embed{,-e5}.runtime.wasm`, and the reference fixture is
// fetched too. Missing wasm/fixture files degrade to a runtime error
// / "no reference" readout, not a Vite analyzer failure.
//
// Kept alive as a no-op (rather than deleted) so `npm install` /
// `npm run dev` don't complain about a missing postinstall/predev
// script. Future adopt-mode panels that dynamic-import build outputs
// can add themselves back to the PLACEHOLDERS list.

const PLACEHOLDERS = [];

if (PLACEHOLDERS.length === 0) {
  console.log('[ensure-runtime-placeholders] no build-time placeholders needed (embed panels are adopt-mode; runtime-fetched)');
} else {
  const { existsSync, mkdirSync, writeFileSync } = await import('node:fs');
  const { fileURLToPath } = await import('node:url');
  const { dirname, resolve } = await import('node:path');
  const HERE = dirname(fileURLToPath(import.meta.url));
  const SRC = resolve(HERE, '..', 'src');
  let created = 0;
  for (const { dir, file, body } of PLACEHOLDERS) {
    const dirPath = resolve(SRC, dir);
    const filePath = resolve(dirPath, file);
    if (existsSync(filePath)) continue;
    mkdirSync(dirPath, { recursive: true });
    writeFileSync(filePath, body);
    console.log(`[ensure-runtime-placeholders] created ${dir}/${file}`);
    created += 1;
  }
  if (created === 0) {
    console.log('[ensure-runtime-placeholders] all placeholders already present; nothing to do');
  }
}
