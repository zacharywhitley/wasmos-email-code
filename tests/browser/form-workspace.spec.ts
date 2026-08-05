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

        // Every field starts empty.
        const envelopeBefore = await page
            .getByTestId("envelope-json")
            .textContent();
        expect(envelopeBefore).toContain('"v":1');
        expect(envelopeBefore).toContain('"name":""');
        expect(envelopeBefore).toContain('"subscribe":false');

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
        // element as its last op).
        await expect(page.getByTestId("envelope-json")).toContainText(
            "Alice Example",
        );
        await expect(page.getByTestId("envelope-json")).toContainText(
            "alice@example.test",
        );
        await expect(page.getByTestId("envelope-json")).toContainText(
            "Hello from the form-workspace showcase",
        );
        await expect(page.getByTestId("envelope-json")).toContainText(
            '"category":"support"',
        );
        await expect(page.getByTestId("envelope-json")).toContainText(
            '"subscribe":true',
        );

        // Grab the envelope text as our source of truth for the
        // round-trip assertion.
        const frozenEnvelope = await page
            .getByTestId("envelope-json")
            .textContent();
        expect(frozenEnvelope).not.toBeNull();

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

        // And the envelope element should agree with what we froze.
        const restoredEnvelope = await page
            .getByTestId("envelope-json")
            .textContent();
        expect(restoredEnvelope).toBe(frozenEnvelope);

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
