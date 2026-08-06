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
//
// Screenshot snapshots (see form-workspace-styling.spec.ts):
//
//   snapshotPathTemplate flattens baselines under a single
//   `tests/browser/screenshots/` directory rather than the Playwright
//   default of `<spec-file>-snapshots/`. Only one spec (the Styling
//   IR pixel-diff spec) commits baselines today, so a flat layout
//   reads better than one directory per spec file; every baseline
//   name is the `arg` passed to `toHaveScreenshot`, so the argument
//   itself has to remain unique across specs that opt in.
//
//   The `-{platform}` suffix keeps per-platform baselines side by
//   side (`…-darwin.png`, `…-linux.png`). Chromium on Linux paints
//   text through freetype where macOS paints through CoreText, and
//   the resulting glyph rasterisation delta exceeds the tolerance
//   budget below on the small button crop the styling spec pins.
//   `{platform}` expands from `process.platform`, so a run on macOS
//   picks up the `-darwin` file and a run on CI Linux picks up the
//   `-linux` file (see form-workspace-styling.spec.ts for the
//   regeneration recipe and the current Linux-baseline gap).
//
//   `maxDiffPixels: 200` and `threshold: 0.2` are set globally so
//   the pixel-diff spec inherits sane defaults. The tolerance
//   absorbs the sub-pixel antialiasing wobble the CSS backend
//   produces on font hinting across Chromium builds without
//   masking a genuine token / theme regression (the assertion is
//   on the ::part(root) surface which is a flat coloured
//   rectangle — the noise floor is entirely from the label text
//   and border edges).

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
const CONTINUITY_BROWSER_DIR = resolve(HERE, "..", "..", "examples", "continuity-browser");
const COUNTER_ELENA_DIR = resolve(HERE, "..", "..", "examples", "counter-elena");
const COUNTER_MULTI_TAB_DIR = resolve(HERE, "..", "..", "examples", "counter-multi-tab");
const TASK_LIST_DIR = resolve(HERE, "..", "..", "examples", "task-list");
const FORM_WORKSPACE_DIR = resolve(HERE, "..", "..", "examples", "form-workspace");
const CANCEL_TEST_DIR = resolve(HERE, "..", "..", "examples", "cancel-test");
const FORM_RECOVERY_B_DIR = resolve(HERE, "..", "..", "examples", "form-recovery-b");
const JSPI_SW_PROBE_DIR = resolve(HERE, "..", "..", "examples", "jspi-sw-probe");
const SHOELACE_PARITY_DIR = resolve(HERE, "..", "..", "examples", "shoelace-parity");
const MATERIAL_PARITY_DIR = resolve(HERE, "..", "..", "examples", "material-parity");

