// Phase 1 exit-criteria golden path.
//
// Spec §20 (from PLAN.md §8): the counter example must demonstrate a
// wasm component owning state, an Elena-shaped element rendering it,
// a native button dispatching a typed command, and only the affected
// text node changing. This spec covers the mount → click → SetText
// path; the "only the affected text node changed" invariant is
// checked by asserting the surrounding label + attributes are
// untouched.

import { expect, test } from "@playwright/test";

test.describe("counter example — golden path", () => {
    test("mounts, increments, snapshot version bumps, SetText applied", async ({
        page,
    }) => {
        const consoleErrors: string[] = [];
        page.on("pageerror", (err) => consoleErrors.push(String(err)));
        page.on("console", (msg) => {
            if (msg.type() !== "error") return;
            const text = msg.text();
            // @tegmentum/wasmos-browser's transport-impl logs every
            // host-call to console.error for diagnostics; filter it
            // out so this assertion only catches real page errors.
            if (text.startsWith("[JS hostCall]")) return;
            consoleErrors.push(text);
        });

        await page.goto("http://127.0.0.1:5178/");

        // Boot completes when main.mjs stamps this attribute. Time out
        // generously — first load compiles both wasm modules.
        await expect(page.locator("html")).toHaveAttribute(
            "data-wasmos-ready",
            "",
            { timeout: 30_000 },
        );

        // Initial snapshot rendered by DomPatcher.mount(): the guest
        // seeds `initial=0` (see main.mjs) and builds counter:root →
        // counter:label + counter:display, with the display text
        // holding "0".
        const display = page.getByTestId("counter-root").locator(
            '[data-wasmos-node="counter:display"]',
        );
        await expect(display).toHaveText("0");

        // Sibling label. Its text must NOT change during increments —
        // the guest emits SetText for `counter:display:text` only.
        const label = page.getByTestId("counter-root").locator(
            '[data-wasmos-node="counter:label"]',
        );
        await expect(label).toHaveText("Count: ");

        const versionCell = page.getByTestId("version");
        await expect(versionCell).toHaveText("0");

        // Grab the underlying Text node's identity before the click,
        // then verify it survives the patch — SetText mutates
        // `nodeValue` in place; a naïve "rebuild" strategy would
        // create a new node and fail this check.
        const displayNodeIdentityBefore = await page.evaluate(() => {
            const el = document.querySelector(
                '[data-wasmos-node="counter:display"]',
            );
            const child = el?.firstChild;
            if (!child) return null;
            // Persist to a global so we can compare identity in the
            // next evaluate call. Text nodes aren't serialisable across
            // the CDP bridge.
            // eslint-disable-next-line @typescript-eslint/no-explicit-any
            (window as any).__displayTextNode = child;
            return child.nodeValue;
        });
        expect(displayNodeIdentityBefore).toBe("0");

        // Click Increment. The dispatch handler:
        //   session.command('increment', by=1) → session.snapshot() →
        //   patcher.applyPatch({ set-text counter:display:text }).
        await page.getByTestId("btn-increment").click();

        await expect(display).toHaveText("1");
        await expect(versionCell).toHaveText("1");
        await expect(page.getByTestId("last-command")).toContainText(
            "+1 → 1 (cmd=",
        );

        // Guest's authoritative version bumped exactly once and the
        // in-page `__wasmos` hook agrees with the DOM.
        const reportedVersion = await page.evaluate(() =>
            String(
                (
                    (
                        window as unknown as {
                            __wasmos: { getVersion: () => bigint };
                        }
                    ).__wasmos.getVersion()
                ),
            ),
        );
        expect(reportedVersion).toBe("1");

        // Text node identity preserved — SetText is a nodeValue write,
        // not a replaceChild. This is what "only the affected text
        // node changed" means at the DOM level.
        const sameNode = await page.evaluate(() => {
            const el = document.querySelector(
                '[data-wasmos-node="counter:display"]',
            );
            // eslint-disable-next-line @typescript-eslint/no-explicit-any
            return el?.firstChild === (window as any).__displayTextNode;
        });
        expect(sameNode).toBe(true);

        // Label attributes untouched.
        await expect(label).toHaveText("Count: ");
        await expect(label).toHaveAttribute("class", "wasmos-counter__label");

        // Second increment — the version-gap check inside DomPatcher
        // uses `queuedVersion`, which is the previous `toVersion`;
        // this call would fail with `version-gap` if `flush()` was
        // omitted between clicks. Regression guard.
        await page.getByTestId("btn-increment").click();
        await expect(display).toHaveText("2");
        await expect(versionCell).toHaveText("2");

        // No console errors during the run.
        expect(consoleErrors).toEqual([]);
    });

    test("handle.shutdown() drives runtime-guest teardown; subsequent mountView throws", async ({
        page,
    }) => {
        // Boot the page normally so the SDK caches at least one
        // LiveInstance (the counter). Shutdown must then drive
        // wasmcm_shutdown on the underlying boot bundle, poison the
        // driver, and reject any follow-up `mountView` with the
        // documented "after shutdown" WasmOSError.
        await page.goto("http://127.0.0.1:5178/");
        await expect(page.locator("html")).toHaveAttribute(
            "data-wasmos-ready",
            "",
            { timeout: 30_000 },
        );

        // Force one interaction so the LiveInstance's driver is
        // definitely warm — the shutdown pass then has real state on
        // the guest side to release.
        const display = page.getByTestId("counter-root").locator(
            '[data-wasmos-node="counter:display"]',
        );
        await page.getByTestId("btn-increment").click();
        await expect(display).toHaveText("1");

        // Drive the shutdown via the exposed handle. Idempotent —
        // call it twice to also assert the JS-side flag guard.
        const shutdownResult = await page.evaluate(async () => {
            const w = window as unknown as {
                __wasmos: {
                    handle: { shutdown: () => Promise<void> };
                };
            };
            await w.__wasmos.handle.shutdown();
            await w.__wasmos.handle.shutdown(); // no-op second call
            return "ok";
        });
        expect(shutdownResult).toBe("ok");

        // Post-shutdown, `mountView` MUST throw. The SDK's
        // `ensureAlive` gate raises a WasmOSError containing
        // "after shutdown" for exactly this contract. We drive it in
        // page-land so the SDK sees the same handle instance the app
        // shut down.
        const mountError = await page.evaluate(async () => {
            const w = window as unknown as {
                __wasmos: {
                    handle: {
                        mountView: (req: unknown) => Promise<unknown>;
                    };
                };
            };
            try {
                await w.__wasmos.handle.mountView({
                    component: "counter",
                    projection: "counter",
                    parameters: [{ name: "initial", value: "0" }],
                    continuation: undefined,
                });
                return { threw: false };
            } catch (err) {
                const message =
                    err && (err as { message?: string }).message
                        ? (err as { message: string }).message
                        : String(err);
                return { threw: true, message };
            }
        });
        expect(mountError.threw).toBe(true);
        expect(mountError.message).toMatch(/after shutdown/i);
    });

    test("decrement + reset commands round-trip", async ({ page }) => {
        await page.goto("http://127.0.0.1:5178/");
        await expect(page.locator("html")).toHaveAttribute(
            "data-wasmos-ready",
            "",
            { timeout: 30_000 },
        );

        const display = page.getByTestId("counter-root").locator(
            '[data-wasmos-node="counter:display"]',
        );
        const versionCell = page.getByTestId("version");

        await expect(display).toHaveText("0");

        await page.getByTestId("btn-increment").click();
        await expect(display).toHaveText("1");

        await page.getByTestId("btn-increment").click();
        await expect(display).toHaveText("2");

        await page.getByTestId("btn-decrement").click();
        await expect(display).toHaveText("1");

        await page.getByTestId("btn-reset").click();
        await expect(display).toHaveText("0");

        // Version reflects four commands.
        await expect(versionCell).toHaveText("4");
    });
});
