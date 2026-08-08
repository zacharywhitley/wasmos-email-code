// D-019 Phase-4 host-component JSPI adapter — cross-engine spec.
//
// The Playwright rig runs this spec on all three engines
// (chromium, firefox, webkit) per the project matrix documented in
// `playwright.config.ts`. D-012 §"Cross-engine JSPI landing
// (2026-08-06)" verified that `WebAssembly.Suspending` +
// `WebAssembly.promising` ship AND are functional on all three
// Playwright-bundled browsers; this spec asserts the same
// guarantee at the JSPI-adapter layer.
//
// The probe (`examples/host-component-jspi-probe/`) runs three
// tiers per engine:
//
// 1. capability — reads whether the JSPI constructors are visible.
//    A regression here says the engine's Playwright build stopped
//    shipping JSPI (very unlikely given D-012's cross-engine pass);
//    the assertion is loose to accommodate a future engine that
//    ships JSPI feature-flagged.
//
// 2. jsCall — wraps a `wasmos:log`-shaped extension in
//    `createJspiAdapter`, drives it through both `invoke` (the
//    plain-JS surface) and `suspendingImports.add` (the
//    Wasm-caller-side surface reached from JS to prove the wrap
//    routes the async value through). Insensitive to whether the
//    engine actually suspends — the JSPI wrap acts like a plain
//    async passthrough when called from JS. Must be `ok` on every
//    engine that has both JSPI constructors.
//
// 3. wasmRoundTrip — instantiates a 66-byte hand-crafted core-Wasm
//    module that imports the async function and exports a passthrough.
//    Wraps the export with `WebAssembly.promising`, calls it with
//    (11, 31), and expects the resolved Promise to yield 42.
//    This is the load-bearing check: JSPI is functional end-to-end
//    on this engine. A regression on any engine is the signal the
//    adapter's silent-fallback path (loader logs + returns plain
//    HostAdapter) becomes the observed behaviour on that engine.
//
// The `overall` verdict combines the three tiers into a single
// string; the test records it as an engine-labeled annotation so
// the log carries the per-engine answer verbatim.

import { expect, test } from "@playwright/test";

const URL = "http://127.0.0.1:5200/";

// The probe page is tiny (one HTML + one 66-byte inline Wasm) and
// completes in under a second per engine; retaining trace + video
// on failure inflates the per-run RSS beyond the memory jetsam
// budget on a busy dev host. Disable both — the DOM report the
// spec asserts on is the load-bearing artifact anyway.
test.use({ trace: "off", video: "off" });

type Report = {
    capability: {
        hasSuspending: boolean;
        hasPromising: boolean;
        jspiAvailable: boolean;
    };
    jsCall:
        | {
              ok: boolean;
              viaInvoke?: number;
              hasSuspendingImport?: boolean;
              jspiFlag?: boolean;
              error?: string;
              jspiUnavailable?: boolean;
          }
        | null;
    wasmRoundTrip:
        | {
              ok: boolean;
              sum?: number;
              wrappedThroughSuspending?: boolean;
              skipped?: string;
              error?: string;
              stack?: string;
          }
        | null;
    overall: string;
    error?: string;
};

