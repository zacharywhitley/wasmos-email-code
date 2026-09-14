// Continuity ladder step 3 — wasmtime → browser restore.
//
// The dev server on 5185 fetches
// `fixtures/counter-envelope.json` (frozen by the native
// `wasm-continuity-example-counter::cross_process_freeze -- 7`
// binary), hands the bytes to a wasm-bindgen shim built from
// `wasm-continuity-example-counter-wasm`, and runs
// `Substrate::restore` + `Counter::hydrate` on
// `wasm32-unknown-unknown`. This spec proves the round-trip:
//
//   * the shim's Wasm module boots without a page error;
//   * the DOM ends up with `data-continuity-ready` set;
//   * every restored field matches the fixture's `cross_process_freeze
//     -- 7` inputs — value = 7, source gen-0 → activated gen-1, the
//     stable workload_id the fixture was frozen under, no pending op,
//     four destination audit events (HandoffInitiated,
//     DestinationAccepted, ResourceRebound, DestinationActivated),
//     zero reconciliations.

import { expect, test } from "@playwright/test";

// The fixture at examples/continuity-browser/fixtures/counter-envelope.json
// was frozen with counter = 7 and the workload_id below. If the fixture
// is regenerated these values move together — see the README-style
// header at the top of examples/continuity-browser/vite.config.mjs.
const EXPECTED_COUNTER_VALUE = "7";
const EXPECTED_WORKLOAD_ID = "019fceed-be2b-7b81-9d35-d7825ae1104c";
const EXPECTED_ACTIVATED_GENERATION = "1";
const EXPECTED_SOURCE_GENERATION = "0";
const EXPECTED_COMPONENT = "kv-counter@0.1.0";
const EXPECTED_ENVELOPE_VERSION = 2;
// The destination substrate emits HandoffInitiated, DestinationAccepted,
// ResourceRebound (one per resource — the counter's kv), and
// DestinationActivated. Matches the four events the native
// cross_process_restore prints on the happy path.
const EXPECTED_DESTINATION_AUDIT_EVENT_COUNT = 4;
const EXPECTED_RECONCILIATION_COUNT = 0;

