// docs/vela-strategy.md's `<DataTable source="customers"/>` demo,
// exit-criteria spec.
//
// The point of the demo — and this test — is that the wasm capsule
// owns the query state. Every assertion below reflects an
// authoritative decision the guest made in response to a UI
// command: which rows to include, which order they land in, what
// meta-line to render. Nothing in JS decides these.

import { expect, test } from "@playwright/test";

const URL = "http://127.0.0.1:5184/";

async function boot(page: import("@playwright/test").Page) {
    const errors: string[] = [];
    page.on("pageerror", (err) => errors.push(String(err)));
    page.on("console", (msg) => {
        if (msg.type() !== "error") return;
        const text = msg.text();
        // @tegmentum/wasmos-browser logs every host-call for
        // diagnostics — same filter the counter/terminal specs use.
        if (text.startsWith("[JS hostCall]")) return;
        errors.push(text);
    });
    await page.goto(URL);
    await expect(page.locator("html")).toHaveAttribute(
        "data-wasmos-ready",
        "",
        { timeout: 30_000 },
    );
    return { errors };
}

async function rowCount(page: import("@playwright/test").Page): Promise<number> {
    return page.evaluate(() => {
        // @ts-expect-error test hook installed by main.mjs
        return window.__wasmos.getRowCount();
    });
}

async function firstDataRowName(page: import("@playwright/test").Page): Promise<string | null> {
    return page.evaluate(() => {
        // @ts-expect-error test hook
        return window.__wasmos.getFirstDataRowName();
    });
}

async function metaText(page: import("@playwright/test").Page, which: string): Promise<string | null> {
    return page.evaluate((w) => {
        // @ts-expect-error test hook
        return window.__wasmos.getMetaText(w);
    }, which);
}

test.describe("data-table example — capsule owns query state", () => {
    test("initial mount renders all 30 rows with default order + meta", async ({
        page,
    }) => {
        const { errors } = await boot(page);

        // Guest seeds the fixture with 30 customers; no filter, no
        // sort at boot.
        expect(await rowCount(page)).toBe(30);
        expect(await metaText(page, "sort")).toBe("sort: none");
        expect(await metaText(page, "filter")).toBe("filter: none");
        expect(await metaText(page, "count")).toBe("rows: 30");

        // Natural order — first row is the first fixture entry.
        expect(await firstDataRowName(page)).toBe("Ada Lovelace");

        // Version at rest: no commands sent yet.
        await expect(page.getByTestId("version")).toHaveText("0");

        expect(errors).toEqual([]);
    });

    test("sort by name descending reorders rows without changing count", async ({
        page,
    }) => {
        await boot(page);
        await page.getByTestId("btn-sort-name-desc").click();

        // Wait for the version to bump — the pump has applied the
        // patch. `1` because sort was the first mutating command.
        await expect(page.getByTestId("version")).toHaveText("1");

        // Row count is unchanged; ordering flipped.
        expect(await rowCount(page)).toBe(30);
        expect(await metaText(page, "sort")).toBe("sort: name desc");
        expect(await metaText(page, "count")).toBe("rows: 30");

        // Descending by name puts the highest-collating name first.
        // Fixture's highest-name entry is Vint Cerf (V > T > S > R > ...).
        expect(await firstDataRowName(page)).toBe("Vint Cerf");
    });

    test("filter by plan=free reduces row count; clear restores", async ({
        page,
    }) => {
        await boot(page);

        // Fixture has exactly 6 free-plan customers (see fixture()).
        await page.getByTestId("btn-filter-free").click();
        await expect(page.getByTestId("version")).toHaveText("1");
        expect(await metaText(page, "filter")).toBe("filter: plan=free");
        expect(await metaText(page, "count")).toBe("rows: 6");
        expect(await rowCount(page)).toBe(6);

        // Every visible row now has plan=free — assert via the
        // rendered td cells.
        const plansAfterFilter = await page.evaluate(() =>
            Array.from(
                document.querySelectorAll('tbody td[data-column="plan"]'),
            ).map((td) => td.textContent),
        );
        expect(plansAfterFilter).toEqual(["free", "free", "free", "free", "free", "free"]);

        // Clearing restores the full 30.
        await page.getByTestId("btn-clear-filter").click();
        await expect(page.getByTestId("version")).toHaveText("2");
        expect(await metaText(page, "filter")).toBe("filter: none");
        expect(await metaText(page, "count")).toBe("rows: 30");
        expect(await rowCount(page)).toBe(30);
    });

    test("sort+filter compose; clearing both restores initial state", async ({
        page,
    }) => {
        await boot(page);

        // Sort by name asc, then filter to plan=pro. Both mutations
        // apply and the resulting view reflects both.
        await page.getByTestId("btn-sort-name-asc").click();
        await expect(page.getByTestId("version")).toHaveText("1");

        await page.getByTestId("btn-filter-pro").click();
        await expect(page.getByTestId("version")).toHaveText("2");

        expect(await metaText(page, "sort")).toBe("sort: name asc");
        expect(await metaText(page, "filter")).toBe("filter: plan=pro");

        // Pro-plan customers sorted ascending by name: first entry
        // should be "Ada Lovelace" (alphabetically first among the
        // pro-plan fixture rows).
        expect(await firstDataRowName(page)).toBe("Ada Lovelace");

        // Clear filter + sort → back to natural order and full count.
        await page.getByTestId("btn-clear-filter").click();
        await page.getByTestId("btn-clear-sort").click();
        await expect(page.getByTestId("version")).toHaveText("4");
        expect(await metaText(page, "sort")).toBe("sort: none");
        expect(await metaText(page, "filter")).toBe("filter: none");
        expect(await rowCount(page)).toBe(30);
        expect(await firstDataRowName(page)).toBe("Ada Lovelace");
    });
});
