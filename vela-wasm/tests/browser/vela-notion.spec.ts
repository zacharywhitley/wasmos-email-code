// tests/browser/vela-notion.spec.ts
//
// End-to-end Playwright spec for the Phase-3 Notion collaborative
// demo — the sixth Phase-3 rewrite per docs/vela-phase-3-notion.md.
// Drives the golden path against the examples/vela-notion Vite dev
// server (port 5320):
//
//   1. Boot as alice (writer, default) → workspace visible, page
//      list rendered, editor idle waiting for a selection.
//   2. Navigate to q3-planning → editor mounts, seed content
//      visible, edit badge = "editable".
//   3. Second browser context, sign in as bob → open the same page
//      → alice's edits reach bob's editor within a paint frame via
//      the shared BroadcastChannel.
//   4. Bob's edits reach alice's editor.
//   5. Both edit concurrently → converge deterministically.
//   6. Presence sidebar shows both alice and bob.
//   7. Alice tries to open runbook-onboarding (admin-only) → editor
//      renders read-only, toolbar hidden, locked-note visible.
//   8. Sign in as carol (admin) → same page is now editable.
//
// Test hooks:
//   - <html data-vela-notion-ready> — the example's main.mjs sets
//     this once boot completes.
//   - data-testid="workspace" on the main grid.
//   - data-testid="page-list" on the sidebar.
//   - data-testid="page-<id>" on each page row.
//   - data-testid="page-role-<id>" on each page row's role tag.
//   - data-testid="page-title" on the current page's title.
//   - data-testid="edit-badge" — "editable" / "read-only" / "no access".
//   - data-testid="version-badge" — vN indicator.
//   - data-testid="presence" — the presence strip.
//   - data-testid="presence-<peerId>" on each presence entry.
//   - data-testid="badge-principal" / "badge-role" on the auth badge.
//   - data-testid="login-alice" / "login-bob" / "login-carol" /
//     "logout" on the auth buttons.
//   - data-testid="locked-note" on the read-only banner.
//   - window.__velaNotion — the runtime handle a spec drives. Surface:
//     `loginAs(userId)`, `logout()`, `setEditorText(text)`,
//     `getEditorText()`, `flushWrite()`, `getPresence()`,
//     `getCurrentPageId()`, `getCurrentDocId()`, `getStore()`.
//
// The spec uses `setEditorText` + `flushWrite` rather than
// simulating real keystrokes — the debouncer + Lexical's DOM diffing
// would make keystroke-driven assertions flaky. The mutation
// pipeline (editor → applyPatch → BroadcastChannel → import →
// subscribe → deserialize) is what we exercise; the low-level
// keystroke handling is A2's concern.
//
// Non-goals in this spec (deferred / covered elsewhere):
//   - Cross-engine (firefox / webkit) execution. Written to be
//     engine-neutral; enabling firefox / webkit is a follow-up per
//     playwright.config.ts's projects matrix. Chromium is the
//     shipping-required run.

import { expect, test } from "@playwright/test";

const FRONTEND = "http://127.0.0.1:5320";

interface NotionHandle {
    loginAs(userId: string): Promise<void>;
    logout(): Promise<void>;
    signInAndOpen(userId: string, pageId: string): Promise<void>;
    setEditorText(text: string): Promise<void>;
    getEditorText(): string | null;
    flushWrite(): Promise<void>;
    getPresence(): Array<{ peerId: string; displayName: string }>;
    getCurrentPageId(): string | null;
    getCurrentDocId(): string | null;
    router: { navigate(p: string): Promise<void> };
}

async function waitForReady(page: import("@playwright/test").Page) {
    await page.waitForFunction(
        () =>
            document.documentElement.hasAttribute("data-vela-notion-ready"),
        null,
        { timeout: 15_000 },
    );
}

