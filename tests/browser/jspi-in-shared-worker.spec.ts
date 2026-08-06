// PLAN.md §14.1 Gate 1 empirical probe.
//
// The gate the CapsuleTransport landing (bc21aaf) left recorded:
// "WebAssembly.promising / WebAssembly.Suspending are documented as
// available in Chrome 137+ but Dedicated-Worker support is confirmed,
// SharedWorker support is not on all versions." This spec is what
// answers the gate empirically for the Playwright-bundled Chromium.
//
// The probe (examples/jspi-sw-probe/) spawns a SharedWorker, boots
// the runtime-guest inside it with jspi=true, and calls a suspending
// export end-to-end. This spec navigates to the probe page, reads the
// worker's report, and asserts on the shape of what worked.
//
// A green run means "the SharedWorker capsule host planned under §14.1
// can use JSPI just like the in-page transport does today". A red run
// with `syncBoot.ok: true` means "JSPI is blocked here but the sync
// fallback path is functional, so the host still ships (degraded)".
// A red run with both blocked means the plan reverts to a service-
// worker or Continuity-backed capsule host.

import { expect, test } from "@playwright/test";

const URL = "http://127.0.0.1:5195/";

test.describe("PLAN §14.1 Gate 1 — JSPI-in-SharedWorker", () => {
    test("probe reports JSPI status inside SharedWorker scope", async ({ page }) => {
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
        // the SharedWorker host route is closed. Enforce it.
        expect(report.syncBoot?.ok).toBe(true);

        // Report the verdict as annotations so the test log carries
        // the gate answer verbatim, whether it passes or fails.
        test.info().annotations.push({
            type: "jspi-verdict",
            description: report.overall,
        });

        // The clean-green path we want: JSPI works, boot works, mount
        // works. If we're on that path, assert the full shape so a
        // regression in a later Chromium is loud.
        if (report.capability.jspiAvailable) {
            expect(report.jspiBoot?.ok).toBe(true);
            expect(report.jspiBoot?.driverJspi).toBe(true);
            expect(report.suspendingCallExport?.ok).toBe(true);
            expect(report.overall).toBe("jspi-in-shared-worker-ok");
        } else {
            // JSPI capability absent in SharedWorker scope. Not a
            // failure — the fallback still ships — but the plan's
            // §14.1 caveat now applies and the SharedWorker host
            // will be sync-mode.
            expect(report.overall).toBe("jspi-unavailable-sync-fallback-ok");
        }

        expect(errors).toEqual([]);
    });
});
