// docs/vela-strategy.md's `<DataTable source="customers"/>` demo —
// but now wearing the Vela IR skin. Companion to data-table.spec.ts:
// that spec proves the capsule owns the query state; this one proves
// the presentation layer (colour, cell colour, header colour) resolves
// through @vela/theme-* tokens even though the DOM subtree came from
// the wasm capsule's DomPatcher, not from JS.
//
// Design shape (see packages/components-core/src/vela-table.ts and
// crates/wasmos-datatable-component/src/lib.rs):
//
//   * Capsule emits `<table part="root">`, `<tr part="row">`,
//     `<td part="cell">`, etc.
//   * <vela-table> is in "adopted" mode via velaTableEl.attach(rootEl)
//     — its shadow chrome is a bare <slot>, so the capsule's own
//     <table> is the visible surface.
//   * A document-scoped light-DOM stylesheet targets those `part=`
//     attributes and resolves colour through --vela-color-* custom
//     properties. setTheme(name) rewrites those custom-property
//     values in place; the browser re-cascades — no unmount.
//
// The exit criterion for this spec is: a row's computed background
// changes when the theme swaps, AND the DomPatcher's mount subtree
// keeps its identity (same rendered <tbody> element, same row count).

import { expect, test } from "@playwright/test";

const URL = "http://127.0.0.1:5184/";

