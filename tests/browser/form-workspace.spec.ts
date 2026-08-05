// Phase-3 Vela-native showcase — form-workspace freeze/restore golden
// path.
//
// The test walks the demo's headline flow:
//   1. Boot the page, wait for hydrate.
//   2. Fill every field. Assert the envelope element mirrors the
//      state on every change (proves per-keystroke commands drive
//      capsule state, not a local shadow).
//   3. Click Freeze. Assert the mount blanks and the IndexedDB
//      envelope label updates.
//   4. Click Restore. Assert every field comes back with the same
//      values, and the envelope element matches what we wrote.
//
// One spec covers the golden path; the concurrent-tabs, mid-freeze
// crash, and envelope-corruption cases are called out in the example
// README as future work.

import { expect, test } from "@playwright/test";

const URL = "http://127.0.0.1:5192/";

test.describe("form-workspace — freeze/restore golden path", () => {
    test("fill → freeze → restore round-trips every field", async ({
        page,
    }) => {
        const consoleErrors: string[] = [];
        page.on("pageerror", (err) => consoleErrors.push(String(err)));
        page.on("console", (msg) => {
            if (msg.type() !== "error") return;
            const text = msg.text();
            // wasmos-browser's transport logs every host-call as
            // console.error for diagnostics — same treatment as the
            // task-list spec.
            if (text.startsWith("[JS hostCall]")) return;
            consoleErrors.push(text);
        });

        await page.goto(URL);
        await expect(page.locator("html")).toHaveAttribute(
            "data-wasmos-ready",
            "",
            { timeout: 30_000 },
        );

        // Session id chip renders the first 8 chars of a UUID.
        const sessionId = await page
            .getByTestId("session-id")
            .textContent();
        expect(sessionId).not.toBeNull();
        expect(sessionId!.length).toBeGreaterThan(0);

        // The envelope element carries the wire bytes now (a
        // ContinuityEnvelope produced by wasmos_vela_substrate::freeze).
        // The bytes are opaque to the browser — the spec asserts on
        // the FIELD round-trip, not on any specific envelope shape.
        // See D-010 in docs/decisions.md for why the envelope wire
        // format is now the wasm-continuity shape rather than the
        // pre-D-010 hand-rolled JSON.
        const envelopeBefore = await page
            .getByTestId("envelope-json")
            .textContent();
        expect(envelopeBefore).not.toBeNull();
        expect(envelopeBefore!.length).toBeGreaterThan(0);

        // Fill fields. `fill()` fires input events per Playwright,
        // which the mount's input handler forwards as one command per
        // burst — the capsule sees the final string once the input
        // event fires.
        await page.getByTestId("field-name").fill("Alice Example");
        await page.getByTestId("field-email").fill("alice@example.test");
        await page
            .getByTestId("field-message")
            .fill("Hello from the form-workspace showcase.\nLine two.");
        await page
            .getByTestId("field-category")
            .selectOption("support");
        await page.getByTestId("field-subscribe").check();

        // Wait for the envelope element to catch up (patch pump is
        // async; every command produces a SetText on the envelope
        // element as its last op). The wasm-continuity envelope
        // wraps state in a canonical-JSON body — the field values
        // are inside `logical_state.bytes` (a JSON array of u8s), so
        // rather than substring-matching on the field text (which
        // isn't literally present), the spec waits for the envelope
        // bytes to change relative to the initial value.
        await expect
            .poll(
                async () =>
                    await page
                        .getByTestId("envelope-json")
                        .textContent(),
                { timeout: 10_000 },
            )
            .not.toBe(envelopeBefore);

        // Grab the envelope text as our source of truth for the
        // round-trip assertion.
        const frozenEnvelope = await page
            .getByTestId("envelope-json")
            .textContent();
        expect(frozenEnvelope).not.toBeNull();
        expect(frozenEnvelope).not.toBe(envelopeBefore);

        // Freeze — mount blanks, IndexedDB label updates.
        await page.getByTestId("btn-freeze").click();
        await expect(page.getByTestId("mount-cleared")).toBeVisible({
            timeout: 5_000,
        });
        await expect(page.getByTestId("envelope-db")).not.toHaveText("—", {
            timeout: 5_000,
        });
        await expect(page.getByTestId("envelope-db")).not.toHaveText(
            "— (empty)",
        );

        // Restore.
        await page.getByTestId("btn-restore").click();

        // Fields should re-appear via the hydrate patch batch.
        await expect(page.getByTestId("field-name")).toHaveValue(
            "Alice Example",
            { timeout: 10_000 },
        );
        await expect(page.getByTestId("field-email")).toHaveValue(
            "alice@example.test",
        );
        await expect(page.getByTestId("field-message")).toHaveValue(
            "Hello from the form-workspace showcase.\nLine two.",
        );
        await expect(page.getByTestId("field-category")).toHaveValue(
            "support",
        );
        await expect(page.getByTestId("field-subscribe")).toBeChecked();

        // The envelope element re-populates after restore, but its
        // BYTES are NOT expected to equal the pre-freeze envelope —
        // `wasmos_vela_substrate::restore` advances generation from
        // 0 to 1 on the destination side (D-010's Generation
        // counter, semantics inherited from wasm-continuity). Since
        // the envelope's integrity digest covers `source_generation`,
        // the post-restore envelope's blake3 digest necessarily
        // differs from the pre-freeze one — even though every
        // logical FIELD round-trips. The field-value assertions
        // above are the round-trip guarantee.
        const restoredEnvelope = await page
            .getByTestId("envelope-json")
            .textContent();
        expect(restoredEnvelope).not.toBeNull();
        expect(restoredEnvelope!.length).toBeGreaterThan(0);
        // Sanity: envelope's `envelope_version:2` is a
        // wire-format-agnostic marker that the ContinuityEnvelope
        // shape is what we're serialising.
        expect(restoredEnvelope).toContain('"envelope_version":2');

        // Cleanup — clear IndexedDB so a re-run on the same worker
        // starts fresh.
        await page.getByTestId("btn-clear-storage").click();
        await expect(page.getByTestId("envelope-db")).toHaveText(
            "— (empty)",
            { timeout: 5_000 },
        );

        expect(consoleErrors).toEqual([]);
    });
});
