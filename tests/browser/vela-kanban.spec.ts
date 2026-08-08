// tests/browser/vela-kanban.spec.ts
//
// End-to-end Playwright spec for the Phase-3 kanban demo — the
// second Phase-3 rewrite per docs/vela-phase-3-kanban.md. Drives the
// golden path against the examples/vela-kanban Vite dev server (port
// 5314):
//
//   1. Mount as alice (member, boot default) → four columns, ~12
//      cards.
//   2. Move card-001 from backlog → in-progress → dataset write
//      commits → DOM reflects the move.
//   3. Attempt to move card-002 from backlog → in-review → policy
//      denies → card stays in backlog → toast fires with the exact
//      admin-permission string.
//   4. Sign in as carol (admin) → same in-review drop succeeds.
//   5. Open a second page context → verify a fresh drop in page1
//      mirrors to page2 via BroadcastChannel.
//
// Test hooks:
//   - <html data-vela-kanban-ready> — the example's main.mjs sets
//     this once boot completes.
//   - data-testid="board" on the panels container.
//   - data-testid="column-<id>" on each mounted column.
//   - data-testid="card-<id>" on each mounted card.
//   - data-testid="badge-principal" / "badge-role" on the auth badge.
//   - data-testid="login-alice" / "login-bob" / "login-carol" /
//     "logout" on the auth buttons.
//   - data-testid="toast" on the toast element.
//   - window.__velaKanban — the runtime handle a spec can drive
//     without simulating DOM drag events: `handleDrop({cardId,
//     targetColumnId})`, `getCardById`, `getAllCards`, `authRuntime`,
//     `principalFor`, `evaluateCardMove`.
//
// The spec deliberately uses `handleDrop` rather than dispatching
// HTML5 drag events — the drag surface itself is exercised in the
// demo README's manual walkthrough; the spec's job is to verify the
// mutation pipeline (write → delta → re-render), the policy gate,
// and the cross-tab fan-out. All three are drive-independent of the
// drag mechanic.
//
// Non-goals in this spec (deferred / covered elsewhere):
//   - Cross-engine (firefox / webkit) execution. Written to be
//     engine-neutral; enabling firefox / webkit is a follow-up per
//     playwright.config.ts's projects matrix. Chromium is the
//     shipping-required run.

import { expect, test } from "@playwright/test";

const FRONTEND = "http://127.0.0.1:5314";

