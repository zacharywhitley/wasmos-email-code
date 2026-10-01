// neat-viz example — Vela guest capsule carrying over the full view
// from ~/git/neat/crates/neat-viz (network SVG + Snake canvas +
// fitness chart). The component runs a real NEAT Snake population
// inside wasm and emits a single SetText patch per generation
// carrying a serialized GenerationSnapshot; the browser parses that
// JSON and renders exactly like the SSE-driven original.
//
// Mirrors tests/browser/counter-htmx.spec.ts's shape; dev server
// is on port 5199 per examples/neat-viz/vite.config.mjs.

import { expect, test } from "@playwright/test";

const URL = "http://127.0.0.1:5199/";

test.describe("neat-viz example — Vela guest capsule", () => {
    test("mounts, first snapshot renders, tick advances the population", async ({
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

        // waitUntil: 'domcontentloaded' because the Vela guest keeps
        // a long-lived subscribePatches stream open; the default
        // `load` event never fires.
        await page.goto(URL, { waitUntil: "domcontentloaded" });
        await expect(page.locator("html")).toHaveAttribute(
            "data-wasmos-ready",
            "",
            { timeout: 30_000 },
        );

        // First snapshot: generation 0 shown in the header pill.
        await expect(page.locator("#gen")).toHaveText("0", { timeout: 15_000 });
        // Best-genome panel badge reports node + edge counts — the
        // initial Snake topology has 11 inputs + bias + 3 outputs.
        await expect(page.locator("#net-badge")).toContainText("nodes");
        // Network SVG actually drew circles (one per node).
        await expect(page.locator("#network-svg circle").first()).toBeVisible({
            timeout: 10_000,
        });
        // Snake canvas is populated (badge includes grid size).
        await expect(page.locator("#snake-badge")).toContainText("×");
        // Fitness chart draws grid lines even before enough points to plot
        // a path, so the SVG has children on first render.
        // (not asserted — depends on whether 2+ history points exist yet).

        // Advance one generation via the component's `tick` command.
        // Target the evo-tick button by id — there's a sibling
        // snake-playback step button with the same text in the
        // right-side panel, so getByRole with /step/i is ambiguous.
        await page.locator("#btn-evo-tick").click();
        await expect(page.locator("#gen")).toHaveText("1", { timeout: 10_000 });

        // Three more ticks — ensure the SVG keeps re-rendering + the
        // stats stay consistent. Snake playback restarts each
        // generation, so the snake-overlay reflects a frame-0 position.
        await page.locator("#btn-evo-tick").click();
        await page.locator("#btn-evo-tick").click();
        await page.locator("#btn-evo-tick").click();
        await expect(page.locator("#gen")).toHaveText("4", { timeout: 10_000 });

        // Node + connection stats are integers that were updated by
        // the latest patch — just assert they're non-empty, since
        // exact counts depend on the deterministic mutation stream
        // and shouldn't be nailed down in a browser smoke test.
        const nodeCount = Number(
            (await page.locator("#s-nodes").textContent()) ?? "0",
        );
        expect(nodeCount).toBeGreaterThan(0);

        expect(errors).toEqual([]);
    });
});
