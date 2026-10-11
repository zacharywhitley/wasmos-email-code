#!/usr/bin/env node
//
// Wall-1 headless-browser JSPI smoke driver.
//
// One-shot script that:
//   1. Boots vite in preview mode against the current `dist/`
//      (assumes `npm run build` has already run) OR reuses a
//      caller-supplied server via `WALL1_BASE_URL`.
//   2. Runs the wall-1 headless smoke test with Playwright's
//      bundled Chromium under JSPI flags.
//   3. Reports pass/fail and shuts everything down.
//
// Rationale: `test/wall-1-headless-jspi.test.mjs` is a
// node:test file that skips cleanly when Playwright is
// missing or the server isn't up. This driver script is the
// "just run it" entry point — it makes the prereqs explicit
// and spins vite up on demand so the smoke doesn't need a
// separately-managed dev-server.

import { spawn } from 'node:child_process';
import { setTimeout as delay } from 'node:timers/promises';

async function main() {
  const usingExternalServer = !!process.env.WALL1_BASE_URL;
  let viteProc = null;
  let baseUrl = process.env.WALL1_BASE_URL ?? 'http://localhost:4173';

  try {
    if (!usingExternalServer) {
      console.log('[wall-1] booting vite preview on 4173...');
      viteProc = spawn(
        'npx',
        ['vite', 'preview', '--port', '4173', '--host', '127.0.0.1'],
        { stdio: 'inherit' },
      );
      // Wait for the port to accept connections. Poll every
      // 250ms up to 30s — vite preview startup is usually <2s
      // but a cold `dist/` first-load can be slower.
      const start = Date.now();
      while (Date.now() - start < 30_000) {
        try {
          const r = await fetch(baseUrl);
          if (r.ok || r.status === 404) break;
        } catch {
          // not up yet
        }
        await delay(250);
      }
    }

    process.env.WALL1_BASE_URL = baseUrl;
    console.log(`[wall-1] running smoke test against ${baseUrl}`);
    const nodeArgs = ['--test', 'test/wall-1-headless-jspi.test.mjs'];
    const testProc = spawn('node', nodeArgs, { stdio: 'inherit' });
    const code = await new Promise((resolve) => testProc.on('exit', resolve));
    if (code !== 0) {
      process.exitCode = code ?? 1;
    }
  } finally {
    if (viteProc) {
      viteProc.kill('SIGTERM');
    }
  }
}

main().catch((e) => {
  console.error('[wall-1] driver failed:', e);
  process.exit(1);
});