test.describe("continuity-browser — envelope restored on wasm32", () => {
    test("shim runs Substrate::restore + Counter::hydrate and matches the fixture", async ({
        page,
    }) => {
        const consoleErrors: string[] = [];
        page.on("pageerror", (err) => consoleErrors.push(String(err)));
        page.on("console", (msg) => {
            if (msg.type() !== "error") return;
            consoleErrors.push(msg.text());
        });

        await page.goto("http://127.0.0.1:5185/");

        // The shim boots synchronously after init(); this is a
        // generous timeout to accommodate the first-time wasm compile.
        await expect(page.locator("html")).toHaveAttribute(
            "data-continuity-ready",
            "",
            { timeout: 30_000 },
        );

        // Restored value visible in the big display panel.
        await expect(page.getByTestId("counter-value")).toHaveText(
            EXPECTED_COUNTER_VALUE,
        );

        // Envelope / workload metadata rendered in the dl below the
        // display panel.
        await expect(page.getByTestId("envelope-version")).toHaveText(
            String(EXPECTED_ENVELOPE_VERSION),
        );
        await expect(page.getByTestId("component")).toHaveText(
            EXPECTED_COMPONENT,
        );
        await expect(page.getByTestId("workload-id")).toHaveText(
            EXPECTED_WORKLOAD_ID,
        );
        await expect(page.getByTestId("source-generation")).toHaveText(
            `gen-${EXPECTED_SOURCE_GENERATION}`,
        );
        await expect(page.getByTestId("activated-generation")).toHaveText(
            `gen-${EXPECTED_ACTIVATED_GENERATION}`,
        );
        await expect(page.getByTestId("pending")).toHaveText("no");
        await expect(page.getByTestId("audit-count")).toHaveText(
            String(EXPECTED_DESTINATION_AUDIT_EVENT_COUNT),
        );
        await expect(page.getByTestId("reconciliation-count")).toHaveText(
            String(EXPECTED_RECONCILIATION_COUNT),
        );

        // Second assertion surface: the plain-JS `window.__continuity`
        // hook the shim's caller stamps once every field is
        // populated. Catches a hypothetical divergence between the
        // DOM formatting layer and the wasm-bindgen values.
        const hook = await page.evaluate(() => {
            const w = window as unknown as {
                __continuity?: {
                    counterValue: string;
                    activatedGeneration: string;
                    sourceGeneration: string;
                    envelopeVersion: number;
                    workloadId: string;
                    component: string;
                    pending: boolean;
                    destinationAuditEventCount: number;
                    reconciliationCount: number;
                    ready: boolean;
                };
            };
            return w.__continuity ?? null;
        });
        expect(hook).not.toBeNull();
        expect(hook!.ready).toBe(true);
        expect(hook!.counterValue).toBe(EXPECTED_COUNTER_VALUE);
        expect(hook!.workloadId).toBe(EXPECTED_WORKLOAD_ID);
        expect(hook!.activatedGeneration).toBe(
            EXPECTED_ACTIVATED_GENERATION,
        );
        expect(hook!.sourceGeneration).toBe(EXPECTED_SOURCE_GENERATION);
        expect(hook!.envelopeVersion).toBe(EXPECTED_ENVELOPE_VERSION);
        expect(hook!.component).toBe(EXPECTED_COMPONENT);
        expect(hook!.pending).toBe(false);
        expect(hook!.destinationAuditEventCount).toBe(
            EXPECTED_DESTINATION_AUDIT_EVENT_COUNT,
        );
        expect(hook!.reconciliationCount).toBe(
            EXPECTED_RECONCILIATION_COUNT,
        );

        // No page or console errors during the restore path.
        expect(consoleErrors, `unexpected page/console errors: ${
            JSON.stringify(consoleErrors)
        }`).toEqual([]);
    });

    // Ladder step 4: freeze inside the tab and hand the same bytes
    // back to restore(). The shim's bootstrap/increment/freeze
    // exports were added in wasm-continuity a9779f2 + fc30688; the
    // SystemTime-panic-on-wasm32 blocker was fixed in 3a5c606
    // (WorkloadId::new falls back to v4 on wasm32-unknown-unknown).
    test("bootstrap → increment × 5 → freeze → restore roundtrip returns 5", async ({
        page,
    }) => {
        const consoleErrors: string[] = [];
        page.on("pageerror", (err) => consoleErrors.push(String(err)));
        page.on("console", (msg) => {
            if (msg.type() !== "error") return;
            consoleErrors.push(msg.text());
        });

        await page.goto("http://127.0.0.1:5185/");
        await expect(page.locator("html")).toHaveAttribute(
            "data-continuity-ready",
            "",
            { timeout: 30_000 },
        );

        await page.getByTestId("rt-bootstrap").click();
        await expect(page.getByTestId("rt-live-value")).toHaveText("0");
        await expect(page.getByTestId("rt-status")).toHaveText("bootstrapped");

        for (let i = 0; i < 5; i += 1) {
            await page.getByTestId("rt-increment").click();
        }
        await expect(page.getByTestId("rt-live-value")).toHaveText("5");

        await page.getByTestId("rt-freeze").click();
        // Live counter disappears (freeze drains the session).
        await expect(page.getByTestId("rt-live-value")).toHaveText(
            "— (session frozen)",
        );
        // Envelope size is a positive byte count.
        const sizeText = await page.getByTestId("rt-envelope-size").textContent();
        expect(sizeText).toMatch(/^\d+ bytes$/);
        const envelopeBytes = Number(sizeText!.replace(" bytes", ""));
        expect(envelopeBytes).toBeGreaterThan(0);

        await page.getByTestId("rt-restore").click();
        await expect(page.locator("html")).toHaveAttribute(
            "data-continuity-roundtrip-ready",
            "",
            { timeout: 10_000 },
        );
        await expect(page.getByTestId("rt-restored-value")).toHaveText("5");
        // Fresh restore always activates one generation past source.
        await expect(page.getByTestId("rt-restored-generation")).toHaveText(
            "gen-1",
        );

        const hook = await page.evaluate(() => {
            const w = window as unknown as {
                __continuityRoundtrip?: {
                    counterValue: string;
                    activatedGeneration: string;
                    sourceGeneration: string;
                    envelopeBytes: number;
                    ready: boolean;
                };
            };
            return w.__continuityRoundtrip ?? null;
        });
        expect(hook).not.toBeNull();
        expect(hook!.ready).toBe(true);
        expect(hook!.counterValue).toBe("5");
        expect(hook!.sourceGeneration).toBe("0");
        expect(hook!.activatedGeneration).toBe("1");
        expect(hook!.envelopeBytes).toBe(envelopeBytes);

        expect(consoleErrors, `unexpected page/console errors: ${
            JSON.stringify(consoleErrors)
        }`).toEqual([]);
    });
});
