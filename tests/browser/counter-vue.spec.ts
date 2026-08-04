// Counter demo — Vue skin. Same wasm component, same @wasmos/sdk
// substrate; only the framework changes. Proves the ecosystem-
// strategy claim per D-003 + docs/wasmos-ecosystem-strategy.md.

import { expect, test } from "@playwright/test";

const URL = "http://127.0.0.1:5181/";

test.describe("counter-vue example — Vue adapter parity", () => {
    test("mounts, increments through @wasmos/vue's useWasmOSSession", async ({
        page,
    }) => {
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

        await expect(
            page.locator('[data-wasmos-node="counter:display"]'),
        ).toHaveText("0", { timeout: 15_000 });

        await page.getByTestId("btn-increment").click();
        await expect(
            page.locator('[data-wasmos-node="counter:display"]'),
        ).toHaveText("1", { timeout: 5_000 });
        await expect(page.getByTestId("version")).toHaveText("1");

        await page.getByTestId("btn-increment").click();
        await page.getByTestId("btn-increment").click();
        await expect(
            page.locator('[data-wasmos-node="counter:display"]'),
        ).toHaveText("3");
        await expect(page.getByTestId("version")).toHaveText("3");

        await page.getByTestId("btn-decrement").click();
        await expect(
            page.locator('[data-wasmos-node="counter:display"]'),
        ).toHaveText("2");
        await page.getByTestId("btn-reset").click();
        await expect(
            page.locator('[data-wasmos-node="counter:display"]'),
        ).toHaveText("0");

        expect(errors).toEqual([]);
    });
});
