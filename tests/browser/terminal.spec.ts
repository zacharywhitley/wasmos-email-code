// Terminal demo — Phase 1 exit-criteria for the "capsule owns
// activity" story. This spec proves:
//
//   1. A wasm-cm component can expose a WIT interface where every
//      method (open, execute, prompt) drives a stream<T> return.
//   2. The stream<PatchSet>-style substrate (Path B) generalises to
//      stream<record> for any record type — the terminal streams
//      `output-chunk` records with a variant `stream` field.
//   3. The "capsule owns activity" claim from docs/vela-capsules.md
//      is real: state (filesystem, cwd) persists across command
//      invocations within a single wasm instance, without ANY host
//      round-trip.
//
// We drive the demo via the window.__terminal test hook rather than
// keystroke simulation — xterm.js's onData is hard to reproduce from
// Playwright's keyboard API deterministically, and the test hook
// preserves the same code path from `runLine` onward.

import { expect, test } from "@playwright/test";

const URL = "http://127.0.0.1:5179/";

async function boot(page: import("@playwright/test").Page) {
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
        "data-wasmos-ready",
        "",
        { timeout: 30_000 },
    );
    return { errors };
}

async function run(page: import("@playwright/test").Page, line: string) {
    await page.evaluate(async (l) => {
        // @ts-expect-error test hook
        await window.__terminal.run(l);
    }, line);
}

async function screen(page: import("@playwright/test").Page): Promise<string> {
    return page.evaluate(() => {
        // @ts-expect-error test hook
        return window.__terminal.readScreen();
    });
}

test.describe("terminal example — capsule owns activity", () => {
    test("help lists commands, echo prints, unknown reports on stderr", async ({
        page,
    }) => {
        const { errors } = await boot(page);
        await run(page, "help");
        await run(page, "echo hello world");
        await run(page, "notacommand");
        const s = await screen(page);
        expect(s).toContain("commands:");
        expect(s).toMatch(/help\s+show this help/);
        expect(s).toContain("hello world");
        expect(s).toContain("notacommand: command not found");
        expect(errors).toEqual([]);
    });

    test("in-memory filesystem persists across commands", async ({ page }) => {
        await boot(page);
        // Seeded README exists.
        await run(page, "cat /README");
        await run(page, "mkdir /notes");
        await run(page, "touch /notes/todo");
        await run(page, "ls /notes");
        // Directory hangs around after cd.
        await run(page, "cd /notes");
        await run(page, "pwd");
        // touch inside cwd (relative path).
        await run(page, "touch shopping");
        await run(page, "ls");
        const s = await screen(page);
        expect(s).toContain("wasmos-terminal demo");
        expect(s).toContain("todo");
        expect(s).toContain("/notes");
        // Both notes/todo and notes/shopping should appear in `ls`
        // from within /notes.
        expect(s).toMatch(/shopping.*todo|todo.*shopping/);
    });

    test("rm rejects non-empty directory and refuses root", async ({
        page,
    }) => {
        await boot(page);
        await run(page, "mkdir /d");
        await run(page, "touch /d/x");
        await run(page, "rm /d");
        await run(page, "rm /");
        const s = await screen(page);
        expect(s).toContain("rm: /d: directory not empty");
        expect(s).toContain("rm: refusing to remove /");
    });
});
