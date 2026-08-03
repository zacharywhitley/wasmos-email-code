// Playwright config for the Phase 1 browser matrix.
//
// The `webServer` block starts the counter example's Vite dev server
// on the same port (5178) the config's `baseURL` points at. Playwright
// waits for the port to open before executing the specs.
//
// JSPI note: @tegmentum/wasmos-browser prefers JSPI when the browser
// supports it (Chrome 137+). Playwright ships a recent chromium so
// this is on by default; the runtime-guest also has a sync fallback
// path if JSPI is unavailable, so no launch flags are required.

import { defineConfig, devices } from "@playwright/test";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";

const HERE = dirname(fileURLToPath(import.meta.url));
const EXAMPLE_DIR = resolve(HERE, "..", "..", "examples", "counter");

export default defineConfig({
    testDir: HERE,
    testMatch: /.*\.spec\.ts/,
    fullyParallel: false,
    workers: 1,
    reporter: [["list"]],
    use: {
        baseURL: "http://127.0.0.1:5178",
        trace: "retain-on-failure",
        video: "retain-on-failure",
    },
    projects: [
        {
            name: "chromium",
            use: { ...devices["Desktop Chrome"] },
        },
    ],
    webServer: {
        // `pnpm --dir ...` runs the counter example's dev server
        // inside its own workspace context. `--strictPort` (in
        // vite.config.mjs) prevents a stale process from redirecting
        // Playwright to a different port.
        command: `pnpm --dir ${EXAMPLE_DIR} start`,
        url: "http://127.0.0.1:5178",
        reuseExistingServer: !process.env["CI"],
        timeout: 120_000,
        stdout: "pipe",
        stderr: "pipe",
    },
});
