// Reproducible headless probe for the vela-dashboard demo's real-
// browser boot path. Complements the shipped
// `tests/browser/vela-dashboard.spec.ts` Playwright spec by
// bypassing the test-runner + fixture layer; drives Playwright's
// bundled Chromium directly, captures console + pageerrors +
// wasm network requests, and writes a JSON report + full-page
// screenshot for post-hoc inspection.
//
// Why a standalone script when the Playwright spec exists:
//
//   - The Playwright spec asserts the full golden-path (engineer →
//     manager → filter flip → selection round-trip → URL restore)
//     and needs the runtime end-to-end to actually succeed.
//   - This probe answers a narrower, always-relevant question: does
//     the demo boot at all in a real browser? It surfaces
//     bare-specifier resolution failures, wasm-fetch 404s, and the
//     Wall-A >8 MB sync-compile-on-main-thread rule with an
//     actionable fingerprint rather than a Playwright timeout.
//   - It runs without the test runner's memory footprint (the
//     Phase-3 landing note in README documents the OOM ceiling that
//     motivated the standalone-probe path).
//
// Prerequisites:
//
//   1. Run `pnpm install` at the elena-wasm repo root — this probe
//      resolves Playwright's Chromium via the repo-root
//      `node_modules/.pnpm` store (see `PLAYWRIGHT_ENTRY` below).
//   2. Boot the dashboard dev server in a separate shell:
//        pnpm --filter @wasmos/example-vela-dashboard dev
//      Port 5312, strict; the probe hits `http://127.0.0.1:5312/`.
//   3. Optional — copy `ducklink_core.wasm` into `public/` per the
//      README's "Prerequisites" step (the `dev` script already
//      calls `build-dashboard.mjs` which does this from a sibling
//      DuckLink checkout at `~/git/ducklink`).
//
// Invocation:
//
//   node examples/vela-dashboard/scripts/browser-boot-probe.mjs
//   node examples/vela-dashboard/scripts/browser-boot-probe.mjs --url=http://127.0.0.1:5312/
//   node examples/vela-dashboard/scripts/browser-boot-probe.mjs --out=/tmp/probe
//
// Exit code: 0 iff the dashboard reaches `data-vela-dashboard-ready`
// within 60 s AND no pageerror fires AND ≥1 `.wasm` request
// succeeds. Non-zero otherwise. Reports are always written.

import { mkdirSync, writeFileSync } from "node:fs";
import { resolve, dirname } from "node:path";
import { fileURLToPath } from "node:url";

import { createRequire } from "node:module";
import { existsSync } from "node:fs";

const HERE = dirname(fileURLToPath(import.meta.url));

// Playwright ships as `@playwright/test` — a devDependency of
// `tests/browser/`, pnpm-linked from a repo-root `.pnpm` store.
// Resolve via Node's require walking upward from candidate roots.
// A `.claude/worktrees/*` checkout has no `node_modules` of its own,
// so we also try the outer elena-wasm checkout when the probe runs
// from a landed worktree — no duplicate `pnpm install` needed.
function candidateRoots() {
    const roots = [HERE];
    const marker = `${"/"}.claude${"/"}worktrees${"/"}`;
    const markerIdx = HERE.indexOf(marker);
    if (markerIdx > 0) roots.push(HERE.slice(0, markerIdx));
    return roots;
}
function resolvePlaywright() {
    for (const root of candidateRoots()) {
        // tests/browser owns @playwright/test as a devDependency.
        const anchor = resolve(root, "tests", "browser", "package.json");
        if (!existsSync(anchor)) continue;
        try {
            const cjsEntry = createRequire(anchor).resolve("@playwright/test");
            // Prefer the sibling `.mjs` entry — the CJS `.js` module
            // returned by `require.resolve` does NOT re-export the
            // engine namespaces (`chromium`, `firefox`, `webkit`) at
            // the top level; the ESM entry `index.mjs` does via
            // `export * from 'playwright/test'`.
            const mjsEntry = cjsEntry.replace(/\.js$/, ".mjs");
            if (mjsEntry !== cjsEntry && existsSync(mjsEntry)) return mjsEntry;
            return cjsEntry;
        } catch {}
    }
    return null;
}
const PLAYWRIGHT_ENTRY = resolvePlaywright();

function parseArgs(argv) {
    const out = { url: "http://127.0.0.1:5312/", out: HERE };
    for (const arg of argv.slice(2)) {
        if (arg.startsWith("--url=")) out.url = arg.slice(6);
        else if (arg.startsWith("--out=")) out.out = arg.slice(6);
        else if (arg === "-h" || arg === "--help") {
            console.log("usage: browser-boot-probe.mjs [--url=...] [--out=<dir>]");
            process.exit(0);
        }
    }
    return out;
}

const { url: URL, out: OUT_DIR } = parseArgs(process.argv);
mkdirSync(OUT_DIR, { recursive: true });

