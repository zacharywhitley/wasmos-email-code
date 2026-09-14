// Elena mixin — D-005 reconnect path exit-criteria.
//
// Proves the fix for the three phase1-followup TODOs in
// packages/elena/src/mixin.ts (session-drop / detach-hook / reattach
// path): remove the mixin-driven element from the DOM, re-insert it
// within the retain-after-detach window, and observe that
// `mountViewIdempotent` returned the SAME wire-level viewId and the
// capsule instance count did NOT grow. If the mixin had kept its
// pre-fix behaviour (mountView + no detach) the second mount would
// have produced a fresh viewId and bumped the capsule instance count.

import { expect, test } from "@playwright/test";

const URL = "http://127.0.0.1:5189/";

test.describe("counter-elena — mixin reconnect (D-005)", () => {
    test("disconnect + reconnect within retain window reuses the session", async ({
        page,
    }) => {
        const errors: string[] = [];
        page.on("pageerror", (err) => errors.push(String(err)));
        page.on("console", (msg) => {
            if (msg.type() !== "error") return;
            const text = msg.text();
            // wasmos-browser's transport logs each host-call as an
            // error for diagnostics — filter it out so this
            // assertion only catches real page errors.
            if (text.startsWith("[JS hostCall]")) return;
            errors.push(text);
        });

        await page.goto(URL);
        await expect(page.locator("html")).toHaveAttribute(
            "data-wasmos-ready",
            "",
            { timeout: 30_000 },
        );

        // First mount happens via the <counter-mixin> baked into
        // index.html. The mixin's connectedCallback fires
        // mountViewIdempotent as soon as the shared() handle
        // resolves; wait for the wasmos-connected attribute the
        // mixin sets on success.
        const mixinInstance = page.locator("counter-mixin");
        await expect(mixinInstance).toHaveAttribute("wasmos-connected", "", {
            timeout: 15_000,
        });

        // The counter guest's initial snapshot renders "0" into
        // counter:display. Confirms the DomPatcher.mount actually
        // ran, not just that the attribute was flipped.
        const display = mixinInstance.locator(
            '[data-wasmos-node="counter:display"]',
        );
        await expect(display).toHaveText("0");

        // Snapshot the first mount's viewId + calls counter + the
        // capsule-side instance count for the counter component.
        const before = await page.evaluate(async () => {
            const t = (window as unknown as {
                __mixinTest: {
                    mountLog: { calls: number; viewIds: string[] };
                    listInstances: () => Promise<string[]>;
                };
            }).__mixinTest;
            return {
                calls: t.mountLog.calls,
                viewIds: [...t.mountLog.viewIds],
                instances: await t.listInstances(),
            };
        });
        expect(before.calls).toBe(1);
        expect(before.viewIds).toHaveLength(1);
        // Exactly one instance for the mixin's key — the mixin is
        // the only user of the shared handle on this page.
        expect(before.instances).toHaveLength(1);

        // Remove the element from the DOM and immediately re-insert.
        // The mixin's disconnectedCallback runs synchronously with
        // remove(); the new element's connectedCallback runs
        // synchronously with appendChild. This is well inside the
        // 30s retain-after-detach window, so mountViewIdempotent
        // should short-circuit to the cached session.
        await page.evaluate(() => {
            const t = (window as unknown as {
                __mixinTest: { remount: () => void };
            }).__mixinTest;
            t.remount();
        });

        // Second mount attaches — wait for the wasmos-connected
        // attribute on the freshly-appended element.
        const remounted = page.locator("counter-mixin");
        await expect(remounted).toHaveAttribute("wasmos-connected", "", {
            timeout: 15_000,
        });
        await expect(
            remounted.locator('[data-wasmos-node="counter:display"]'),
        ).toHaveText("0");

        const after = await page.evaluate(async () => {
            const t = (window as unknown as {
                __mixinTest: {
                    mountLog: { calls: number; viewIds: string[] };
                    listInstances: () => Promise<string[]>;
                };
            }).__mixinTest;
            return {
                calls: t.mountLog.calls,
                viewIds: [...t.mountLog.viewIds],
                instances: await t.listInstances(),
            };
        });
        // mountViewIdempotent WAS called a second time (the mixin
        // has to re-enter the SDK to pick up its refcount slot) —
        // but both calls got back the SAME wire-level viewId, and
        // the capsule instance count did NOT grow. That's D-005 in
        // action: the SDK cache canceled the pending sweep and
        // handed back the cached session.
        expect(after.calls).toBe(2);
        expect(after.viewIds).toHaveLength(2);
        expect(new Set(after.viewIds).size).toBe(1);
        expect(after.instances).toEqual(before.instances);

        expect(errors).toEqual([]);
    });
});
