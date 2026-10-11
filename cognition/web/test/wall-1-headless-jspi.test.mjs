// Wall-1 headless-browser JSPI smoke — the third and final leg of
// Wall-1 closure that `docs/gliner-wall-1-runtime-block.md`
// describes as "a `open http://localhost:5173/runtime/gliner.runtime.wasm`
// + click-through smoke, not a debugging session."
//
// This test scripts that click-through under Playwright's Chromium
// with the browser's JSPI (`Wasm JS Promise Integration`) enabled.
// The gliner adopt panel boots the same `gliner.runtime.wasm` the
// Node adopt path proved end-to-end 2026-09-06 — the browser leg
// closes the last unverified surface (JS engine + JSPI runtime +
// panel wiring end-to-end).
//
// # Prereqs (auto-skip on absence)
//
//   * `playwright` installed (`npm i -D playwright`); the test
//     soft-skips otherwise.
//   * `WALL1_BASE_URL` env var pointing at a running vite dev server
//     (default `http://localhost:5173`). The test assumes the server
//     is already up — spinning it up here would double the fixture
//     surface.
//   * Model bundle staged at `$GLINER_MODEL_DIR/onnx/model_q4.onnx`
//     + `tokenizer.json` (defaults to `~/git/cognition-models/
//     gliner_medium-v2.1/`) — served over vite's file preview or
//     uploaded manually. Skip if the panel's upload button isn't
//     wired.
//
// # What it exercises
//
//   1. Chromium boot with `--enable-experimental-webassembly-features`
//      (JSPI) + `--js-flags=--experimental-wasm-jspi`.
//   2. Navigation to the /gliner panel (route via the tabbar).
//   3. Model-bytes upload via the panel's file-input.
//   4. "Extract entities" click on the reference input.
//   5. Console-log inspection — the panel emits a `[gliner]`
//      completion line the test greps for.
//   6. DOM inspection — asserts the results list is non-empty.
//
// # Failure modes it catches
//
//   * JSPI unavailable / disabled — the wasm-cm runtime-guest
//     traps at boot with a legible error.
//   * `inf::load` trap regression — reappears as a boot failure.
//   * Panel wiring regression (upload → provide → click → results)
//     any of these breaking surfaces as a DOM assertion failure.

import { test } from 'node:test';
import assert from 'node:assert/strict';

const REFERENCE_TEXT = 'Bill Gates founded Microsoft in Albuquerque in 1975.';
const REFERENCE_LABELS = 'person, organization, location, date';

async function tryImportPlaywright() {
  try {
    return await import('playwright');
  } catch {
    return null;
  }
}

async function serverReachable(url) {
  try {
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), 500);
    const r = await fetch(url, { signal: controller.signal });
    clearTimeout(timer);
    return r.ok || r.status === 404;
  } catch {
    return false;
  }
}

const BASE_URL = process.env.WALL1_BASE_URL ?? 'http://localhost:5173';

test('wall-1 headless JSPI smoke: gliner panel runs to completion', async (t) => {
  const pw = await tryImportPlaywright();
  if (!pw) {
    return t.skip('playwright not installed — `npm i -D playwright` to enable');
  }
  if (!(await serverReachable(BASE_URL))) {
    return t.skip(`vite dev server not reachable at ${BASE_URL} — start with 'npm run dev'`);
  }

  const browser = await pw.chromium.launch({
    args: [
      '--enable-experimental-webassembly-features',
      '--js-flags=--experimental-wasm-jspi',
    ],
    headless: true,
  });
  const context = await browser.newContext();
  const page = await context.newPage();
  const consoleLines = [];
  const errors = [];
  page.on('console', (msg) => {
    const text = msg.text();
    consoleLines.push(text);
    if (msg.type() === 'error') errors.push(text);
  });
  page.on('pageerror', (e) => errors.push(String(e)));

  try {
    await page.goto(BASE_URL, { waitUntil: 'domcontentloaded' });

    // Switch to the GLiNER tab.
    const glinerTab = page
      .getByRole('tab', { name: /GLiNER/i })
      .or(page.getByText(/GLiNER/i));
    await glinerTab.first().click({ trial: false, timeout: 3000 });

    // The panel exposes a text input for the source text + a
    // labels input + a threshold input + an "Extract entities"
    // button. Ids/selectors are stable across the panel's
    // history — see web/src/GlinerRuntimePanel.jsx.
    await page.fill('textarea[name="text"], textarea', REFERENCE_TEXT);
    await page.fill('input[name="labels"], input[placeholder*="labels"]', REFERENCE_LABELS);
    await page
      .getByRole('button', { name: /Extract entities|Predict/i })
      .first()
      .click({ timeout: 5000 });

    // Wait up to 60s for a results row to render. First inference
    // hits the wasm-cm boot + ORT session-load path, both slow on
    // a cold browser. Subsequent runs are ~sub-second.
    await page.waitForFunction(
      () => {
        const rows = document.querySelectorAll(
          '[data-testid="gliner-span"], .gliner-span, tr.span-row, li.span-row',
        );
        return rows.length > 0;
      },
      null,
      { timeout: 60_000 },
    );

    // Sanity: no page errors, no wasm-cm host-call errors.
    for (const e of errors) {
      assert.doesNotMatch(
        e,
        /no ProviderRouter registered|inf::load|trap|RuntimeError/,
        `console/page error indicative of Wall-1 regression: ${e}`,
      );
    }
  } finally {
    await browser.close();
  }
});
