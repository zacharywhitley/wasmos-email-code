// Isolated Playwright config for running one spec against a
// dev server the caller started by hand. Used when the multi-
// server playwright.config.ts hits SIGKILL under host memory
// pressure (documented in PLAN §14.3's test-plan clause). Not
// wired into CI — hand-invoke with:
//
//   pnpm --dir examples/settings-pane start &   # spin up 5198
//   pnpm --dir tests/browser exec playwright test \
//       --config playwright.isolated.config.ts settings-pane.spec.ts

import { defineConfig, devices } from "@playwright/test";
import { fileURLToPath } from "node:url";
import { dirname } from "node:path";

const HERE = dirname(fileURLToPath(import.meta.url));

export default defineConfig({
    testDir: HERE,
    testMatch: /.*\.spec\.ts/,
    fullyParallel: false,
    workers: 1,
    reporter: [["list"]],
    // NO globalSetup — the port-sweep would kill the dev server
    // the caller started.
    // NO webServer — the caller starts what they need.
    expect: {
        toHaveScreenshot: {
            maxDiffPixels: 200,
            threshold: 0.2,
        },
    },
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
});
