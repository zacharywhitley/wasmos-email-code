// Counter demo — React skin.
//
// Same wasm component + same @wasmos/sdk substrate as the counter
// example; this spec proves the ecosystem-strategy claim that swapping
// UI frameworks is a UI-only concern (per D-003 + docs/wasmos-
// ecosystem-strategy.md).

import { expect, test } from "@playwright/test";

const URL = "http://127.0.0.1:5180/";

test.describe("counter-react example — React adapter parity", () => {
    test("mounts, increments through @wasmos/react's WasmOSView + useWasmOSSession", async ({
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

        // Wait for React to complete the initial mount (session
        // becomes ready → WasmOSView effect runs → DomPatcher applies
        // the initial snapshot).
        await expect(
            page.locator('[data-wasmos-node="counter:display"]'),
        ).toHaveText("0", { timeout: 15_000 });

        // Increment once — DomPatcher applies the SetText patch from
        // the guest's stream, WasmOSView's onPatch handler bumps the
        // version state, React re-renders the version dd.
        await page.getByTestId("btn-increment").click();
        await expect(
            page.locator('[data-wasmos-node="counter:display"]'),
        ).toHaveText("1", { timeout: 5_000 });
        await expect(page.getByTestId("version")).toHaveText("1");

        // Two more clicks — stream stays open, patches keep flowing.
        await page.getByTestId("btn-increment").click();
        await page.getByTestId("btn-increment").click();
        await expect(
            page.locator('[data-wasmos-node="counter:display"]'),
        ).toHaveText("3");
        await expect(page.getByTestId("version")).toHaveText("3");

        // Decrement + reset should also flow.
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
