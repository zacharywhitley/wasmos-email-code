// Playwright browser-lane smoke — drives the Llama-on-WebGPU panel
// against a running vite dev server under headless Chromium with
// JSPI + unsafe-WebGPU flags on.  Closes the last unverified
// surface of the browser lane: JS engine + JSPI runtime + WebGPU +
// panel wiring end-to-end.
//
// Sibling of wall-1-headless-jspi.test.mjs (gliner adopt panel).
//
// # Prereqs (auto-skip on absence)
//
//   * `playwright` + a downloaded Chromium (already in this repo's
//     devDeps; the test soft-skips if either is missing).
//   * `LLAMA_WEBGPU_BASE_URL` (default `http://localhost:5173`)
//     pointing at a running `npm run dev`.  Skip if unreachable.
//   * A local GGUF at $LLAMA_WEBGPU_GGUF (default
//     `~/git/cognition/fixtures/gguf/SmolLM2-135M-Instruct-Q8_0.gguf`);
//     uploaded through the panel's file input so we don't hit
//     HuggingFace during the test.  Skip if the file is missing.
//
// # What it exercises
//
//   1. Chromium boot with JSPI + WebGPU features enabled.
//   2. Navigation + tab switch to the "Llama-on-WebGPU (adopt-mode)"
//      panel — proves the substrate-probe branch flips to ready.
//   3. Upload path: file-input → putBytesIntoXet → bytes staged.
//   4. Generate click → composed wasm boot → wasmos-browser
//      runtime-guest → all 9 imports satisfied → register call →
//      run-llm-generate call → coherent text back.
//   5. DOM assertion: the completion `<pre>` contains "Paris".
//      Same baseline the Node-side headless test uses.
//
// # Failure modes it catches
//
//   * JSPI unavailable → wasmcm_runtime_guest instantiate traps.
//   * WebGPU unavailable → panel gates behind "Substrate not
//     ready" — the substrate-ready assertion below fails first.
//   * Import-arity or slot-table regression → wasmcm_call_export
//     traps; error surfaces in the panel-error <pre>.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { statSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, resolve } from 'node:path';

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(HERE, '..', '..');

const BASE_URL = process.env.LLAMA_WEBGPU_BASE_URL ?? 'http://localhost:5173';
const GGUF_PATH = process.env.LLAMA_WEBGPU_GGUF
  ?? resolve(REPO_ROOT, 'fixtures/gguf/SmolLM2-135M-Instruct-Q8_0.gguf');

// Same prompt the Node-side headless test uses.  Under greedy
// SmolLM2-135M-Instruct the completion contains "Paris" (matches
// the substrate baseline captured in
// docs/bench-snapshots/ggml-webgpu-2026-09-28-gguf-substrate.json).
const PROMPT = 'The capital of France is';
const EXPECTED_TOKEN_SUBSTRING = /Paris/;

function fileExists(p) {
  try { statSync(p); return true; } catch { return false; }
}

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

