// D-006 cross-tab clause spec — under PLAN.md §14.1 SharedWorker host.
//
// Two tabs share ONE `SharedWorker` (the browser dedups on script URL
// + origin). The worker hosts ONE runtime-guest and ONE capsule-side
// counter instance under `(name="shared", user-scope)`. Both tabs are
// genuine second-attaches on the same D-006 instance — click
// Increment in either tab, the other tab sees the tick via its own
// patch stream from the same underlying state. No replay indirection.
//
// SharedWorker scope: same-origin, same-user, same profile. Playwright
// tabs opened via `context.newPage()` share both the origin AND the
// SharedWorker registry, which is what we want here — the whole point
// of the migration is that the shared instance is structural, not
// simulated by a relay.
//
// Cross-engine coverage: runs against `--project=chromium`,
// `--project=firefox`, and `--project=webkit`. All three engines in
// the Playwright-bundled builds (Chromium 141, Firefox 153, WebKit
// 26.5 as of the D-012 cross-engine landing) ship
// `SharedWorker`-with-module-scripts AND JSPI in SharedWorker global
// scope, so the capsule host boots the runtime-guest with `jspi:true`
// on every engine — the shared-state semantics assertions below hold
// identically. If a later engine build regresses JSPI in SharedWorker
// scope, the capsule host falls back to sync boot (see
// `installSharedWorkerHost` and jspi-in-shared-worker.spec.ts); the
// shared-state semantics this spec asserts are engine-independent
// and are exactly what the fallback is designed to preserve.

import { expect, test } from "@playwright/test";
import type { Page } from "@playwright/test";

const URL = "http://127.0.0.1:5190/";

async function bootPage(page: Page, errors: string[]): Promise<void> {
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
    await expect(page.locator("html")).toHaveAttribute(
        "data-bridge-origin",
        /.+/,
        { timeout: 15_000 },
    );
}

test.describe("counter-multi-tab — D-006 cross-tab clause (SharedWorker host)", () => {
    test("two tabs on the same SharedWorker share one instance genuinely", async ({
        browser,
    }) => {
        const errorsA: string[] = [];
        const errorsB: string[] = [];
        // Same context so both tabs share the SharedWorker registry.
        const context = await browser.newContext();
        try {
            const pageA = await context.newPage();
            const pageB = await context.newPage();
            await bootPage(pageA, errorsA);
            await bootPage(pageB, errorsB);

            const originA = await pageA.locator("html").getAttribute("data-bridge-origin");
            const originB = await pageB.locator("html").getAttribute("data-bridge-origin");
            expect(originA).toBeTruthy();
            expect(originB).toBeTruthy();
            // Distinct per-tab tokens — the tokens are just per-tab
            // UUIDs; identity of the CAPSULE is what the shared
            // worker guarantees, and that we assert via the DOM
            // state below.
            expect(originA).not.toEqual(originB);

            const displayA = pageA.locator('[data-testid="counter"] [data-wasmos-node="counter:display"]');
            const displayB = pageB.locator('[data-testid="counter"] [data-wasmos-node="counter:display"]');

            // Both tabs render the initial snapshot — because they
            // both attached to the SAME instance, both see the same
            // starting value (whichever tab was first-through set it).
            await expect(displayA).toHaveText("0", { timeout: 15_000 });
            await expect(displayB).toHaveText("0", { timeout: 15_000 });

            // Click Increment in tab A — the guest ticks its shared
            // state and broadcasts the SetText patch to every
            // subscribed writer (both tabs subscribe). Tab B sees
            // the tick without any relay in the middle.
            await pageA.getByTestId("btn-increment").click();
            await expect(displayA).toHaveText("1", { timeout: 5_000 });
            await expect(displayB).toHaveText("1", { timeout: 5_000 });

            // Symmetric: click B, both track.
            await pageB.getByTestId("btn-increment").click();
            await expect(displayA).toHaveText("2", { timeout: 5_000 });
            await expect(displayB).toHaveText("2", { timeout: 5_000 });

            // Two more increments on A, one reset from B.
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
            await context.close();
        }
    });

    test("SharedWorker survives primary-tab close — state persists in the surviving tab", async ({
        browser,
    }) => {
        const errorsA: string[] = [];
        const errorsB: string[] = [];
        const context = await browser.newContext();
        try {
            const pageA = await context.newPage();
            const pageB = await context.newPage();
            await bootPage(pageA, errorsA);
            await bootPage(pageB, errorsB);

            const displayA = pageA.locator('[data-testid="counter"] [data-wasmos-node="counter:display"]');
            const displayB = pageB.locator('[data-testid="counter"] [data-wasmos-node="counter:display"]');

            // Both tabs at 0.
            await expect(displayA).toHaveText("0", { timeout: 15_000 });
            await expect(displayB).toHaveText("0", { timeout: 15_000 });

            // Tick a couple of times via tab A.
            await pageA.getByTestId("btn-increment").click();
            await pageA.getByTestId("btn-increment").click();
            await pageA.getByTestId("btn-increment").click();
            await expect(displayA).toHaveText("3", { timeout: 5_000 });
            await expect(displayB).toHaveText("3", { timeout: 5_000 });

            // Close the primary tab (the one that first booted the
            // capsule). The SharedWorker survives — it's referenced
            // by at least one connected port (tab B).
            await pageA.close();

            // Wait a moment so the browser has time to reap tab A's
            // port; this is where a naive host that stored state in
            // the first-tab's context would drop everything.
            await pageB.waitForTimeout(500);

            // Tab B still shows 3 — its patch stream is still open
            // against the surviving instance, and its next command
            // resolves via the same host.
            await expect(displayB).toHaveText("3");

            // A fresh command from tab B lands as expected.
            await pageB.getByTestId("btn-increment").click();
            await expect(displayB).toHaveText("4", { timeout: 5_000 });

            // Open a NEW tab and confirm it attaches to the SAME
            // instance the SharedWorker has been holding — the count
            // is 4, not a fresh 0.
            const pageC = await context.newPage();
            const errorsC: string[] = [];
            await bootPage(pageC, errorsC);
            const displayC = pageC.locator('[data-testid="counter"] [data-wasmos-node="counter:display"]');
            await expect(displayC).toHaveText("4", { timeout: 15_000 });

            // A command from tab C is seen by tab B via the same
            // shared patch stream.
            await pageC.getByTestId("btn-increment").click();
            await expect(displayC).toHaveText("5", { timeout: 5_000 });
            await expect(displayB).toHaveText("5", { timeout: 5_000 });

            expect(errorsB).toEqual([]);
            expect(errorsC).toEqual([]);
        } finally {
            await context.close();
        }
    });
});
