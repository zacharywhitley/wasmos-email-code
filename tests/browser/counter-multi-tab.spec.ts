// D-006 cross-tab clause spec (Phase-1 SSE bridge).
//
// Two INDEPENDENT browser contexts against the same page. Each
// context boots its own runtime-guest + counter component; each
// has its own tab-local capsule. The SSE relay in the Vite dev
// server (see `examples/counter-multi-tab/vite.config.mjs`) fans
// user commands from one context to the other, so their
// counters stay in step.
//
// browser.newContext() is used (not context.newPage()) because
// the point of cross-TAB is genuine isolation between the two
// clients — separate localStorage, separate BroadcastChannel /
// SharedWorker scope, separate everything except the network.
// That mirrors the eventual capsule model where the "peers" are
// two devices talking to the same backend.

import { expect, test } from "@playwright/test";
import type { BrowserContext, Page } from "@playwright/test";

const URL = "http://127.0.0.1:5189/";

async function bootPage(context: BrowserContext, errors: string[]): Promise<Page> {
    const page = await context.newPage();
    page.on("pageerror", (err) => errors.push(String(err)));
    page.on("console", (msg) => {
        if (msg.type() !== "error") return;
        const text = msg.text();
        if (text.startsWith("[JS hostCall]")) return;
        errors.push(text);
    });
    await page.goto(URL);
    await expect(page.locator("html")).toHaveAttribute(
        "data-wasmos-ready",
        "",
        { timeout: 30_000 },
    );
    // Bridge id is set alongside data-wasmos-ready, but also
    // wait for the SSE stream to have registered by polling
    // /_wasmos/cross-tab-stats — the fan-out from a POST only
    // reaches listeners that were connected when the POST
    // arrived, so we need both tabs OPEN on the relay before
    // the first click.
    await expect(page.locator("html")).toHaveAttribute(
        "data-bridge-origin",
        /.+/,
        { timeout: 15_000 },
    );
    return page;
}

async function waitForBothPeers(page: Page, key: string): Promise<void> {
    // Poll the relay's diagnostic endpoint until the room for
    // our key has at least 2 subscribers. Prevents races between
    // "second tab booted" and "second tab's EventSource open on
    // the relay".
    await expect
        .poll(async () => {
            const res = await page.request.get(`${URL}_wasmos/cross-tab-stats`);
            if (!res.ok()) return -1;
            const stats = (await res.json()) as Record<string, number>;
            return stats[key] ?? 0;
        }, { timeout: 15_000, intervals: [100, 250, 500] })
        .toBeGreaterThanOrEqual(2);
}

test.describe("counter-multi-tab — D-006 cross-tab clause", () => {
    test("increment in ctx-A ticks the counter in ctx-B", async ({ browser }) => {
        const errorsA: string[] = [];
        const errorsB: string[] = [];
        const ctxA = await browser.newContext();
        const ctxB = await browser.newContext();
        try {
            const pageA = await bootPage(ctxA, errorsA);
            const pageB = await bootPage(ctxB, errorsB);

            // Both SSE clients must be registered before the
            // first POST, otherwise A's fan-out misses B.
            await waitForBothPeers(pageA, "counter#shared");

            // Sanity: origins differ.
            const originA = await pageA.locator("html").getAttribute("data-bridge-origin");
            const originB = await pageB.locator("html").getAttribute("data-bridge-origin");
            expect(originA).toBeTruthy();
            expect(originB).toBeTruthy();
            expect(originA).not.toEqual(originB);

            const displayA = pageA.locator('[data-testid="counter"] [data-wasmos-node="counter:display"]');
            const displayB = pageB.locator('[data-testid="counter"] [data-wasmos-node="counter:display"]');
            const peerLogA = pageA.getByTestId("peer-log");
            const peerLogB = pageB.getByTestId("peer-log");

            // Both tabs render their initial snapshot at 0.
            await expect(displayA).toHaveText("0", { timeout: 15_000 });
            await expect(displayB).toHaveText("0");
            await expect(peerLogA).toHaveText("peer commands: 0");
            await expect(peerLogB).toHaveText("peer commands: 0");

            // Click Increment in ctx-A — ctx-B ticks via the bridge.
            await pageA.getByTestId("btn-increment").click();
            await expect(displayA).toHaveText("1", { timeout: 5_000 });
            await expect(displayB).toHaveText("1", { timeout: 5_000 });
            // ctx-A saw NO peer command (its own click was local);
            // ctx-B saw ONE peer command (the replay).
            await expect(peerLogA).toHaveText("peer commands: 0");
            await expect(peerLogB).toHaveText("peer commands: 1");

            // Symmetric: click B, both track.
            await pageB.getByTestId("btn-increment").click();
            await expect(displayA).toHaveText("2", { timeout: 5_000 });
            await expect(displayB).toHaveText("2", { timeout: 5_000 });
            await expect(peerLogA).toHaveText("peer commands: 1");
            await expect(peerLogB).toHaveText("peer commands: 1");

            // Two more clicks on A; then a reset from B.
            await pageA.getByTestId("btn-increment").click();
            await pageA.getByTestId("btn-increment").click();
            await expect(displayA).toHaveText("4", { timeout: 5_000 });
            await expect(displayB).toHaveText("4", { timeout: 5_000 });

            await pageB.getByTestId("btn-reset").click();
            await expect(displayA).toHaveText("0", { timeout: 5_000 });
            await expect(displayB).toHaveText("0", { timeout: 5_000 });

            expect(errorsA).toEqual([]);
            expect(errorsB).toEqual([]);
        } finally {
            await ctxA.close();
            await ctxB.close();
        }
    });
});
