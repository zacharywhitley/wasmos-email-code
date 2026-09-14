// D-006 shared-instance broadcast spec.
//
// Two views mounted with the same instance-name against the counter
// component. The guest's registry deduplicates on the name and hands
// both attaches the same shared state; both attaches' StreamWriters
// land in the guest's broadcast list. This spec proves the
// consequence: incrementing on view A produces a SetText patch that
// arrives on BOTH views' subscribePatches streams.

import { expect, test } from "@playwright/test";

const URL = "http://127.0.0.1:5183/";

test.describe("counter-multi-view — D-006 shared-instance broadcast", () => {
    test("increment on view A propagates to view B", async ({ page }) => {
        const errors: string[] = [];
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

        const a = page.locator('[data-testid="counter-a"] [data-wasmos-node="counter:display"]');
        const b = page.locator('[data-testid="counter-b"] [data-wasmos-node="counter:display"]');

        // Both views render the initial snapshot at 0.
        await expect(a).toHaveText("0", { timeout: 15_000 });
        await expect(b).toHaveText("0");

        // Click A's Increment — BOTH views should tick.
        await page.getByTestId("btn-a-increment").click();
        await expect(a).toHaveText("1", { timeout: 5_000 });
        await expect(b).toHaveText("1");

        // Two more clicks on A — both track.
        await page.getByTestId("btn-a-increment").click();
        await page.getByTestId("btn-a-increment").click();
        await expect(a).toHaveText("3");
        await expect(b).toHaveText("3");

        // Now click B's Increment — the propagation is symmetric.
        await page.getByTestId("btn-b-increment").click();
        await expect(a).toHaveText("4");
        await expect(b).toHaveText("4");

        // Reset from B — both zero.
        await page.getByTestId("btn-b-reset").click();
        await expect(a).toHaveText("0");
        await expect(b).toHaveText("0");

        expect(errors).toEqual([]);
    });
});
