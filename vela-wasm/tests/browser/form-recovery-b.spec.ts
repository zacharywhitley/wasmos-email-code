// Continuity Path B — runtime-guest lane freeze/restore round-trip.
//
// The dev server on 5194 loads:
//   * wasmcm_runtime_guest.wasm   (from the sibling wit-js-bindgen)
//   * form-recovery.component.wasm (from the sibling wasm-continuity,
//     built by `just build-form-recovery`)
//
// This spec walks the demo's golden path:
//
//   1. `mount`     — boot completes, `data-form-recovery-b-boot` set,
//                    Populate is enabled.
//   2. `populate`  — clicks Populate; the before-panel shows the
//                    fixture values (title / body / priority /
//                    cursor / dirty).
//   3. `freeze`    — clicks Freeze; envelope-size updates to a
//                    positive byte count, Destroy unlocks.
//   4. `destroy`   — clicks Destroy; the guest instance handle is
//                    replaced by "— (destroyed)", Restore unlocks.
//   5. `restore`   — clicks Restore; the page instantiates a FRESH
//                    component instance from the same componentHandle,
//                    calls `hydrate(envelopeBytes)`, reads every field
//                    back through `read-*` exports, mirrors them into
//                    the after-panel, and sets the match badge.
//   6. `verify`    — after-panel values equal the before-panel values,
//                    match badge is `match`, `window.__pathBRoundtrip`
//                    reflects both sides plus `matches: true`.
//
// The intent is field-level round-trip through a runtime-guest lane.
// A tighter spec (asserting a specific envelope byte count, or a
// specific workload_id UUID) would over-couple to internals — those
// live on the native side in
// `wasm-continuity-example-form-recovery`'s own tests.

import { expect, test } from "@playwright/test";

const URL = "http://127.0.0.1:5194/";

// Mirror of the FIXTURE table in examples/form-recovery-b/src/main.mjs.
// Kept as a local const rather than imported so a divergence between
// what the page populates and what this spec asserts is a visible
// diff in the same PR.
const FIXTURE = {
    title: "Path B round-trip",
    body:
        "Continuity via wasm-cm runtime-guest.\n" +
        "This body survives freeze → destroy → hydrate.",
    priority: "high",
    cursor: 40,
};

