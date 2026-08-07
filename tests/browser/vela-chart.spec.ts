// tests/browser/vela-chart.spec.ts
//
// End-to-end Playwright spec for the D-018 Phase-1 <vela-chart>
// reference component. Drives the golden path against the
// examples/vela-chart Vite dev server (port 5199):
//
//   1. Initial render — the <vela-chart> custom element upgrades,
//      the SVG root paints, and the seed dataset produces one
//      <rect data-vela-mark="bar"> per row.
//   2. Delta application — clicking the "Add bar" button emits an
//      apply-delta with one positive row (the example never emits
//      negative rows), so the bar count strictly grows.
//   3. Selection round-trip via a click — the D3 click handler
//      writes the clicked row into the runtime's selection relation,
//      the bar's data-vela-selected attribute flips true, and a
//      vela-chart-selection CustomEvent fires on the element with
//      detail.selection carrying the clicked row.
//   4. External selection write — programmatic setSelection() on
//      the element pushes a different row into the selection; the
//      corresponding bar picks up data-vela-selected="true" and
//      the previously-selected bar flips back to "false".
//
// Plus one edge case:
//
//   - Resize — shrinking the browser viewport changes the
//     <vela-chart>'s content rect, the ResizeObserver wired in
//     connectedCallback pushes the new dimensions into the
//     runtime, and the D3 layout re-runs (bar widths shrink).
//
// Test-hook shape actually shipped:
//   - Bar marks: <rect data-vela-mark="bar" data-vela-selected="…">
//   - SVG root:  <svg part="root" data-testid="vela-chart-svg"
//                   data-vela-rendered-as data-vela-row-count
//                   data-vela-selection-count>
//   - Chart element: getRuntime() returns the VisualizationRuntime;
//     setData/applyDelta/setSelection/resize map 1:1 to the WIT verbs.
//   - Event: "vela-chart-selection", CustomEvent<{selection, runtime}>.
//   - Boot signal: <html data-wasmos-ready> set once the example's
//     boot() resolves (after setData ran and listeners were wired).
//
// Skipped:
//   - Type-attribute swap (bar → line → scatter). The example does
//     NOT expose a UI toggle for chart type; per the spec brief that
//     step is skipped. The happy-dom vitest suite in
//     packages/visualization/src/vela-chart.test.ts covers the
//     type-attribute path.
//
// Bug flagged, not fixed:
//   - The current <vela-chart> in packages/visualization dispatches
//     the outbound vela-chart-selection CustomEvent on EXTERNAL
//     setSelection calls too, not only on user clicks. The D-018
//     brief argues setSelection is the inbound direction and should
//     stay silent, but the shipped subscribe callback re-dispatches
//     any selection-changed the chart itself did not originate. This
//     spec pins the ACTUAL behaviour so the assertion is meaningful;
//     see the comment in section 4 below.

import { expect, test } from "@playwright/test";

const FRONTEND = "http://127.0.0.1:5199";
const SEED_ROW_COUNT = 5;

// Row labels the example seeds — indexed the same way the DOM bars
// end up ordered, so tests can pick "nth(1)" for Bravo etc.
const SEED_LABELS = ["Alpha", "Bravo", "Charlie", "Delta", "Echo"] as const;