test.describe("vela-kanban — golden path", () => {
    test("drag-drop persists, in-review is admin-only with toast, cross-tab sync via BroadcastChannel", async ({
        browser,
    }) => {
        const context = await browser.newContext();
        const page = await context.newPage();
        const pageErrors: string[] = [];
        page.on("pageerror", (err) => pageErrors.push(String(err)));

        // ── 1. Boot as alice (member) ────────────────────────────
        await page.goto(FRONTEND);
        await page.waitForFunction(
            () =>
                document.documentElement.hasAttribute(
                    "data-vela-kanban-ready",
                ),
            null,
            { timeout: 15_000 },
        );

        const board = page.locator('[data-testid="board"]');
        await expect(board).toBeVisible();

        // Four columns.
        const columns = board.locator(".kanban-column");
        await expect(columns).toHaveCount(4);

        // Card-001 should be present in backlog on boot (seed order).
        const card001 = page.locator('[data-testid="card-card-001"]');
        await expect(card001).toBeVisible();

        // Badge reflects alice / member.
        await expect(page.getByTestId("badge-principal")).toHaveText("alice");
        await expect(page.getByTestId("badge-role")).toHaveText("member");

        // ── 2. Drop card-001 into in-progress ────────────────────
        const moveResult = await page.evaluate(async () => {
            const w = window as unknown as {
                __velaKanban: {
                    getCardById(id: string): { column_id: string } | undefined;
                    handleDrop(spec: { cardId: string; targetColumnId: string }): Promise<void>;
                };
            };
            const before = w.__velaKanban.getCardById("card-001")?.column_id;
            await w.__velaKanban.handleDrop({
                cardId: "card-001",
                targetColumnId: "in-progress",
            });
            // Wait a microtask so the subscribe delta re-renders.
            await new Promise((r) => setTimeout(r, 50));
            const after = w.__velaKanban.getCardById("card-001")?.column_id;
            return { before, after };
        });
        expect(moveResult.before).toBe("backlog");
        expect(moveResult.after).toBe("in-progress");

        // DOM sanity: card-001 lives under column-in-progress.
        const inProgress = page.locator('[data-testid="column-in-progress"]');
        await expect(
            inProgress.locator('[data-testid="card-card-001"]'),
        ).toBeVisible();

        // ── 3. As alice (member), in-review drop denied ──────────
        const denyResult = await page.evaluate(async () => {
            const w = window as unknown as {
                __velaKanban: {
                    getCardById(id: string): { column_id: string } | undefined;
                    handleDrop(spec: { cardId: string; targetColumnId: string }): Promise<void>;
                };
            };
            const before = w.__velaKanban.getCardById("card-002")?.column_id;
            await w.__velaKanban.handleDrop({
                cardId: "card-002",
                targetColumnId: "in-review",
            });
            await new Promise((r) => setTimeout(r, 50));
            const after = w.__velaKanban.getCardById("card-002")?.column_id;
            return { before, after };
        });
        expect(denyResult.before).toBe("backlog");
        expect(denyResult.after).toBe("backlog"); // policy denied, card stayed put.

        const toast = page.getByTestId("toast");
        await expect(toast).toHaveText(
            /You need admin permission to move cards into In Review/,
        );

        // ── 4. Sign in as carol (admin), same drop succeeds ──────
        await page.getByTestId("login-carol").click();
        await expect(page.getByTestId("badge-principal")).toHaveText("carol");
        await expect(page.getByTestId("badge-role")).toHaveText("admin");

        const adminMove = await page.evaluate(async () => {
            const w = window as unknown as {
                __velaKanban: {
                    getCardById(id: string): { column_id: string } | undefined;
                    handleDrop(spec: { cardId: string; targetColumnId: string }): Promise<void>;
                };
            };
            await w.__velaKanban.handleDrop({
                cardId: "card-002",
                targetColumnId: "in-review",
            });
            await new Promise((r) => setTimeout(r, 50));
            return {
                after: w.__velaKanban.getCardById("card-002")?.column_id,
            };
        });
        expect(adminMove.after).toBe("in-review");

        const inReview = page.locator('[data-testid="column-in-review"]');
        await expect(
            inReview.locator('[data-testid="card-card-002"]'),
        ).toBeVisible();

        // ── 5. Cross-tab sync via BroadcastChannel ───────────────
        // Boot a fresh page in the same context — same browsing
        // context → same BroadcastChannel visibility. page2 seeds
        // from the same JSON files (so card-003 starts in backlog
        // there); a mutation issued in page1 should mirror.
        const page2 = await context.newPage();
        await page2.goto(FRONTEND);
        await page2.waitForFunction(
            () =>
                document.documentElement.hasAttribute(
                    "data-vela-kanban-ready",
                ),
            null,
            { timeout: 15_000 },
        );
        await page2.locator('[data-testid="card-card-003"]').waitFor();

        const beforeInPage2 = await page2.evaluate(() => {
            const w = window as unknown as {
                __velaKanban: {
                    getCardById(id: string): { column_id: string } | undefined;
                };
            };
            return w.__velaKanban.getCardById("card-003")?.column_id;
        });
        expect(beforeInPage2).toBe("backlog");

        // Issue the drop in page1 (carol is still signed in there).
        await page.evaluate(async () => {
            const w = window as unknown as {
                __velaKanban: {
                    handleDrop(spec: { cardId: string; targetColumnId: string }): Promise<void>;
                };
            };
            await w.__velaKanban.handleDrop({
                cardId: "card-003",
                targetColumnId: "in-progress",
            });
        });

        // page2 receives the BroadcastChannel message + re-renders.
        await page2.waitForFunction(
            () => {
                const w = window as unknown as {
                    __velaKanban: {
                        getCardById(id: string): { column_id: string } | undefined;
                    };
                };
                return w.__velaKanban.getCardById("card-003")?.column_id
                    === "in-progress";
            },
            null,
            { timeout: 5_000 },
        );

        // No uncaught page errors during the whole flow.
        expect(pageErrors, "no uncaught page errors").toEqual([]);
    });
});
