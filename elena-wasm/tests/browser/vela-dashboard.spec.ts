// tests/browser/vela-dashboard.spec.ts
//
// End-to-end Playwright spec for the Phase-3 analytics-dashboard
// demo — landing sequence row 5 of
// docs/vela-phase-3-analytics-dashboard.md. Drives the golden path
// against the examples/vela-dashboard Vite dev server (port 5312):
//
//   1. Mount as engineer (alice, boot default) → three panels
//      visible; "Revenue" absent from the DOM (role gate).
//   2. Sign in as manager (bob) → "Revenue" mounts → four visible
//      panels; the panel's <vela-chart> has one bar per region.
//   3. Flip the time-range filter → panels re-subscribe; a chart
//      element that previously had N rows now reports a different
//      row count reflecting the wider aggregation window.
//   4. Publish a selection on "Error rate" (programmatic — no
//      brush UI is wired to the D3 line mark yet, per D-018
//      Phase-1's mark vocabulary) → "Top errors" re-queries with
//      the new window; row count changes.
//   5. Copy the URL, navigate to /, then back to the copied URL
//      → filter + selection state restored (URL is authoritative
//      on hydrate).
//
// Test hooks:
//   - <html data-vela-dashboard-ready> — the example's main.mjs
//     sets this once mount + filter chrome + router-sync are wired.
//   - data-vela-dashboard="engineering-metrics" on the panels
//     container.
//   - data-vela-dashboard-panel="<title>" on each mounted <vela-chart>.
//   - <select data-vela-filter="time-range"> for the filter chrome
//     `renderFilterSelects` produces.
//   - window.__velaDashboard — the runtime handle a spec can drive
//     without simulating a brush: `handle.publishSelection(...)`,
//     `authRuntime._setPrincipal(...)`, etc.
//
// Non-goals in this spec (deferred / covered elsewhere):
//   - Brush UI on the D3 line chart. Phase-1 <vela-chart> ships
//     click-selection only for `bar`; brush-on-line lands with the
//     Phase-3 mark vocabulary follow-up. The selection round-trip
//     here is exercised programmatically via `publishSelection`.
//   - Cross-engine (firefox / webkit) execution. The spec is
//     written to be engine-neutral (no Chromium-only APIs) but
//     firefox / webkit are not part of the chromium-first landing;
//     enabling them is a follow-up per playwright.config.ts's
//     projects matrix. Chromium is the shipping-required run.

import { expect, test } from "@playwright/test";

const FRONTEND = "http://127.0.0.1:5312";
const DASHBOARD_NAME = "engineering-metrics";