test.describe("themed data-table — vela-table adopts the capsule mount", () => {
    test("row background follows setTheme(...) without remounting the tbody", async ({
        page,
    }) => {
        await page.goto(URL);
        await expect(page.locator("html")).toHaveAttribute(
            "data-wasmos-ready",
            "",
            { timeout: 30_000 },
        );

        // Sanity — the wrapping <vela-table> is in adopted mode. This
        // is the load-bearing wiring; without it none of the theme
        // rules match.
        const vt = page.getByTestId("vela-table");
        await expect(vt).toHaveAttribute("data-vela-mount", "attached");
        await expect(vt).toHaveAttribute("variant", "striped");

        // The datatable's own <table part="root"> is a light-DOM
        // descendant of <vela-table>.
        const tableInfo = await vt.evaluate((el) => {
            const t = el.querySelector('[part="root"]');
            const th = el.querySelector('[part="header-cell"]');
            const row = el.querySelector('[part="row"]');
            return {
                tableTag: t ? t.tagName.toLowerCase() : null,
                headerTag: th ? th.tagName.toLowerCase() : null,
                rowTag: row ? row.tagName.toLowerCase() : null,
            };
        });
        expect(tableInfo).toEqual({
            tableTag: "table",
            headerTag: "th",
            rowTag: "tr",
        });

        // Identity check — grab the tbody element handle now so we can
        // assert the SAME node is present after the theme swap (proves
        // the DomPatcher didn't unmount + rebuild).
        const preTbodyId = await vt.evaluate((el) => {
            const tb = el.querySelector('[part="body"]');
            if (!tb) return null;
            // Stamp a marker attribute so we can assert on identity
            // after the swap — Playwright's element-handle identity
            // isn't guaranteed across page.evaluate boundaries.
            tb.setAttribute("data-preswap-tbody", "1");
            return tb.getAttribute("data-wasmos-node");
        });
        expect(preTbodyId).not.toBeNull();

        // Baseline (light theme).
        const rowBgLight = await vt.evaluate((el) => {
            // Second data row — the striped variant tints even rows,
            // so nth-child(2) is the visible sample of the theme's
            // surface-panel token.
            const row = el.querySelector('[part="body"] [part="row"]:nth-child(2)');
            return row
                ? window.getComputedStyle(row as HTMLElement).backgroundColor
                : null;
        });
        const headerBgLight = await vt.evaluate((el) => {
            const th = el.querySelector('[part="head"]');
            return th
                ? window.getComputedStyle(th as HTMLElement).backgroundColor
                : null;
        });
        // Light theme's color.surface-panel = #f9fafb = rgb(249, 250, 251).
        expect(rowBgLight).toBe("rgb(249, 250, 251)");
        expect(headerBgLight).toBe("rgb(249, 250, 251)");

        // Swap to dark.
        await page.selectOption('[data-testid="theme-select"]', "dark");
        // No CSS transition on the adopted stylesheet, but give the
        // browser a tick to re-cascade the custom-property changes.
        await page.waitForTimeout(50);

        const rowBgDark = await vt.evaluate((el) => {
            const row = el.querySelector('[part="body"] [part="row"]:nth-child(2)');
            return row
                ? window.getComputedStyle(row as HTMLElement).backgroundColor
                : null;
        });
        // Dark theme's color.surface-panel = #111827 = rgb(17, 24, 39).
        expect(rowBgDark).toBe("rgb(17, 24, 39)");
        expect(rowBgDark).not.toBe(rowBgLight);

        // The tbody element identity survives — same marker attribute
        // is still there, same wasmos node id.
        const postTbodyId = await vt.evaluate((el) => {
            const tb = el.querySelector('[data-preswap-tbody="1"]');
            return tb ? tb.getAttribute("data-wasmos-node") : null;
        });
        expect(postTbodyId).toBe(preTbodyId);

        // And the semantic behaviour is untouched — the capsule still
        // reports 30 rows, no unmount was triggered by the theme swap.
        const rowCount = await page.evaluate(() => {
            // @ts-expect-error test hook installed by main.mjs
            return window.__wasmos.getRowCount();
        });
        expect(rowCount).toBe(30);

        // Swap to high-contrast — sanity that all three themes work.
        await page.selectOption('[data-testid="theme-select"]', "high-contrast");
        await page.waitForTimeout(50);
        const rowBgHc = await vt.evaluate((el) => {
            const row = el.querySelector('[part="body"] [part="row"]:nth-child(2)');
            return row
                ? window.getComputedStyle(row as HTMLElement).backgroundColor
                : null;
        });
        // HC theme's color.surface-panel = #ffffff.
        expect(rowBgHc).toBe("rgb(255, 255, 255)");
    });

    test("sort indicator arrow appears under the sorted column", async ({
        page,
    }) => {
        await page.goto(URL);
        await expect(page.locator("html")).toHaveAttribute(
            "data-wasmos-ready",
            "",
            { timeout: 30_000 },
        );

        // At mount, no sort — every sort-indicator span is empty.
        const preSortText = await page.evaluate(() => {
            const spans = document.querySelectorAll(
                '[part="header-cell"] [part="sort-indicator"]',
            );
            return Array.from(spans).map((s) => s.textContent);
        });
        expect(preSortText).toEqual(["", "", "", "", "", ""]);

        // Sort by name desc — the "name" header's indicator gets " ↓".
        await page.getByTestId("btn-sort-name-desc").click();
        await expect(page.getByTestId("version")).toHaveText("1");

        const nameIndicator = await page.evaluate(() => {
            const th = document.querySelector(
                '[part="header-cell"][data-column="name"] [part="sort-indicator"]',
            );
            return th ? th.textContent : null;
        });
        expect(nameIndicator).toBe(" ↓");

        // Other columns stay empty.
        const otherIndicators = await page.evaluate(() => {
            const spans = document.querySelectorAll(
                '[part="header-cell"]:not([data-column="name"]) [part="sort-indicator"]',
            );
            return Array.from(spans).map((s) => s.textContent);
        });
        expect(otherIndicators).toEqual(["", "", "", "", ""]);

        // Clear sort — indicator drops back to empty.
        await page.getByTestId("btn-clear-sort").click();
        await expect(page.getByTestId("version")).toHaveText("2");
        const afterClear = await page.evaluate(() => {
            const th = document.querySelector(
                '[part="header-cell"][data-column="name"] [part="sort-indicator"]',
            );
            return th ? th.textContent : null;
        });
        expect(afterClear).toBe("");
    });
});