// Dynamic-import Playwright so the resolution error is loud + points
// at the prerequisite check rather than a bare `ERR_MODULE_NOT_FOUND`.
if (!PLAYWRIGHT_ENTRY) {
    console.error("");
    console.error("browser-boot-probe: cannot resolve Playwright.");
    console.error("");
    console.error("Fix: run `pnpm install` at the elena-wasm repo root so");
    console.error("the `playwright` package + browser binaries are resolved.");
    console.error("");
    process.exit(2);
}
let chromium;
try {
    ({ chromium } = await import(PLAYWRIGHT_ENTRY));
} catch (err) {
    console.error("");
    console.error("browser-boot-probe: cannot load Playwright's Chromium.");
    console.error(`  tried: ${PLAYWRIGHT_ENTRY}`);
    console.error("");
    console.error("Fix: run `pnpm install` at the elena-wasm repo root so");
    console.error("the `playwright` package + browser binaries are resolved.");
    console.error("");
    console.error(`underlying error: ${err.message}`);
    process.exit(2);
}

const consoleLines = [];
const pageErrors = [];
const wasmRequests = [];

const browser = await chromium.launch({ headless: true });
const context = await browser.newContext();
const page = await context.newPage();

page.on("console", (msg) => {
    consoleLines.push(`[${msg.type()}] ${msg.text()}`);
});
page.on("pageerror", (err) => {
    pageErrors.push(String(err.stack ?? err.message ?? err));
});
page.on("response", (resp) => {
    const respUrl = resp.url();
    if (respUrl.endsWith(".wasm") || respUrl.includes(".wasm?")) {
        const headers = resp.headers();
        wasmRequests.push({
            url: respUrl,
            status: resp.status(),
            contentLength: headers["content-length"] ?? "(none)",
            contentType: headers["content-type"] ?? "(none)",
        });
    }
});

let bootStatus = "unknown";
let readyAttrSet = false;
let statusText = "(none)";
let panelCount = -1;
let revenueCount = -1;
let panelTitles = [];

try {
    console.log(`browser-boot-probe: navigating ${URL}`);
    await page.goto(URL, { waitUntil: "domcontentloaded", timeout: 30_000 });
    try {
        await page.waitForFunction(
            () => document.documentElement.hasAttribute("data-vela-dashboard-ready"),
            null,
            { timeout: 60_000 },
        );
        readyAttrSet = true;
        bootStatus = "ready";
    } catch {
        bootStatus = "timeout-waiting-for-ready";
    }

    statusText = (await page.locator("#status").textContent().catch(() => null)) ?? "(no #status)";
    panelCount = await page
        .locator(`[data-vela-dashboard="engineering-metrics"] vela-chart`)
        .count()
        .catch(() => -1);
    revenueCount = await page
        .locator(`vela-chart[data-vela-dashboard-panel="Revenue"]`)
        .count()
        .catch(() => -1);
    panelTitles = await page
        .$$eval(`[data-vela-dashboard="engineering-metrics"] vela-chart`, (els) =>
            els.map((e) => e.getAttribute("data-vela-dashboard-panel")),
        )
        .catch(() => []);

    await page.screenshot({
        path: resolve(OUT_DIR, "browser-boot-probe.png"),
        fullPage: true,
    });
} catch (err) {
    pageErrors.push(`probe error: ${String(err.stack ?? err.message ?? err)}`);
} finally {
    await browser.close();
}

const report = {
    url: URL,
    bootStatus,
    readyAttrSet,
    statusText,
    panelCount,
    revenueCount,
    panelTitles,
    wasmRequests,
    consoleLines,
    pageErrors,
};
writeFileSync(
    resolve(OUT_DIR, "browser-boot-probe.json"),
    JSON.stringify(report, null, 2) + "\n",
);

console.log(
    JSON.stringify(
        {
            bootStatus,
            readyAttrSet,
            statusText,
            panelCount,
            revenueCount,
            panelTitles,
            wasmCount: wasmRequests.length,
            consoleCount: consoleLines.length,
            pageErrorCount: pageErrors.length,
        },
        null,
        2,
    ),
);

if (pageErrors.length > 0) {
    console.log("\n--- FIRST PAGEERROR ---");
    console.log(pageErrors[0]);
}

const okReady = readyAttrSet;
const okNoErrors = pageErrors.length === 0;
const okWasm = wasmRequests.some((r) => r.status === 200);
if (!(okReady && okNoErrors && okWasm)) {
    console.log(
        `\nboot-probe FAILED: ready=${okReady} no-page-errors=${okNoErrors} wasm-fetched=${okWasm}`,
    );
    console.log(`report: ${resolve(OUT_DIR, "browser-boot-probe.json")}`);
    console.log(`screenshot: ${resolve(OUT_DIR, "browser-boot-probe.png")}`);
    process.exit(1);
}
console.log(`\nboot-probe PASS. report: ${resolve(OUT_DIR, "browser-boot-probe.json")}`);