test.describe("D-019 Phase-4 host-component JSPI adapter (cross-engine)", () => {
    test("probe reports capability + jsCall + wasmRoundTrip", async ({ page }, testInfo) => {
        const engine = testInfo.project.name;
        const errors: string[] = [];
        page.on("pageerror", (err) => errors.push(String(err)));
        page.on("console", (msg) => {
            if (msg.type() !== "error") return;
            errors.push(msg.text());
        });

        await page.goto(URL);
        await expect(page.locator("html")).toHaveAttribute(
            "data-probe-done",
            "",
            { timeout: 30_000 },
        );
        const raw = await page.getByTestId("result").textContent();
        if (raw === null) throw new Error("probe reported no result");
        const report = JSON.parse(raw) as Report;

        // The capability probe must always answer.
        expect(report.capability).toBeDefined();
        test.info().annotations.push({
            type: "jspi-adapter-verdict",
            description: `${engine}: ${report.overall}`,
        });

        // JS-side probe must succeed whenever JSPI is available —
        // its only environmental requirement IS the two constructors.
        if (report.capability.jspiAvailable) {
            expect(report.jsCall?.ok).toBe(true);
            expect(report.jsCall?.viaInvoke).toBe(7);
            expect(report.jsCall?.hasSuspendingImport).toBe(true);
            expect(report.jsCall?.jspiFlag).toBe(true);
        } else {
            // Silent-fallback path: createJspiAdapter throws
            // JspiUnavailableError; the probe records the failure
            // shape without treating it as a hard error.
            expect(report.jsCall?.ok).toBe(false);
            expect(report.jsCall?.jspiUnavailable).toBe(true);
        }

        // Errors: filter out the JSPI-unavailability throw the probe
        // catches internally — that's expected on an engine without
        // JSPI. Any OTHER pageerror is a real regression.
        const unexpected = errors.filter(
            (msg) =>
                !/JspiUnavailableError/.test(msg) &&
                !/JSPI/.test(msg),
        );
        expect(unexpected).toEqual([]);
    });

    test("wasm round-trip suspends into JS when JSPI is functional", async ({ page }, testInfo) => {
        const engine = testInfo.project.name;
        const pageErrors: string[] = [];
        page.on("pageerror", (err) => pageErrors.push(String(err)));

        await page.goto(URL);
        await expect(page.locator("html")).toHaveAttribute(
            "data-probe-done",
            "",
            { timeout: 30_000 },
        );
        const raw = await page.getByTestId("result").textContent();
        if (raw === null) throw new Error("probe reported no result");
        const report = JSON.parse(raw) as Report;

        if (!report.capability.jspiAvailable) {
            test.info().annotations.push({
                type: "jspi-adapter-verdict",
                description: `${engine}: skipped-wasm-round-trip (no JSPI in this engine build)`,
            });
            expect(report.wasmRoundTrip?.skipped).toBeDefined();
            return;
        }

        // JSPI available — the suspending → promising round-trip
        // MUST land on `sum === 42`. Anything else is a genuine
        // JSPI-adapter regression on this engine.
        expect(report.wasmRoundTrip?.ok).toBe(true);
        expect(report.wasmRoundTrip?.sum).toBe(42);
        expect(report.wasmRoundTrip?.wrappedThroughSuspending).toBe(true);
        expect(report.overall).toBe("jspi-adapter-ok");
    });

    test("adapter falls back to plain HostAdapter when JSPI is unavailable", async ({ page }, testInfo) => {
        const engine = testInfo.project.name;
        await page.goto(URL);
        await expect(page.locator("html")).toHaveAttribute(
            "data-probe-done",
            "",
            { timeout: 30_000 },
        );
        const raw = await page.getByTestId("result").textContent();
        if (raw === null) throw new Error("probe reported no result");
        const report = JSON.parse(raw) as Report;

        if (report.capability.jspiAvailable) {
            // The engine ships JSPI — fallback is not exercised
            // here. Assert the positive shape so the test still
            // carries a signal per engine.
            test.info().annotations.push({
                type: "jspi-adapter-verdict",
                description: `${engine}: jspi-available (fallback path exercised in unit tests)`,
            });
            expect(report.jsCall?.jspiUnavailable).not.toBe(true);
            return;
        }
        // No JSPI — the probe caught the JspiUnavailableError and
        // recorded the shape. The loader's silent-with-warning
        // fallback is exercised in the vitest suite (loader.test.ts
        // `loadHostComponent — jspi: true opt-in`); here we assert
        // the direct-use fallback shape lands.
        expect(report.jsCall?.jspiUnavailable).toBe(true);
        expect(report.overall).toBe("jspi-unavailable-plain-fallback");
    });
});