test.describe("vela-chart — golden path", () => {
    test("initial render, apply-delta, click-selection, external setSelection", async ({
        page,
    }) => {
        // Any uncaught JS during boot/render surfaces here rather than
        // leaving us wondering why a later assertion is timing out.
        const pageErrors: string[] = [];
        page.on("pageerror", (err) => pageErrors.push(String(err)));

        // ─── 1. Boot + initial render ────────────────────────────
        await page.goto(FRONTEND);

        // The example sets data-wasmos-ready on <html> once
        // boot() finishes — defineVelaChart ran, setData landed,
        // and the event listeners are wired.
        await page.waitForFunction(
            () => document.documentElement.hasAttribute("data-wasmos-ready"),
            null,
            { timeout: 15_000 },
        );

        // Custom element registered.
        const definitionState = await page.evaluate(() => ({
            defined: !!customElements.get("vela-chart"),
            hasSvg: !!document.querySelector(
                "vela-chart svg[part='root']",
            ),
            hasRuntime: !!(
                document.querySelector("vela-chart") as unknown as {
                    getRuntime?: () => unknown;
                }
            )?.getRuntime?.(),
        }));
        expect(definitionState.defined, "custom element registered").toBe(true);
        expect(definitionState.hasSvg, "svg root painted").toBe(true);
        expect(
            definitionState.hasRuntime,
            "getRuntime() returns a runtime after connect",
        ).toBe(true);

        const chart = page.locator("vela-chart");
        const bars = chart.locator("rect[data-vela-mark='bar']");
        await expect(bars).toHaveCount(SEED_ROW_COUNT);
        await expect(page.getByTestId("row-count")).toHaveText(
            String(SEED_ROW_COUNT),
        );

        // The SVG root reflects the runtime's row count too — this
        // is the same attribute an external observer of the DOM
        // would key on, not just the example's readout.
        const svg = chart.locator("svg[part='root']");
        await expect(svg).toHaveAttribute(
            "data-vela-row-count",
            String(SEED_ROW_COUNT),
        );
        await expect(svg).toHaveAttribute("data-vela-rendered-as", "bar");

        // ─── 2. Delta application ────────────────────────────────
        // The example's "Add bar" button always emits a positive-only
        // delta (Foxtrot-N). Each click grows the multiset by one.
        await page.getByTestId("btn-add-bar").click();
        await expect(bars).toHaveCount(SEED_ROW_COUNT + 1);
        await expect(svg).toHaveAttribute(
            "data-vela-row-count",
            String(SEED_ROW_COUNT + 1),
        );

        await page.getByTestId("btn-add-bar").click();
        await expect(bars).toHaveCount(SEED_ROW_COUNT + 2);
        await expect(page.getByTestId("row-count")).toHaveText(
            String(SEED_ROW_COUNT + 2),
        );

        // ─── 3. Selection round-trip via a click ─────────────────
        // Install a page-side listener BEFORE the click so we can
        // count exactly how many vela-chart-selection events fire
        // and inspect their payloads. Strip the runtime reference
        // from the detail — it's a live object graph and can't
        // survive JSON serialisation across the CDP bridge.
        await page.evaluate(() => {
            (window as unknown as { __velaEvents: unknown[] }).__velaEvents =
                [];
            const el = document.querySelector("vela-chart")!;
            el.addEventListener("vela-chart-selection", (e: Event) => {
                const detail = (e as CustomEvent).detail as {
                    selection: unknown;
                };
                (
                    window as unknown as { __velaEvents: unknown[] }
                ).__velaEvents.push({ selection: detail.selection });
            });
        });

        // Click the second seed bar (Bravo, index 1).
        const secondBar = bars.nth(1);
        await secondBar.click();

        // The clicked bar is the only one flagged selected.
        await expect(secondBar).toHaveAttribute(
            "data-vela-selected",
            "true",
        );
        const selectedBars = chart.locator(
            "rect[data-vela-mark='bar'][data-vela-selected='true']",
        );
        await expect(selectedBars).toHaveCount(1);
        await expect(svg).toHaveAttribute("data-vela-selection-count", "1");

        // Exactly one CustomEvent fired; detail carries the row.
        // The seed's second row is (Bravo, 28).
        const eventsAfterClick = await page.evaluate(
            () =>
                (
                    window as unknown as {
                        __velaEvents: { selection: unknown }[];
                    }
                ).__velaEvents.map((e) => e.selection),
        );
        expect(
            eventsAfterClick,
            "one selection event per user click",
        ).toHaveLength(1);
        const firstSelection = eventsAfterClick[0] as {
            rows: { cells: { tag: string; val: unknown }[] }[];
        };
        expect(firstSelection.rows).toHaveLength(1);
        expect(firstSelection.rows[0]!.cells[0]).toEqual({
            tag: "string-cell",
            val: SEED_LABELS[1],
        });
        expect(firstSelection.rows[0]!.cells[1]).toEqual({
            tag: "number-cell",
            val: 28,
        });

        // The chart's runtime observed the same write.
        const runtimeSelectionCells = await page.evaluate(() => {
            const el = document.querySelector(
                "vela-chart",
            ) as unknown as {
                getRuntime: () => {
                    getState: () => {
                        selection: {
                            rows: { cells: { tag: string; val: unknown }[] }[];
                        };
                    };
                };
            };
            return el
                .getRuntime()
                .getState()
                .selection.rows.map((r) => r.cells);
        });
        expect(runtimeSelectionCells).toHaveLength(1);
        expect(runtimeSelectionCells[0]![0]).toEqual({
            tag: "string-cell",
            val: SEED_LABELS[1],
        });

        // The example's readout picks up the label from the event.
        await expect(page.getByTestId("selection-display")).toHaveText(
            SEED_LABELS[1],
        );

        // ─── 4. External selection write ─────────────────────────
        // Reset the event buffer, then programmatically write a
        // different row (Delta, index 3) into the runtime through
        // the chart element's public setSelection method.
        await page.evaluate(() => {
            (window as unknown as { __velaEvents: unknown[] }).__velaEvents =
                [];
            const el = document.querySelector("vela-chart") as unknown as {
                setSelection: (sel: unknown) => void;
            };
            el.setSelection({
                rows: [
                    {
                        cells: [
                            { tag: "string-cell", val: "Delta" },
                            { tag: "number-cell", val: 35 },
                        ],
                    },
                ],
            });
        });

        // The Delta bar (seed index 3) lights up; Bravo (previous
        // selection, index 1) reverts to unselected.
        await expect(bars.nth(3)).toHaveAttribute(
            "data-vela-selected",
            "true",
        );
        await expect(bars.nth(1)).toHaveAttribute(
            "data-vela-selected",
            "false",
        );
        await expect(selectedBars).toHaveCount(1);

        // The current implementation ALSO fires vela-chart-selection
        // when setSelection is called externally — the chart's
        // subscribe callback re-dispatches every selection-changed
        // it did not originate itself. The D-018 brief argues this
        // should be silent (setSelection is the inbound wire, only
        // user clicks are the outbound one), but the shipped
        // packages/visualization/src/vela-chart.ts re-dispatches
        // unconditionally on external writes. Pinning the actual
        // behaviour here so a future refactor toward "silence on
        // external writes" trips this test and forces the tension
        // to be resolved deliberately.
        const eventsAfterSetSelection = await page.evaluate(
            () =>
                (
                    window as unknown as {
                        __velaEvents: { selection: unknown }[];
                    }
                ).__velaEvents.length,
        );
        expect(
            eventsAfterSetSelection,
            "current impl re-dispatches vela-chart-selection on external setSelection",
        ).toBe(1);

        expect(pageErrors, "no page errors during the golden path").toEqual(
            [],
        );
    });
});

