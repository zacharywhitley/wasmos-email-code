// Playwright driver for the browser → Wasmtime handoff demo.
//
// Reads env vars set by the Rust orchestrator:
//   BROWSER_HANDOFF_STATIC_PORT — port the static server is on
//   BROWSER_HANDOFF_URL         — the destination /handoff endpoint
//   BROWSER_HANDOFF_EXPECTED    — the counter value to reach before freeze
//
// Navigates to index.html with the demo query params, then polls the
// #status <div> until it reads DONE (success) or FAILED:* (failure).

import { expect, test } from "@playwright/test";

const staticPort = required("BROWSER_HANDOFF_STATIC_PORT");
const handoffUrl = required("BROWSER_HANDOFF_URL");
const expected = required("BROWSER_HANDOFF_EXPECTED");

function required(name) {
  const v = process.env[name];
  if (!v) throw new Error(`missing env var ${name} (set by the Rust orchestrator)`);
  return v;
}

test("browser source drives counter, freezes, and hands off to Wasmtime", async ({ page }) => {
  // Forward browser console output to the Playwright reporter so any
  // wasm-side stack trace is visible when the test flakes.
  page.on("console", (msg) => {
    // eslint-disable-next-line no-console
    console.log(`[page console:${msg.type()}] ${msg.text()}`);
  });
  page.on("pageerror", (err) => {
    // eslint-disable-next-line no-console
    console.error(`[page error] ${err.message}\n${err.stack ?? "<no stack>"}`);
  });

  const url = `http://127.0.0.1:${staticPort}/index.html?handoff=${encodeURIComponent(handoffUrl)}&expected=${encodeURIComponent(expected)}`;
  await page.goto(url);

  // Wait until the DOM status settles on DONE or FAILED:*. Poll every
  // 100ms; give the whole cycle 30 s (cold-run wallclock on developer
  // hardware is comfortably under that).
  const finalText = await page.waitForFunction(
    () => {
      const el = document.getElementById("status");
      if (!el) return null;
      const t = el.textContent ?? "";
      if (t === "DONE") return t;
      if (t.startsWith("FAILED:")) return t;
      return null;
    },
    { timeout: 30_000, polling: 100 },
  );
  const text = await finalText.jsonValue();

  // Structured diagnostic bag published by the page — pulls in the ack
  // shape + timings for the reporter to keep in the record.
  const demoStatus = await page.evaluate(() => window.__demoStatus ?? null);
  // eslint-disable-next-line no-console
  console.log(`[handoff] final status = ${text}`);
  // eslint-disable-next-line no-console
  console.log(`[handoff] window.__demoStatus = ${JSON.stringify(demoStatus)}`);

  expect(text, `unexpected final status: ${text}`).toBe("DONE");
  expect(demoStatus).not.toBeNull();
  expect(demoStatus.ack).toMatchObject({ ack: "activated", activated_generation: 1 });
});
