// Minimal Playwright config for the Phase 4 browser handoff test.
//
// The Rust orchestrator (`tests/e2e_browser_to_wasmtime.rs`) spawns
// `npx playwright test` after standing up two hyper servers on 127.0.0.1
// (static file server for the fixture + handoff destination). The
// orchestrator passes the ports to the spec via env vars
// (`BROWSER_HANDOFF_STATIC_PORT`, `BROWSER_HANDOFF_URL`,
// `BROWSER_HANDOFF_EXPECTED`).

import { defineConfig } from "@playwright/test";

export default defineConfig({
  testDir: "./test",
  fullyParallel: false,
  workers: 1,
  reporter: [["list"]],
  use: {
    headless: true,
    browserName: "chromium",
    // Timeouts kept short — the cold browser cycle (bundle download,
    // wasm compile, boot, drive, freeze, POST) is well under 30s on
    // developer hardware; anything longer is a stall we want to see
    // fast, not swallow.
    actionTimeout: 15_000,
    navigationTimeout: 30_000,
  },
  timeout: 60_000,
  expect: { timeout: 30_000 },
});