test.describe("form-recovery-b — Path B runtime-guest round-trip", () => {
    test("populate → freeze → destroy → restore round-trips every field", async ({
        page,
    }) => {
        const consoleErrors: string[] = [];
        page.on("pageerror", (err) => consoleErrors.push(String(err)));
        page.on("console", (msg) => {
            if (msg.type() !== "error") return;
            const text = msg.text();
            // wasmos-browser's transport logs every host-call as
            // console.error for diagnostics — same allow-list as the
            // task-list / form-workspace specs.
            if (text.startsWith("[JS hostCall]")) return;
            consoleErrors.push(text);
        });

        await page.goto(URL);

        // 1. mount — wait for the boot root-attribute (runtime-guest
        // instantiated, component parsed, first instance handle
        // registered). Generous timeout because the very first wasm
        // compile on a fresh worker is expensive.
        await expect(page.locator("html")).toHaveAttribute(
            "data-form-recovery-b-boot",
            "",
            { timeout: 30_000 },
        );
        await expect(page.getByTestId("status")).toHaveAttribute(
            "data-kind",
            "ok",
        );
        await expect(page.getByTestId("btn-populate")).toBeEnabled();
        await expect(page.getByTestId("instance-handle")).not.toHaveText(
            "—",
        );

        // 2. populate — click Populate, verify the before-panel.
        await page.getByTestId("btn-populate").click();
        await expect(page.getByTestId("before-title")).toHaveText(
            FIXTURE.title,
        );
        await expect(page.getByTestId("before-body")).toHaveText(
            FIXTURE.body,
        );
        await expect(page.getByTestId("before-priority")).toHaveText(
            FIXTURE.priority,
        );
        await expect(page.getByTestId("before-cursor")).toHaveText(
            String(FIXTURE.cursor),
        );
        // set-title / set-body / set-priority all flip dirty via the
        // #[continuity_mutation] auto-flip; set-cursor opts out. Net:
        // the form should be dirty after populate.
        await expect(page.getByTestId("before-dirty")).toHaveText("yes");

        // 3. freeze — envelope size becomes a positive byte count.
        await page.getByTestId("btn-freeze").click();
        const sizeText = await page
            .getByTestId("envelope-size")
            .textContent();
        expect(sizeText).toMatch(/^\d+ B$/);
        const envelopeBytes = Number(sizeText!.replace(" B", ""));
        expect(envelopeBytes).toBeGreaterThan(0);
        await expect(page.getByTestId("btn-destroy")).toBeEnabled();

        // 4. destroy — instance handle reads "— (destroyed)", Restore
        // unlocks.
        await page.getByTestId("btn-destroy").click();
        await expect(page.getByTestId("instance-handle")).toHaveText(
            "— (destroyed)",
        );
        await expect(page.getByTestId("btn-restore")).toBeEnabled();
        // Populate + Freeze re-lock — the round-trip is a linear
        // flow, no re-entering earlier steps.
        await expect(page.getByTestId("btn-populate")).toBeDisabled();
        await expect(page.getByTestId("btn-freeze")).toBeDisabled();

        // 5. restore — page stands up a fresh instance and hydrates
        // it from the frozen bytes. `data-form-recovery-b-ready` is
        // set once the after-panel finishes rendering.
        await page.getByTestId("btn-restore").click();
        await expect(page.locator("html")).toHaveAttribute(
            "data-form-recovery-b-ready",
            "",
            { timeout: 10_000 },
        );

        // Fresh instance handle appears (numeric #N) — proves the
        // component was re-instantiated rather than reused.
        const instanceAfter = await page
            .getByTestId("instance-handle")
            .textContent();
        expect(instanceAfter).toMatch(/^#\d+$/);

        // 6. verify — every after-panel field equals its before
        // counterpart, and the match badge flips to `match`.
        await expect(page.getByTestId("after-title")).toHaveText(
            FIXTURE.title,
        );
        await expect(page.getByTestId("after-body")).toHaveText(
            FIXTURE.body,
        );
        await expect(page.getByTestId("after-priority")).toHaveText(
            FIXTURE.priority,
        );
        await expect(page.getByTestId("after-cursor")).toHaveText(
            String(FIXTURE.cursor),
        );
        // Hydrate restores the frozen bit — mutations were applied
        // pre-freeze, so the frozen envelope carries `dirty = true`
        // and the after-panel reflects it.
        await expect(page.getByTestId("after-dirty")).toHaveText("yes");
        await expect(page.getByTestId("match-badge")).toHaveAttribute(
            "data-state",
            "match",
        );
        await expect(page.getByTestId("match-badge")).toHaveText("match");
        await expect(page.getByTestId("status")).toHaveAttribute(
            "data-kind",
            "ok",
        );

        // Second assertion surface: the plain-JS
        // `window.__pathBRoundtrip` hook. Catches a hypothetical
        // divergence between the display layer and the guest-observed
        // values.
        const hook = await page.evaluate(() => {
            const w = window as unknown as {
                __pathBRoundtrip?: {
                    before: {
                        title: string;
                        body: string;
                        priority: string;
                        cursor: number;
                        dirty: boolean;
                    };
                    after: {
                        title: string;
                        body: string;
                        priority: string;
                        cursor: number;
                        dirty: boolean;
                    };
                    envelopeBytes: number;
                    matches: boolean;
                    ready: boolean;
                };
            };
            return w.__pathBRoundtrip ?? null;
        });
        expect(hook).not.toBeNull();
        expect(hook!.ready).toBe(true);
        expect(hook!.matches).toBe(true);
        expect(hook!.envelopeBytes).toBe(envelopeBytes);

        // Field-level equality on the hook's data — belt-and-braces
        // against a display-only regression.
        expect(hook!.before.title).toBe(FIXTURE.title);
        expect(hook!.before.body).toBe(FIXTURE.body);
        expect(hook!.before.priority).toBe(FIXTURE.priority);
        expect(hook!.before.cursor).toBe(FIXTURE.cursor);
        expect(hook!.before.dirty).toBe(true);

        expect(hook!.after.title).toBe(hook!.before.title);
        expect(hook!.after.body).toBe(hook!.before.body);
        expect(hook!.after.priority).toBe(hook!.before.priority);
        expect(hook!.after.cursor).toBe(hook!.before.cursor);
        expect(hook!.after.dirty).toBe(hook!.before.dirty);

        expect(
            consoleErrors,
            `unexpected page/console errors: ${JSON.stringify(consoleErrors)}`,
        ).toEqual([]);
    });
});
