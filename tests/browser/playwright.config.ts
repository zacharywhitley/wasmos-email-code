// Playwright config for the Phase 1 browser matrix.
//
// Two example dev servers run in parallel (5178 counter, 5179
// terminal); each spec targets its own port explicitly rather than
// relying on a global baseURL.
//
// JSPI note: @tegmentum/wasmos-browser prefers JSPI when the browser
// supports it (Chrome 137+). Playwright ships a recent chromium so
// this is on by default; the runtime-guest also has a sync fallback
// path if JSPI is unavailable, so no launch flags are required.

import { defineConfig, devices } from "@playwright/test";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";

const HERE = dirname(fileURLToPath(import.meta.url));
const COUNTER_DIR = resolve(HERE, "..", "..", "examples", "counter");
const TERMINAL_DIR = resolve(HERE, "..", "..", "examples", "terminal");
const COUNTER_REACT_DIR = resolve(HERE, "..", "..", "examples", "counter-react");
const COUNTER_VUE_DIR = resolve(HERE, "..", "..", "examples", "counter-vue");
const COUNTER_SVELTE_DIR = resolve(HERE, "..", "..", "examples", "counter-svelte");
const COUNTER_MULTI_VIEW_DIR = resolve(HERE, "..", "..", "examples", "counter-multi-view");
const DATA_TABLE_DIR = resolve(HERE, "..", "..", "examples", "data-table");
const COUNTER_ANGULAR_DIR = resolve(HERE, "..", "..", "examples", "counter-angular");
const COUNTER_HTMX_DIR = resolve(HERE, "..", "..", "examples", "counter-htmx");
const COUNTER_DATASTAR_DIR = resolve(HERE, "..", "..", "examples", "counter-datastar");
const CONTINUITY_BROWSER_DIR = resolve(HERE, "..", "..", "examples", "continuity-browser");
const COUNTER_MULTI_TAB_DIR = resolve(HERE, "..", "..", "examples", "counter-multi-tab");

export default defineConfig({
    testDir: HERE,
    testMatch: /.*\.spec\.ts/,
    fullyParallel: false,
    workers: 1,
    reporter: [["list"]],
    use: {
        trace: "retain-on-failure",
        video: "retain-on-failure",
    },
    projects: [
        {
            name: "chromium",
            use: { ...devices["Desktop Chrome"] },
        },
    ],
    webServer: [
        {
            command: `pnpm --dir ${COUNTER_DIR} start`,
            url: "http://127.0.0.1:5178",
            reuseExistingServer: !process.env["CI"],
            timeout: 120_000,
            stdout: "pipe",
            stderr: "pipe",
        },
        {
            command: `pnpm --dir ${TERMINAL_DIR} start`,
            url: "http://127.0.0.1:5179",
            reuseExistingServer: !process.env["CI"],
            timeout: 120_000,
            stdout: "pipe",
            stderr: "pipe",
        },
        {
            command: `pnpm --dir ${COUNTER_REACT_DIR} start`,
            url: "http://127.0.0.1:5180",
            reuseExistingServer: !process.env["CI"],
            timeout: 120_000,
            stdout: "pipe",
            stderr: "pipe",
        },
        {
            command: `pnpm --dir ${COUNTER_VUE_DIR} start`,
            url: "http://127.0.0.1:5181",
            reuseExistingServer: !process.env["CI"],
            timeout: 120_000,
            stdout: "pipe",
            stderr: "pipe",
        },
        {
            command: `pnpm --dir ${COUNTER_SVELTE_DIR} start`,
            url: "http://127.0.0.1:5182",
            reuseExistingServer: !process.env["CI"],
            timeout: 120_000,
            stdout: "pipe",
            stderr: "pipe",
        },
        {
            command: `pnpm --dir ${COUNTER_MULTI_VIEW_DIR} start`,
            url: "http://127.0.0.1:5183",
            reuseExistingServer: !process.env["CI"],
            timeout: 120_000,
            stdout: "pipe",
            stderr: "pipe",
        },
        {
            command: `pnpm --dir ${DATA_TABLE_DIR} start`,
            url: "http://127.0.0.1:5184",
            reuseExistingServer: !process.env["CI"],
            timeout: 120_000,
            stdout: "pipe",
            stderr: "pipe",
        },
        {
            command: `pnpm --dir ${CONTINUITY_BROWSER_DIR} start`,
            url: "http://127.0.0.1:5185",
            reuseExistingServer: !process.env["CI"],
            timeout: 120_000,
            stdout: "pipe",
            stderr: "pipe",
        },
        {
            command: `pnpm --dir ${COUNTER_ANGULAR_DIR} start`,
            url: "http://127.0.0.1:5186",
            reuseExistingServer: !process.env["CI"],
            timeout: 120_000,
            stdout: "pipe",
            stderr: "pipe",
        },
        {
            command: `pnpm --dir ${COUNTER_HTMX_DIR} start`,
            url: "http://127.0.0.1:5187",
            reuseExistingServer: !process.env["CI"],
            timeout: 120_000,
            stdout: "pipe",
            stderr: "pipe",
        },
        {
            command: `pnpm --dir ${COUNTER_DATASTAR_DIR} start`,
            url: "http://127.0.0.1:5188",
            reuseExistingServer: !process.env["CI"],
            timeout: 120_000,
            stdout: "pipe",
            stderr: "pipe",
        },
        {
            command: `pnpm --dir ${COUNTER_MULTI_TAB_DIR} start`,
            url: "http://127.0.0.1:5189",
            reuseExistingServer: !process.env["CI"],
            timeout: 120_000,
            stdout: "pipe",
            stderr: "pipe",
        },
    ],
});
