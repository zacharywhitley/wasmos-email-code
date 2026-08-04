// Counter demo — Datastar skin. Same wasm component, same @wasmos/sdk
// substrate. @wasmos/datastar's mountWasmosView owns the counter
// subtree via DomPatcher; Datastar's data-signals-* / data-text
// bindings drive the peripheral metadata display via a JS-dispatched
// `wasmos-patch` window event.

import { expect, test } from "@playwright/test";

const URL = "http://127.0.0.1:5188/";

test.describe("counter-datastar example — Datastar adapter parity", () => {
    test("mounts, increments through @wasmos/datastar's mountWasmosView", async ({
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
