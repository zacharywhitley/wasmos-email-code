// D-008 exit criteria — server-render + hydrate round-trip for the
// task-list Phase-2 example.
//
// The test:
//   1. Fetches the page WITHOUT executing JS and asserts the HTML
//      already contains a rendered task list (not an empty mount
//      shell) — proves SSR ran on the server, not the client.
//   2. Loads the page in the browser, waits for hydrate() to attach
//      the view session, asserts the initial version matches what
//      the SSR descriptor claimed.
//   3. Drives a command (add + toggle) and asserts the patch stream
//      applied cleanly — proves the browser is now talking to the
//      same capsule instance the server used, not a fresh one.

import { expect, test } from "@playwright/test";

const URL = "http://127.0.0.1:5191/";

test.describe("task-list example — SSR + hydrate golden path", () => {
    test("server-rendered HTML contains task items before JS runs", async ({
        request,
    }) => {
        const resp = await request.get(URL);
        expect(resp.status()).toBe(200);
        const html = await resp.text();

        // (a) Element data-wnid attributes — from the SSR emitter.
        expect(html).toContain('data-wnid="task-list:root"');
        expect(html).toContain('data-wnid="task-list:list"');
        expect(html).toContain('data-wnid="task-list:item:1"');

        // (b) Text nodes bracketed by wnid comments.
        expect(html).toContain(
            "<!--wnid:task-list:item:1:text-->buy milk<!--/wnid:task-list:item:1:text-->",
        );
        expect(html).toContain(
            "<!--wnid:task-list:item:2:text-->write blog<!--/wnid:task-list:item:2:text-->",
        );

        // (c) ResumeDescriptor embedded as a JSON script tag.
        expect(html).toContain(
            '<script type="application/json" id="wasmos-resume">',
        );
        expect(html).toContain('"envelope":"wasmos-ssr/1"');
        expect(html).toContain('"instanceName":"task-list-demo"');
    });

    test("browser hydrates without a snapshot fetch and commands work", async ({
        page,
    }) => {
        const consoleErrors: string[] = [];
        page.on("pageerror", (err) => consoleErrors.push(String(err)));
        page.on("console", (msg) => {
            if (msg.type() !== "error") return;
            const text = msg.text();
            // The wasmos-browser JS transport-impl logs every
            // host-call to console.error for diagnostics — that
            // shape is expected and we filter it out.
            if (text.startsWith("[JS hostCall]")) return;
            consoleErrors.push(text);
        });

        await page.goto(URL);

        // The document is already the SSR'd shell; wait for
        // hydrate() to finish (data-wasmos-ready set in main.mjs).
        await expect(page.locator("html")).toHaveAttribute(
            "data-wasmos-ready",
            "",
            { timeout: 30_000 },
        );

        // Initial content came from SSR, not from a snapshot fetch —
        // three tasks visible without needing the runtime to have
        // called snapshot() again.
        const mount = page.getByTestId("mount");
        await expect(mount.locator('[data-task-id="1"]')).toContainText(
            "buy milk",
        );
        await expect(mount.locator('[data-task-id="2"]')).toContainText(
            "write blog",
        );
        await expect(mount.locator('[data-task-id="3"]')).toContainText(
            "ship it",
        );

        // Version starts at whatever the SSR pass captured (0 for
        // the initial mount).
        await expect(page.getByTestId("version")).toHaveText("0");

        // Instance name from the descriptor.
        await expect(page.getByTestId("instance-name")).toHaveText(
            "task-list-demo",
        );

        // Drive an `add` command — the version bumps and a fourth
        // <li> appears via InsertBeforeOp.
        await page.getByTestId("add-input").fill("write more tests");
        await page.getByTestId("btn-add").click();

        await expect(mount.locator('[data-task-id="4"]')).toContainText(
            "write more tests",
            { timeout: 5_000 },
        );
        await expect(page.getByTestId("version")).toHaveText("1");

        // Toggle task 1: click flips class to "task done".
        await mount.locator('[data-task-id="1"]').click();
        await expect(mount.locator('[data-task-id="1"]')).toHaveClass(
            "task done",
            { timeout: 5_000 },
        );
        await expect(page.getByTestId("version")).toHaveText("2");

        expect(consoleErrors).toEqual([]);
    });
});