test.describe("vela-notion — golden path", () => {
    test("two-tab collaborative editing, presence, policy gate", async ({
        browser,
    }) => {
        // Two pages on the SAME context — BroadcastChannel is scoped
        // per browsing-context-group, so tabs in the same context
        // share it (matches the real "open two tabs at the same
        // origin" story). Isolated contexts don't share BC.
        const ctxA = await browser.newContext();
        const pageA = await ctxA.newPage();
        const pageB = await ctxA.newPage();
        const errsA: string[] = [];
        const errsB: string[] = [];
        pageA.on("pageerror", (e) => errsA.push(String(e)));
        pageB.on("pageerror", (e) => errsB.push(String(e)));

        // -- 1. Boot alice on pageA -----------------------------
        await pageA.goto(FRONTEND);
        await waitForReady(pageA);
        await expect(pageA.getByTestId("badge-principal")).toHaveText("alice");
        await expect(pageA.getByTestId("badge-role")).toHaveText("writer");
        // Page list has all four pages visible for alice (she has
        // read on general-intro + q3-planning + can see admin-only
        // as no-access + notes-carol as no-access).
        await expect(pageA.getByTestId("page-general-intro")).toBeVisible();
        await expect(pageA.getByTestId("page-q3-planning")).toBeVisible();
        await expect(pageA.getByTestId("page-runbook-onboarding"))
            .toBeVisible();
        await expect(pageA.getByTestId("page-role-q3-planning")).toHaveText(
            "edit",
        );
        // Admin-only page renders "no-access" for alice.
        await expect(
            pageA.getByTestId("page-role-runbook-onboarding"),
        ).toHaveText("no-access");

        // -- 2. Open q3-planning on pageA -----------------------
        await pageA.getByTestId("page-q3-planning").click();
        await expect(pageA.getByTestId("edit-badge")).toHaveText("editable");
        // Seed content — the "Q3 Planning Notes" heading is present.
        await expect(pageA.locator("#editor")).toContainText(
            "Q3 Planning Notes",
        );

        // -- 3. Bob boots on pageB, signs in ---------------------
        await pageB.goto(FRONTEND);
        await waitForReady(pageB);
        await pageB.getByTestId("login-bob").click();
        await expect(pageB.getByTestId("badge-principal")).toHaveText("bob");
        // Bob opens the same page. Because the store issues a
        // snapshot-request on first open and pageA's store replies
        // with the current state, pageB's editor picks up the seed
        // content that alice's tab primed.
        await pageB.getByTestId("page-q3-planning").click();
        await expect(pageB.getByTestId("edit-badge")).toHaveText("editable");
        // Wait for the snapshot reply to land before asserting text.
        await pageB.waitForFunction(
            () => {
                const w = window as unknown as { __velaNotion: NotionHandle };
                const txt = w.__velaNotion.getEditorText() ?? "";
                return txt.includes("Q3 Planning Notes");
            },
            null,
            { timeout: 5_000 },
        );

        // -- 4. Alice edits — bob sees the change ---------------
        const uniqA = `hello-from-alice-${Date.now()}`;
        await pageA.evaluate(async (text) => {
            const w = window as unknown as { __velaNotion: NotionHandle };
            await w.__velaNotion.setEditorText(text);
        }, uniqA);
        await pageB.waitForFunction(
            (txt) => {
                const w = window as unknown as { __velaNotion: NotionHandle };
                const cur = w.__velaNotion.getEditorText() ?? "";
                return cur.includes(txt);
            },
            uniqA,
            { timeout: 5_000 },
        );

        // -- 5. Bob edits — alice sees it -----------------------
        const uniqB = `hello-from-bob-${Date.now()}`;
        await pageB.evaluate(async (text) => {
            const w = window as unknown as { __velaNotion: NotionHandle };
            await w.__velaNotion.setEditorText(text);
        }, uniqB);
        await pageA.waitForFunction(
            (txt) => {
                const w = window as unknown as { __velaNotion: NotionHandle };
                const cur = w.__velaNotion.getEditorText() ?? "";
                return cur.includes(txt);
            },
            uniqB,
            { timeout: 5_000 },
        );

        // -- 6. Concurrent writes converge deterministically ------
        // Fire both writes without waiting for the round-trip in
        // between. Loro merges LWW on the state-map key; whichever
        // update is causally later wins, and BOTH tabs land on the
        // same final content.
        const finalA = `final-alice-${Date.now()}`;
        const finalB = `final-bob-${Date.now()}`;
        await Promise.all([
            pageA.evaluate(async (text) => {
                const w = window as unknown as { __velaNotion: NotionHandle };
                await w.__velaNotion.setEditorText(text);
            }, finalA),
            pageB.evaluate(async (text) => {
                const w = window as unknown as { __velaNotion: NotionHandle };
                await w.__velaNotion.setEditorText(text);
            }, finalB),
        ]);
        // Wait for convergence — poll both tabs' editor content
        // until they agree.
        await pageA.waitForFunction(
            async () => {
                const w = window as unknown as { __velaNotion: NotionHandle };
                await w.__velaNotion.flushWrite();
                return w.__velaNotion.getEditorText();
            },
            null,
            { timeout: 5_000 },
        );
        await pageB.waitForFunction(
            async () => {
                const w = window as unknown as { __velaNotion: NotionHandle };
                await w.__velaNotion.flushWrite();
                return w.__velaNotion.getEditorText();
            },
            null,
            { timeout: 5_000 },
        );
        // Give one more paint frame for the last cross-tab bytes.
        await pageA.waitForTimeout(300);
        await pageB.waitForTimeout(300);
        const contentA = await pageA.evaluate(() => {
            const w = window as unknown as { __velaNotion: NotionHandle };
            return w.__velaNotion.getEditorText();
        });
        const contentB = await pageB.evaluate(() => {
            const w = window as unknown as { __velaNotion: NotionHandle };
            return w.__velaNotion.getEditorText();
        });
        // Convergence — both tabs' text equal.
        expect(contentA).toBe(contentB);
        // And the surviving content is one of the two candidates
        // (the last-writer per Loro's causal ordering).
        expect([finalA, finalB]).toContain(contentA);

        // -- 7. Presence — both peers visible in each tab -------
        const presenceA = await pageA.evaluate(() => {
            const w = window as unknown as { __velaNotion: NotionHandle };
            return w.__velaNotion.getPresence();
        });
        const presenceB = await pageB.evaluate(() => {
            const w = window as unknown as { __velaNotion: NotionHandle };
            return w.__velaNotion.getPresence();
        });
        const aHasBob = presenceA.some((p) => p.peerId.startsWith("bob@"));
        const bHasAlice = presenceB.some((p) => p.peerId.startsWith("alice@"));
        expect(aHasBob).toBe(true);
        expect(bHasAlice).toBe(true);

        // -- 8. Admin-only deny path ---------------------------
        // Alice tries to open runbook-onboarding. The page row is
        // marked no-access; policy denies read → the shell renders
        // the read-only-banner variant, no editor mount, no toolbar.
        // Use router.navigate directly since the click handler bails
        // for no-access rows.
        await pageA.evaluate(async () => {
            const w = window as unknown as { __velaNotion: NotionHandle };
            await w.__velaNotion.router.navigate("/page/runbook-onboarding");
            await new Promise((r) => setTimeout(r, 100));
        });
        await expect(pageA.getByTestId("locked-note")).toBeVisible();
        await expect(pageA.getByTestId("edit-badge")).toHaveText("no access");

        // -- 9. Sign in as carol on pageA — same page editable --
        // Use signInAndOpen so the login rebuild AND the navigate
        // both settle atomically before we assert (a bare click ->
        // navigate races the async login handler).
        await pageA.evaluate(async () => {
            const w = window as unknown as { __velaNotion: NotionHandle };
            await w.__velaNotion.signInAndOpen("carol", "runbook-onboarding");
        });
        await expect(pageA.getByTestId("badge-principal")).toHaveText("carol");
        await expect(pageA.getByTestId("edit-badge")).toHaveText("editable");
        await expect(pageA.getByTestId("locked-note")).toBeHidden();

        // -- Errors --
        expect(errsA).toEqual([]);
        expect(errsB).toEqual([]);

        await ctxA.close();
    });
});