test.describe("vela-chart — edge cases", () => {
    test("viewport resize triggers the ResizeObserver and shrinks bar geometry", async ({
        page,
    }) => {
        // Start at a wide viewport so the vela-chart element (100%
        // width inside a max-width:48rem body) sits near its widest.
        await page.setViewportSize({ width: 1280, height: 720 });
        await page.goto(FRONTEND);
        await page.waitForFunction(
            () => document.documentElement.hasAttribute("data-wasmos-ready"),
            null,
            { timeout: 15_000 },
        );

        const chart = page.locator("vela-chart");
        const bars = chart.locator("rect[data-vela-mark='bar']");
        await expect(bars).toHaveCount(SEED_ROW_COUNT);

        // Baseline geometry of the first bar. The x for band[0] is
        // typically 0 (first band starts at the left of the plot
        // area), so width is the load-bearing metric.
        const before = await bars.nth(0).evaluate((el) => ({
            width: Number(el.getAttribute("width")),
        }));
        expect(before.width, "first bar has a positive width").toBeGreaterThan(
            1,
        );

        // Shrink the viewport. The element is width:100% and body
        // is max-width:48rem with a 1rem horizontal padding; at
        // 400px the element's content rect drops well below the
        // 1280px baseline, so ResizeObserver fires with the new
        // dimensions and the D3 layout re-runs.
        await page.setViewportSize({ width: 400, height: 300 });

        // Wait for the new geometry to land in the DOM rather than
        // sleeping — the render is microtask-coalesced and Chromium
        // can take a rAF or two to fire the ResizeObserver callback.
        await page.waitForFunction(
            (baseline: number) => {
                const bar = document.querySelector(
                    "vela-chart rect[data-vela-mark='bar']",
                );
                if (!bar) return false;
                const w = Number(bar.getAttribute("width"));
                return Number.isFinite(w) && w > 0 && w < baseline - 1;
            },
            before.width,
            { timeout: 5_000 },
        );

        const after = await bars.nth(0).evaluate((el) => ({
            width: Number(el.getAttribute("width")),
        }));
        expect(
            after.width,
            "bar width shrank after viewport shrink",
        ).toBeLessThan(before.width);

        // The runtime's stored dimensions reflect the new viewport
        // — this is the wire we're actually testing (ResizeObserver
        // → chart.resize → runtime.setDimensions).
        const runtimeDims = await page.evaluate(() => {
            const el = document.querySelector(
                "vela-chart",
            ) as unknown as {
                getRuntime: () => {
                    getState: () => {
                        dimensions: { width: number; height: number };
                    };
                };
            };
            return el.getRuntime().getState().dimensions;
        });
        expect(runtimeDims.width).toBeGreaterThan(0);
        expect(runtimeDims.width).toBeLessThan(500);
    });
});