test('llama-webgpu browser lane: end-to-end generate in Chromium', { timeout: 300_000 }, async (t) => {
  const pw = await tryImportPlaywright();
  if (!pw) {
    return t.skip('playwright not installed — `npm i -D playwright` to enable');
  }
  if (!(await serverReachable(BASE_URL))) {
    return t.skip(`vite dev server not reachable at ${BASE_URL} — start with 'npm run dev'`);
  }
  if (!fileExists(GGUF_PATH)) {
    return t.skip(`GGUF fixture missing at ${GGUF_PATH} — set LLAMA_WEBGPU_GGUF or stage fixtures/gguf/*.gguf`);
  }

  // Headed mode surfaces a real GPU adapter (macOS Metal / Windows
  // D3D12 / Linux Vulkan), which exposes shader-f16 — needed for
  // ggml-webgpu's `device_count = 1` gate.  Headless (default)
  // gives SwiftShader on most CI, which lacks shader-f16 and
  // correctly falls back to CPU.  Set LLAMA_WEBGPU_HEADED=1 to
  // exercise the real WebGPU-engaged path.
  const HEADED = process.env.LLAMA_WEBGPU_HEADED === '1';
  const browser = await pw.chromium.launch({
    args: [
      '--enable-experimental-webassembly-features',
      '--js-flags=--experimental-wasm-jspi',
      '--enable-unsafe-webgpu',
      '--enable-features=Vulkan,UseSkiaRenderer',
    ],
    headless: !HEADED,
  });

  const consoleLines = [];
  const errors = [];

  try {
    const context = await browser.newContext();
    const page = await context.newPage();
    page.on('console', (msg) => {
      const text = msg.text();
      consoleLines.push(`[${msg.type()}] ${text}`);
      if (msg.type() === 'error') errors.push(text);
    });
    page.on('pageerror', (e) => errors.push(String(e)));

    await page.goto(BASE_URL, { waitUntil: 'domcontentloaded' });

    // Switch to the Llama panel.  App.jsx picks panels via a
    // <select> now (tab strip was overflowing) — select by
    // option value ('llama-webgpu' matches the TABS entry in
    // App.jsx).
    const picker = page.locator('.tabbar select').or(page.getByRole('combobox'));
    await picker.first().selectOption('llama-webgpu');

    // Wait for the substrate-probe branch to flip from "Probing…"
    // to the model-controls area.  A "Substrate not ready" banner
    // fails the run early with the specific gap.
    await page.waitForSelector('.llama-webgpu-panel', { timeout: 10_000 });
    const gapBanner = await page.$('.llama-webgpu-panel .panel-error');
    if (gapBanner) {
      const gapText = (await gapBanner.textContent()) ?? '';
      if (/Substrate not ready/i.test(gapText)) {
        throw new Error(`substrate probe failed: ${gapText.replace(/\s+/g, ' ').trim()}`);
      }
    }

    // Upload path: the "or upload local .gguf" file input.  Playwright
    // sends the local file into the DOM's file-picker; the panel's
    // handleUpload seeds Xet OPFS + flips modelStatus to ready.
    const uploadInput = await page.waitForSelector(
      '.llama-webgpu-panel input[type="file"][accept=".gguf"]',
      { timeout: 5000 },
    );
    await uploadInput.setInputFiles(GGUF_PATH);

    // Model status shows "Model ready" once the upload settles.
    await page.waitForFunction(
      () => {
        const el = document.querySelector('.llama-webgpu-panel .panel-status');
        return el && /Model ready/i.test(el.textContent || '');
      },
      null,
      { timeout: 60_000 },
    );

    // Fill the prompt (leave max-tokens at default 32).
    await page.fill('.llama-webgpu-panel textarea', PROMPT);

    // Install a growth observer BEFORE clicking Generate so we
    // capture per-token DOM updates while they land, instead of
    // reading `pre.textContent` after the stream is finished
    // (which would flatten every update into one final value).
    // The observer polls the `.panel-output pre` at 100ms and
    // stores unique-length transitions into `window.__growth`.
    await page.evaluate(() => {
      window.__growth = [];
      const tick = () => {
        const pre = document.querySelector('.llama-webgpu-panel .panel-output pre');
        const len = pre ? (pre.textContent || '').length : 0;
        const last = window.__growth[window.__growth.length - 1];
        if (last === undefined || last !== len) window.__growth.push(len);
      };
      window.__growthTimer = setInterval(tick, 100);
    });

    // Fire the generate.
    await page.getByRole('button', { name: /^Generate$/ }).click({ timeout: 5000 });

    // Wait up to 120s for the first token to render.  The panel
    // streams tokens one at a time through generateStream (WIT
    // verbs run-llm-generate-start / -poll).  Cold boot goes:
    //   fetch composed wasm → parseComponent → 9 imports registered
    //   → instantiate → register → generate-start (prompt-decode)
    //   → first token → subsequent tokens.
    await page.waitForFunction(
      () => {
        const pre = document.querySelector('.llama-webgpu-panel .panel-output pre');
        return pre && pre.textContent && pre.textContent.length > 0;
      },
      null,
      { timeout: 120_000 },
    );

    // Wait for the "done · N tokens" status marker before reading
    // the final completion.  This handshakes with the panel's
    // stream-loop terminator.
    await page.waitForFunction(
      () => {
        const s = document.querySelectorAll('.llama-webgpu-panel .panel-status');
        for (const el of s) {
          if (/\bdone\b/.test(el.textContent || '')) return true;
        }
        return false;
      },
      null,
      { timeout: 120_000 },
    );

    // Stop the growth observer + pull the growth curve.
    const growth = await page.evaluate(() => {
      clearInterval(window.__growthTimer);
      return window.__growth;
    });
    const completion = await page.$eval(
      '.llama-webgpu-panel .panel-output pre',
      (el) => el.textContent || '',
    );
    console.error(`[llama-webgpu.playwright] growth samples = ${JSON.stringify(growth)}`);
    // A streaming panel produces multiple distinct length values;
    // a batched-generate panel produces just `[0, final_length]`.
    // Under headless SwiftShader (default) the panel emits ~one
    // sample per token — assert >=3 distinct lengths for a robust
    // streaming smoke.  Under HEADED with real WebGPU the compute
    // runs on the GPU thread while setInterval polling can be
    // starved by heavy dispatch batches, so the observer sees
    // fewer samples even though tokens landed intermediately.
    // Relax the bound in that mode; the WebGPU-engagement checks
    // below are the real signal for the headed path.
    const minGrowth = HEADED ? 1 : 3;
    assert.ok(
      growth.length >= minGrowth,
      `stream must produce incremental updates; got ${growth.length} distinct lengths: ${JSON.stringify(growth)}`,
    );
    // The panel renders `<prompt><completion>` in the <pre>.
    assert.ok(
      completion.startsWith(PROMPT),
      `completion must begin with the prompt; got ${JSON.stringify(completion.slice(0, 80))}`,
    );
    const generated = completion.slice(PROMPT.length);
    assert.ok(
      generated.length > 0,
      'generated span must be non-empty',
    );
    assert.match(
      generated,
      EXPECTED_TOKEN_SUBSTRING,
      `generated text must mention Paris (baseline); got ${JSON.stringify(generated)}`,
    );

    // No page/console errors indicative of substrate regressions.
    for (const e of errors) {
      assert.doesNotMatch(
        e,
        /wasmcm_(instantiate|call_export)|no ProviderRouter registered|RuntimeGuestError/,
        `console/page error indicative of browser-lane regression: ${e}`,
      );
    }

    // eslint-disable-next-line no-console
    console.error(`[llama-webgpu.playwright] generated = ${JSON.stringify(generated.slice(0, 200))}`);

    // Backend-registry diagnostic: the driver console.errors a
    // `[ggml-webgpu-lane] registry: N backends, WebGPU devs=M`
    // line during register.  Headless SwiftShader has no shader-f16
    // → devs=0 (CPU fallback); headed native GPU should → devs=1
    // (real WebGPU engagement).  Assert the appropriate side.
    const regLine = consoleLines
      .map((l) => l.match(/registry:\s*(\d+)\s*backends,\s*WebGPU devs=(\d+)/))
      .find(Boolean);
    if (regLine) {
      const regCount = Number(regLine[1]);
      const webgpuDevs = Number(regLine[2]);
      // eslint-disable-next-line no-console
      console.error(
        `[llama-webgpu.playwright] backend registry: ${regCount} backends, WebGPU devs=${webgpuDevs}`,
      );
      assert.ok(regCount >= 1, `expected at least 1 backend registered; got ${regCount}`);
      if (HEADED) {
        assert.equal(
          webgpuDevs,
          1,
          `LLAMA_WEBGPU_HEADED=1 expects WebGPU device engaged (devs=1); got ${webgpuDevs} — check adapter shader-f16 support`,
        );
        // Also assert at least one layer landed on the WebGPU device.
        const anyWebGpuLayer = consoleLines.some((l) =>
          /load_tensors: layer\s+\d+ assigned to device WebGPU/.test(l),
        );
        assert.ok(
          anyWebGpuLayer,
          'headed mode expects at least one llama.cpp layer assigned to device WebGPU',
        );
      }
    } else if (HEADED) {
      throw new Error(
        'LLAMA_WEBGPU_HEADED=1 but registry diagnostic line was not seen — driver may have failed silently',
      );
    }

    // ── Stop button ──────────────────────────────────────────────
    //
    // Kick off a second generate with a large max-tokens, then click
    // Stop after the first few tokens have landed.  Asserts:
    //   * the status text ends with `stopped · N tokens`
    //   * N is strictly less than the max-tokens the caller asked for
    //     (i.e. the loop did stop early)
    //   * a follow-on generate still works — session_cleanup is
    //     idempotent
    // Bump max-tokens to 128 so we have plenty of time to click Stop
    // between token arrivals.
    //
    // Under LLAMA_WEBGPU_HEADED, real-GPU per-token latency in Node
    // via Playwright exceeds the Stop-timing budget (each poll is
    // a full JSPI-suspended round-trip through Dawn's shader
    // compilation).  Skip the Stop sub-test in that mode — the
    // WebGPU-engagement assertions above are the substantive
    // verification for the headed path.
    if (HEADED) {
      console.error('[llama-webgpu.playwright] skipping Stop-timing sub-test under LLAMA_WEBGPU_HEADED');
      return;
    }
    await page.fill('.llama-webgpu-panel input[type="number"]', '128');
    // Re-install the growth observer (the first test cleared its
    // interval).  Same shape as the earlier install.
    await page.evaluate(() => {
      window.__growth = [];
      const tick = () => {
        const pre = document.querySelector('.llama-webgpu-panel .panel-output pre');
        const len = pre ? (pre.textContent || '').length : 0;
        const last = window.__growth[window.__growth.length - 1];
        if (last === undefined || last !== len) window.__growth.push(len);
      };
      window.__growthTimer = setInterval(tick, 100);
    });
    await page.getByRole('button', { name: /^Generate$/ }).click({ timeout: 5000 });
    // Wait for a handful of tokens to land, then Stop.
    await page.waitForFunction(
      () => (window.__growth?.length ?? 0) >= 3,
      null,
      { timeout: 60_000 },
    );
    await page.getByRole('button', { name: /^Stop$/ }).click({ timeout: 5000 });
    // Status should end with `stopped · <n> tokens`.
    await page.waitForFunction(
      () => {
        const s = document.querySelectorAll('.llama-webgpu-panel .panel-status');
        for (const el of s) {
          if (/stopped\s*·\s*\d+\s+tokens/.test(el.textContent || '')) return true;
        }
        return false;
      },
      null,
      { timeout: 30_000 },
    );
    const stoppedStatus = await page.evaluate(() => {
      const s = document.querySelectorAll('.llama-webgpu-panel .panel-status');
      for (const el of s) {
        const m = /stopped\s*·\s*(\d+)\s+tokens/.exec(el.textContent || '');
        if (m) return { text: el.textContent, count: Number(m[1]) };
      }
      return null;
    });
    assert.ok(stoppedStatus, 'panel must show stopped status after Stop click');
    assert.ok(
      stoppedStatus.count < 128,
      `stopped early: got ${stoppedStatus.count} tokens (expected < 128 requested)`,
    );
    console.error(`[llama-webgpu.playwright] stopped at ${stoppedStatus.count} tokens`);
  } finally {
    if (process.env.LLAMA_WEBGPU_DUMP_CONSOLE === '1') {
      // eslint-disable-next-line no-console
      console.error('── console lines ──');
      for (const line of consoleLines) {
        // eslint-disable-next-line no-console
        console.error(line);
      }
    }
    await browser.close();
  }
});