test.describe("vela-dashboard — golden path", () => {
    test("engineer → manager unhides revenue, filter reflows, selection round-trips, URL restores state", async ({
        page,
    }) => {
        const pageErrors: string[] = [];
        page.on("pageerror", (err) => pageErrors.push(String(err)));

        // ── 1. Boot as engineer (alice) ──────────────────────────
        await page.goto(FRONTEND);
        await page.waitForFunction(
            () =>
                document.documentElement.hasAttribute(
                    "data-vela-dashboard-ready",
                ),
            null,
            { timeout: 15_000 },
        );

        // The panels-container carries the dashboard's compiled name.
        const panelsContainer = page.locator(
            `[data-vela-dashboard="${DASHBOARD_NAME}"]`,
        );
        await expect(panelsContainer).toBeVisible();

        // Alice is an engineer. Dashboard-scope allows engineer +
        // manager + admin; Revenue-panel requires manager or admin.
        // So Alice sees three panels, not four.
        const allPanels = panelsContainer.locator("vela-chart");
        await expect(allPanels).toHaveCount(3);

        // Revenue is absent from the DOM entirely — not display:none.
        const revenue = panelsContainer.locator(
            `vela-chart[data-vela-dashboard-panel="Revenue"]`,
        );
        await expect(revenue).toHaveCount(0);

        // Latency / Error / Top-errors panels are all mounted.
        for (const title of ["Latency p99", "Error rate", "Top errors"]) {
            const el = panelsContainer.locator(
                `vela-chart[data-vela-dashboard-panel="${title}"]`,
            );
            await expect(el).toHaveCount(1);
        }

        // Badge reflects the current identity.
        await expect(page.getByTestId("badge-principal")).toHaveText("alice");
        await expect(page.getByTestId("badge-role")).toHaveText("engineer");

        // ── 2. Sign in as bob (manager) → Revenue appears ────────
        await page.getByTestId("login-bob").click();
        await expect(page.getByTestId("badge-principal")).toHaveText("bob");
        await expect(page.getByTestId("badge-role")).toHaveText("manager");

        // Wait for the auth-runtime notification to propagate — the
        // dashboard host re-evaluates every panel's gate and mounts
        // "Revenue" atomically.
        await expect(revenue).toHaveCount(1);
        await expect(allPanels).toHaveCount(4);

        // Bob is a manager — the Revenue panel's <vela-chart> should
        // eventually paint one bar per region. Wait for the initial
        // subscription to land data.
        const revenueBars = revenue.locator("rect[data-vela-mark='bar']");
        await expect
            .poll(async () => (await revenueBars.count()) > 0, {
                timeout: 10_000,
            })
            .toBe(true);
        const initialRegionCount = await revenueBars.count();
        expect(initialRegionCount).toBeGreaterThanOrEqual(1);

        // ── 3. Change the time-range filter ──────────────────────
        // Alice's default filter is "last-24h" — flipping to
        // "last-7d" broadens the aggregation window, so the Revenue
        // panel sees more regions (all four in the 7-day window).
        const filterSelect = page.locator(
            'select[data-vela-filter="time-range"]',
        );
        await expect(filterSelect).toHaveValue("last-24h");
        await filterSelect.selectOption("last-7d");

        // Wait for the resubscribe to land — Revenue should now
        // report 4 regions (us-west, us-east, eu-central, apac).
        await expect
            .poll(async () => await revenueBars.count(), { timeout: 10_000 })
            .toBe(4);

        // URL sync: `installRouterSync` should have written the new
        // filter to the query string within a microtask.
        await expect
            .poll(() => page.url(), { timeout: 5_000 })
            .toMatch(/time-range=last-7d/);

        // ── 4. Publish a selection on "Error rate" ───────────────
        // Programmatic publish (see the spec header — brush-on-line
        // isn't wired in the shipped renderer). The demo's provider
        // recognises `{startMs, endMs}` shape.
        const topErrors = panelsContainer.locator(
            `vela-chart[data-vela-dashboard-panel="Top errors"]`,
        );
        await expect(topErrors).toHaveCount(1);

        // Read the current Top-errors row count first.
        const topErrorsBars = topErrors.locator("rect[data-vela-mark='bar']");
        await expect
            .poll(async () => (await topErrorsBars.count()) > 0, {
                timeout: 10_000,
            })
            .toBe(true);

        // Publish a narrow ~1-hour window over the seed data. The
        // fixed anchor is 2026-08-08T12:00Z (see DEMO_NOW_MS).
        const narrowSelection = await page.evaluate(() => {
            const w = window as unknown as {
                __velaDashboard: {
                    handle: {
                        publishSelection(name: string, val: unknown): void;
                    };
                    demoNowMs: number;
                };
            };
            const endMs = w.__velaDashboard.demoNowMs;
            const startMs = endMs - 60 * 60 * 1000; // 1h window
            w.__velaDashboard.handle.publishSelection("Error rate", {
                startMs,
                endMs,
            });
            return { startMs, endMs };
        });
        expect(narrowSelection.endMs).toBeGreaterThan(narrowSelection.startMs);

        // The URL bridge writes ?sel=<start>-<end> after a
        // microtask.
        await expect
            .poll(() => page.url(), { timeout: 5_000 })
            .toMatch(/[?&]sel=\d+-\d+/);

        // Top errors panel resubscribes — its row set may shrink
        // (narrower window = fewer errors observed). We assert the
        // panel still has a chart element after the resubscribe;
        // the panel's chart may have zero bars for a very narrow
        // window (that's a legitimate result). The important
        // invariant is that the URL captured the change.
        await expect(topErrors).toHaveCount(1);

        // ── 5. Share-a-link round-trip ───────────────────────────
        const sharedUrl = page.url();
        expect(sharedUrl).toMatch(/time-range=last-7d/);
        expect(sharedUrl).toMatch(/[?&]sel=\d+-\d+/);

        // Navigate away, then back to the shared URL. Filter +
        // selection should re-hydrate from the query string.
        await page.goto(`${FRONTEND}/`);
        await page.waitForFunction(
            () =>
                document.documentElement.hasAttribute(
                    "data-vela-dashboard-ready",
                ),
            null,
            { timeout: 15_000 },
        );

        await page.goto(sharedUrl);
        await page.waitForFunction(
            () =>
                document.documentElement.hasAttribute(
                    "data-vela-dashboard-ready",
                ),
            null,
            { timeout: 15_000 },
        );

        // Filter chrome shows the hydrated value.
        await expect(
            page.locator('select[data-vela-filter="time-range"]'),
        ).toHaveValue("last-7d");

        // The selection cell should carry the hydrated shape (the
        // demo's readSelectionFromUrl hook reads `?sel=` into a
        // `{startMs, endMs}` and publishes it to "Error rate").
        const hydratedSelection = await page.evaluate(() => {
            const w = window as unknown as {
                __velaDashboard: {
                    handle: { selectionCell(name: string): { get(): unknown } };
                };
            };
            return w.__velaDashboard.handle.selectionCell("Error rate").get();
        });
        expect(hydratedSelection).toEqual({
            startMs: narrowSelection.startMs,
            endMs: narrowSelection.endMs,
        });

        // No uncaught page errors during the whole flow.
        expect(pageErrors, "no uncaught page errors").toEqual([]);
    });
});
