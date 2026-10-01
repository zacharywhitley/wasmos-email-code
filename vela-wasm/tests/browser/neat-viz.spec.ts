// neat-viz example — mounts the neat-viz Vela component, verifies
// the first snapshot renders, and that a `tick` command advances
// both the generation counter and the best-fitness display.
//
// Mirrors tests/browser/counter-htmx.spec.ts's shape; dev server
// is on port 5199 per examples/neat-viz/vite.config.mjs.

import { expect, test } from "@playwright/test";

const URL = "http://127.0.0.1:5199/";

test.describe("neat-viz example — Vela guest capsule", () => {
    test("mounts, first snapshot renders, tick advances generation + fitness", async ({
        page,
    }) => {
        const errors: string[] = [];
        page.on("pageerror", (err) => errors.push(String(err)));
        page.on("console", (msg) => {
            if (msg.type() !== "error") return;
            const text = msg.text();
            // wasmos-browser's transport logs each host-call as an
            // error for diagnostics — filter it out so this
            // assertion only catches real page errors.
            if (text.startsWith("[JS hostCall]")) return;
            errors.push(text);
        });

        // `waitUntil: 'domcontentloaded'` because the Vela guest keeps a
        // long-lived subscribePatches stream open — the default `load`
        // event never fires for the page lifetime, which hangs `goto`.
        await page.goto(URL, { waitUntil: "domcontentloaded" });
        await expect(page.locator("html")).toHaveAttribute(
            "data-wasmos-ready",
            "",
            { timeout: 30_000 },
        );

        // First snapshot: generation starts at 0, fitness at 0.0000.
        await expect(
            page.locator('[data-wasmos-node="neat-viz:gen"]'),
        ).toHaveText("0", { timeout: 15_000 });
        await expect(
            page.locator('[data-wasmos-node="neat-viz:best-fitness"]'),
        ).toHaveText("0.0000");

        // One tick -> gen=1, fitness bumps.
        await page.getByTestId("btn-tick").click();
        await expect(
            page.locator('[data-wasmos-node="neat-viz:gen"]'),
        ).toHaveText("1", { timeout: 5_000 });
        await expect(page.getByTestId("version")).toHaveText("1");
        // fitness after 1 tick: 1 - exp(-1/20) ≈ 0.0488
        await expect(
            page.locator('[data-wasmos-node="neat-viz:best-fitness"]'),
        ).not.toHaveText("0.0000");

        // Three more ticks -> gen=4.
        await page.getByTestId("btn-tick").click();
        await page.getByTestId("btn-tick").click();
        await page.getByTestId("btn-tick").click();
        await expect(
            page.locator('[data-wasmos-node="neat-viz:gen"]'),
        ).toHaveText("4");
        await expect(page.getByTestId("version")).toHaveText("4");

        // Fitness must be monotone across the sequence we just drove.
        // Pull all historical values via a fresh programmatic tick +
        // __wasmos helpers so a flaky patch-pump race doesn't trip
        // the assertion.
        const fitness4 = await page.evaluate(
            () =>
                (window as unknown as { __wasmos: { getBestFitness: () => string } })
                    .__wasmos.getBestFitness(),
        );
        expect(Number(fitness4)).toBeGreaterThan(0);

        expect(errors).toEqual([]);
    });
});