export default defineConfig({
    testDir: HERE,
    testMatch: /.*\.spec\.ts/,
    fullyParallel: false,
    workers: 1,
    reporter: [["list"]],
    // Kill anything squatting on the reserved 5178–5199 dev-server
    // range before we boot our own Vites. Guards against stale Vites
    // left behind by a sibling worktree grabbing our strictPort:true
    // ports first. See global-setup.ts for the trade-off (a manually
    // started dev server in that range gets killed too).
    globalSetup: "./global-setup.ts",
    snapshotPathTemplate: "{testDir}/screenshots/{arg}-{platform}{ext}",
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
        // Firefox + WebKit are opt-in for the two specs that touch
        // the SharedWorker capsule host and the JSPI-in-SharedWorker
        // probe under PLAN §14.1 (Gate 1) — see docs/decisions.md
        // §D-012 cross-engine-reality section for the empirical
        // per-engine facts these projects verify.
        //
        // The rest of the browser matrix is not yet ported to
        // firefox/webkit: specs with screenshot baselines
        // (form-workspace-styling), specs that lean on chromium-only
        // devtools APIs, and specs that use experimental web
        // platform APIs a given engine's Playwright-bundled build
        // may not ship, are expected to fail on firefox/webkit
        // until each is audited individually. Filter to the pair
        // that DOES run under all three engines with:
        //
        //   pnpm exec playwright test \
        //     --project=firefox --project=webkit \
        //     jspi-in-shared-worker.spec.ts counter-multi-tab.spec.ts
        {
            name: "firefox",
            use: { ...devices["Desktop Firefox"] },
        },
        {
            name: "webkit",
            use: { ...devices["Desktop Safari"] },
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
            command: `pnpm --dir ${COUNTER_ELENA_DIR} start`,
            url: "http://127.0.0.1:5189",
            reuseExistingServer: !process.env["CI"],
            timeout: 120_000,
            stdout: "pipe",
            stderr: "pipe",
        },
        {
            command: `pnpm --dir ${COUNTER_MULTI_TAB_DIR} start`,
            url: "http://127.0.0.1:5190",
            reuseExistingServer: !process.env["CI"],
            timeout: 120_000,
            stdout: "pipe",
            stderr: "pipe",
        },
        {
            // D-008 Phase-2 SSR demo. The dev server calls into
            // wasmos-ui-ssr-render-cli via @wasmos/ssr's subprocess
            // supervisor on GET /. The `just build-ssr-cli` and
            // `just build-task-list` recipes are prerequisites; the
            // `just test-browser` target depends on both.
            command: `pnpm --dir ${TASK_LIST_DIR} start`,
            url: "http://127.0.0.1:5191",
            reuseExistingServer: !process.env["CI"],
            timeout: 180_000,
            stdout: "pipe",
            stderr: "pipe",
        },
        {
            // Phase-3 Vela-native showcase — form-workspace. See
            // examples/form-workspace/README.md for the shape.
            command: `pnpm --dir ${FORM_WORKSPACE_DIR} start`,
            url: "http://127.0.0.1:5192",
            reuseExistingServer: !process.env["CI"],
            timeout: 120_000,
            stdout: "pipe",
            stderr: "pipe",
        },
        {
            // D-009 partial-cancel exercise. Mounts the
            // cancel-test guest, drives ViewConnection.cancel(key)
            // against a yield-point slow loop, asserts the SDK's
            // client-side short-circuit fires promptly.
            command: `pnpm --dir ${CANCEL_TEST_DIR} start`,
            url: "http://127.0.0.1:5193",
            reuseExistingServer: !process.env["CI"],
            timeout: 120_000,
            stdout: "pipe",
            stderr: "pipe",
        },
        {
            // Continuity Path B — form-recovery componentised guest
            // driven through @tegmentum/wasmos-browser's
            // bootComponentGuest. `just build-form-recovery`
            // (dep of test-browser) produces the componentised
            // .wasm; the dev server serves it plus the wasmcm
            // runtime-guest core module from the sibling
            // wit-js-bindgen checkout.
            command: `pnpm --dir ${FORM_RECOVERY_B_DIR} start`,
            url: "http://127.0.0.1:5194",
            reuseExistingServer: !process.env["CI"],
            timeout: 120_000,
            stdout: "pipe",
            stderr: "pipe",
        },
        {
            // PLAN §14.1 Gate 1 empirical probe — SharedWorker boots
            // the runtime-guest with jspi=true and reports whether the
            // full suspend chain works in SharedWorker global scope.
            // Used by tests/browser/jspi-in-shared-worker.spec.ts.
            command: `pnpm --dir ${JSPI_SW_PROBE_DIR} start`,
            url: "http://127.0.0.1:5195",
            reuseExistingServer: !process.env["CI"],
            timeout: 120_000,
            stdout: "pipe",
            stderr: "pipe",
        },
        {
            // Phase 2 Styling IR — @vela/shoelace adapter parity.
            // Renders a vela-button next to an sl-button under the
            // active Vela theme; the spec verifies both surfaces
            // resolve the same --vela-* custom properties and land
            // on the same computed colours. (Task brief called for
            // 5195; that was already occupied by jspi-sw-probe, so
            // this example took the next free port.)
            command: `pnpm --dir ${SHOELACE_PARITY_DIR} start`,
            url: "http://127.0.0.1:5196",
            reuseExistingServer: !process.env["CI"],
            timeout: 120_000,
            stdout: "pipe",
            stderr: "pipe",
        },
        {
            // Phase 2+ Styling IR — @vela/material adapter parity
            // (D-007 Tier 2 / partial fit). Renders vela-button
            // pairs next to md-filled-button / md-outlined-button /
            // md-text-button under the active Vela theme; the spec
            // verifies both surfaces resolve the same
            // --vela-color-accent AND that Material's per-component
            // token (--md-filled-button-container-color) hops
            // through the adapter's alias block to the Vela accent.
            // A companion negative-coverage assertion documents
            // that md-filled-button's parts surface exposes only
            // decorative sub-components — the Tier-2 evidence.
            command: `pnpm --dir ${MATERIAL_PARITY_DIR} start`,
            url: "http://127.0.0.1:5197",
            reuseExistingServer: !process.env["CI"],
            timeout: 120_000,
            stdout: "pipe",
            stderr: "pipe",
        },
    ],
});
