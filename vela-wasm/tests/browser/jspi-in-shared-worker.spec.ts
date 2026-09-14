// PLAN.md §14.1 Gate 1 empirical probe — cross-engine.
//
// The gate the CapsuleTransport landing (bc21aaf) left recorded:
// "WebAssembly.promising / WebAssembly.Suspending are documented as
// available in Chrome 137+ but Dedicated-Worker support is confirmed,
// SharedWorker support is not on all versions." This spec is what
// answers the gate empirically — for Chromium AND for the two other
// engines Playwright ships (Firefox, WebKit) once the project matrix
// is turned on.
//
// The probe (examples/jspi-sw-probe/) spawns a SharedWorker, boots
// the runtime-guest inside it with jspi=true, and calls a suspending
// export end-to-end. This spec navigates to the probe page, reads the
// worker's report, and asserts on the shape of what worked.
//
// Per-engine outcomes (see docs/decisions.md#d-012 cross-engine
// section for the current concrete facts):
//
// - `jspi-in-shared-worker-ok` — every layer worked: capability
//   probe finds `WebAssembly.Suspending` and `WebAssembly.promising`,
//   the runtime-guest boots with `jspi: true`, and the suspending
//   `list-instances` round-trip returns the expected shape. This is
//   the clean-green path we want on every engine.
// - `jspi-unavailable-sync-fallback-ok` — the capability probe sees
//   neither constructor. The sync fallback boot still worked. Not a
//   failure — the plan explicitly documents this fallback — but the
//   §14.1 caveat now applies: the SharedWorker host runs in sync mode.
// - `jspi-blocked-sync-fallback-ok` — both constructors exist but the
//   JSPI boot itself throws (some future browser build could regress
//   here). Sync fallback still shipped a working host.
// - `hard-block-*` — even the sync fallback failed. The plan's
//   escape hatch (service-worker / Continuity capsule host) applies.
//
// The spec asserts the strict shape on the ok paths and records the
// engine's verdict as a test annotation so the log carries the answer
// verbatim.

import { expect, test } from "@playwright/test";

const URL = "http://127.0.0.1:5195/";

test.describe("PLAN §14.1 Gate 1 — JSPI-in-SharedWorker", () => {
    test("probe reports JSPI status inside SharedWorker scope", async ({ page }, testInfo) => {
        const engine = testInfo.project.name;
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
            "data-probe-done",
            "",
            { timeout: 60_000 },
        );
        const raw = await page.getByTestId("result").textContent();
        if (raw === null) throw new Error("probe reported no result");
        const report = JSON.parse(raw) as {
            capability: {
                hasSuspending: boolean;
                hasPromising: boolean;
                jspiAvailable: boolean;
            };
            syncBoot: { ok: boolean; driverJspi?: boolean; error?: string } | null;
            jspiBoot: { ok: boolean; driverJspi?: boolean; error?: string } | null;
            suspendingCallExport: {
                ok: boolean;
                shape?: string;
                items?: number;
                error?: string;
            } | null;
            overall: string;
        };

        // The probe should always answer the capability question at
        // minimum — a probe that can't even report is a hard-block.
        expect(report.capability).toBeDefined();
        expect(report.syncBoot).not.toBeNull();

        // The sync fallback is the plan's "at worst" path — if this
        // breaks, the CapsuleTransport abstraction ships anyway but
        // the SharedWorker host route is closed. Enforce it on every
        // engine (Chromium, Firefox, WebKit).
        expect(report.syncBoot?.ok).toBe(true);

        // Report the verdict + engine as annotations so the test log
        // carries the gate answer verbatim, whether it passes or fails.
        test.info().annotations.push({
            type: "jspi-verdict",
            description: `${engine}: ${report.overall}`,
        });

        if (report.capability.jspiAvailable && report.jspiBoot?.ok) {
            // Clean-green path: constructors exist, jspi boot worked,
            // suspending call round-trip decoded correctly. This is
            // the shape confirmed under Playwright's current bundled
            // Chromium 141, Firefox 153, and WebKit 26.5 as of the
            // D-012 cross-engine landing. Assert the full shape so a
            // regression on any engine is loud.
            expect(report.jspiBoot?.driverJspi).toBe(true);
            expect(report.suspendingCallExport?.ok).toBe(true);
            expect(report.overall).toBe("jspi-in-shared-worker-ok");
        } else if (report.capability.jspiAvailable && !report.jspiBoot?.ok) {
            // Constructors exposed but boot threw — a plausible
            // regression shape on a future engine build (JSPI enabled
            // in main scope, blocked/broken inside SharedWorker
            // globals). Not a failure of THIS gate — the sync
            // fallback shipped a working host — but the plan's §14.1
            // caveat now applies. Accept the report and record why.
            expect(report.overall).toBe("jspi-blocked-sync-fallback-ok");
        } else {
            // JSPI capability absent in SharedWorker scope. The plan
            // documents this fallback explicitly; the SharedWorker
            // host still ships in sync mode.
            expect(report.overall).toBe("jspi-unavailable-sync-fallback-ok");
        }

        expect(errors).toEqual([]);
    });
});
