// tests/browser/vela-cms.spec.ts
//
// End-to-end Playwright spec for the Phase-3 CMS demo — the fifth
// Phase-3 rewrite per docs/vela-phase-3-cms.md, row A3 of
// docs/vela-rich-text-editor.md. Drives the golden path against the
// examples/vela-cms Vite dev server (port 5319):
//
//   1. Mount as alice (author, boot default) → article list shows
//      the Drafts section (alice's own 2 drafts) + the Published
//      section (2 published). Bob's own draft is absent from her
//      view.
//   2. Click "New article" → router navigates to /edit/<newId>; the
//      editor mounts.
//   3. Programmatically insert a heading + a paragraph via the
//      editor's Lexical escape hatch; wait for auto-save to fire
//      (debounceMs=500).
//   4. Trigger a seed image upload via the __velaCms.putSeedImage
//      test hook (avoids staging a synthetic DataTransfer event —
//      that path is easy for a real user, hard for a cross-engine
//      Playwright spec). Verify the ImageNode appears in the
//      serialized state referencing a blob-store key.
//   5. Click "Publish" → article transitions draft → published;
//      router navigates to /articles/<slug>.
//   6. Sign in as carol (reader) → article list shows only the
//      Published section (no Drafts header at all); the just-
//      published article is present. Navigate through → read view
//      renders read-only content (editor.isEditable() === false).
//
// Test hooks:
//   - <html data-vela-cms-ready> — the example's main.mjs sets this
//     once boot completes.
//   - data-testid="main" on the main content pane.
//   - data-testid="section-drafts" / "section-published" on the
//     article-list section headers.
//   - data-testid="article-card-<id>" on each card.
//   - data-testid="new-article" on the New-article button.
//   - data-testid="editor-mount" on the edit view's mount root.
//   - data-testid="read-content" on the read view's mount root.
//   - data-testid="title-input", "save-btn", "publish-btn",
//     "save-indicator", "edit-status-pill" on the edit-view chrome.
//   - data-testid="edit-<id>" / "view-<id>" on the card action links.
//   - data-testid="access-denied" / "not-found" empty states.
//   - data-testid="badge-principal" / "badge-role" on the auth badge.
//   - data-testid="login-alice" / "login-bob" / "login-carol" /
//     "logout" on the auth buttons.
//   - window.__velaCms — the runtime handle a spec drives; surface
//     includes navigate(path), getVisibleDraftIds(),
//     getVisiblePublishedIds(), getCurrentEditor(),
//     getCurrentBinding(), putSeedImage(articleId, name, bytes,
//     contentType).
//
// Non-goals in this spec (deferred / covered elsewhere):
//   - Cross-engine (firefox / webkit) execution. Written to be
//     engine-neutral; enabling firefox / webkit is a follow-up per
//     playwright.config.ts's projects matrix. Chromium is the
//     shipping-required run.
//   - Real DataTransfer drag-drop simulation — Playwright's cross-
//     engine story for synthetic dataTransfer is thin. Verified
//     locally via the putSeedImage hook; the real drop path lives
//     in the demo's `installImageDropHandler` and is exercised by
//     hand at localhost:5319.

import { expect, test } from "@playwright/test";

const FRONTEND = "http://127.0.0.1:5319";

test.describe("vela-cms — golden path", () => {
    test("create → edit → auto-save → image → publish → viewer read", async ({
        browser,
    }) => {
        const context = await browser.newContext();
        const page = await context.newPage();
        const pageErrors: string[] = [];
        page.on("pageerror", (err) => pageErrors.push(String(err)));

        // ── 1. Boot as alice (author) ──────────────────────────────
        await page.goto(FRONTEND);
        await page.waitForFunction(
            () =>
                document.documentElement.hasAttribute(
                    "data-vela-cms-ready",
                ),
            null,
            { timeout: 15_000 },
        );

        await expect(page.getByTestId("main")).toBeVisible();
        await expect(page.getByTestId("badge-principal")).toHaveText("alice");
        await expect(page.getByTestId("badge-role")).toHaveText("author");

        // Drafts + Published sections both render for alice.
        await expect(page.getByTestId("section-drafts")).toBeVisible();
        await expect(page.getByTestId("section-published")).toBeVisible();

        // Alice sees her own 2 drafts + neither of bob's drafts.
        const draftsAsAlice = await page.evaluate(() => {
            const w = window as unknown as {
                __velaCms: { getVisibleDraftIds(): string[] };
            };
            return w.__velaCms.getVisibleDraftIds().sort();
        });
        expect(draftsAsAlice).toEqual(["art-003", "art-004"]);

        const publishedAsAlice = await page.evaluate(() => {
            const w = window as unknown as {
                __velaCms: { getVisiblePublishedIds(): string[] };
            };
            return w.__velaCms.getVisiblePublishedIds().sort();
        });
        expect(publishedAsAlice).toEqual(["art-001", "art-002"]);

        // ── 2. New article → editor mount ─────────────────────────
        await page.getByTestId("new-article").click();
        await expect(page.getByTestId("editor-mount")).toBeVisible({
            timeout: 10_000,
        });

        const newArticleId = await page.evaluate(() => {
            const w = window as unknown as {
                __velaCms: { getMountedArticleId(): string | null };
            };
            return w.__velaCms.getMountedArticleId();
        });
        expect(newArticleId).toBeTruthy();

        // ── 3. Insert heading + paragraph via the Lexical escape ──
        // hatch. The bindToDocument adapter will flush after
        // debounceMs=500; we call flush() explicitly to keep the
        // test deterministic across engines / CI timing.
        await page.evaluate(async () => {
            const w = window as unknown as {
                __velaCms: {
                    getCurrentEditor(): unknown;
                    getCurrentBinding(): { flush(): Promise<void>; version(): bigint | null } | null;
                };
            };
            const editor = w.__velaCms.getCurrentEditor() as {
                lexical: {
                    update(
                        fn: () => void,
                        options?: { discrete?: boolean },
                    ): void;
                };
            };
            // Dynamic import lexical + @lexical/rich-text off the
            // demo's own module graph — the page already loaded them.
            const lexical = await import("/node_modules/lexical/Lexical.dev.mjs")
                .catch(async () => await import("lexical"));
            const richText = await import(
                "/node_modules/@lexical/rich-text/LexicalRichText.dev.mjs"
            ).catch(async () => await import("@lexical/rich-text"));
            editor.lexical.update(
                () => {
                    const root = lexical.$getRoot();
                    root.clear();
                    const h = richText.$createHeadingNode("h1");
                    h.append(lexical.$createTextNode("Test article"));
                    root.append(h);
                    const p = lexical.$createParagraphNode();
                    p.append(
                        lexical.$createTextNode(
                            "This paragraph is the auto-save exercise.",
                        ),
                    );
                    root.append(p);
                },
                { discrete: true },
            );
            const binding = w.__velaCms.getCurrentBinding();
            if (binding) {
                await binding.flush();
            }
        });

        // Give the auto-save + reactive plumbing a beat to settle.
        await page.waitForFunction(
            () => {
                const w = window as unknown as {
                    __velaCms: { getCurrentBinding(): { version(): bigint | null } | null };
                };
                const b = w.__velaCms.getCurrentBinding();
                const v = b?.version() ?? null;
                return v !== null && v >= 1n;
            },
            null,
            { timeout: 10_000 },
        );

        // The save indicator's text reflects the ticked version.
        await expect(page.getByTestId("save-indicator")).toContainText(
            /saved v[1-9]/,
        );

        // ── 4. Seed image upload via the __velaCms.putSeedImage ────
        // helper (bypasses synthetic-DataTransfer). The block appears
        // in the editor's serialized state referencing the returned
        // blob-store key.
        const insertedKey = await page.evaluate(async (articleId) => {
            const w = window as unknown as {
                __velaCms: {
                    putSeedImage(
                        articleId: string,
                        name: string,
                        bytes: Uint8Array,
                        contentType?: string,
                    ): Promise<string>;
                };
            };
            // 1x1 transparent PNG.
            const b64 =
                "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
            const raw = atob(b64);
            const bytes = new Uint8Array(raw.length);
            for (let i = 0; i < raw.length; i++) bytes[i] = raw.charCodeAt(i);
            return w.__velaCms.putSeedImage(
                articleId,
                "hero.png",
                bytes,
                "image/png",
            );
        }, newArticleId);
        expect(insertedKey).toMatch(/^articles\/.+\/hero\.png$/);

        // Flush the auto-save after the image insertion so publish
        // sees the buffer.
        await page.evaluate(async () => {
            const w = window as unknown as {
                __velaCms: { getCurrentBinding(): { flush(): Promise<void> } | null };
            };
            const b = w.__velaCms.getCurrentBinding();
            if (b) await b.flush();
        });

        // Verify the image block is in the serialized state.
        const hasImageBlock = await page.evaluate(() => {
            const w = window as unknown as {
                __velaCms: {
                    getCurrentEditor(): { serialize(): { root: { children: Array<{ type: string; blobKey?: string }> } } } | null;
                };
            };
            const editor = w.__velaCms.getCurrentEditor();
            if (!editor) return false;
            const state = editor.serialize();
            return state.root.children.some(
                (c: { type: string }) => c.type === "vela-image",
            );
        });
        expect(hasImageBlock).toBe(true);

        // ── 5. Publish → article transitions + router navigates ───
        await page.getByTestId("publish-btn").click();

        // After publish, the router navigates to /articles/:slug and
        // the read view renders (read-content is the mount root).
        await expect(page.getByTestId("read-content")).toBeVisible({
            timeout: 10_000,
        });

        // The new article is now in the visible-published set.
        const publishedAfter = await page.evaluate(() => {
            const w = window as unknown as {
                __velaCms: { getVisiblePublishedIds(): string[] };
            };
            return w.__velaCms.getVisiblePublishedIds();
        });
        expect(publishedAfter).toContain(newArticleId);

        // ── 6. Sign in as carol → drafts hidden, published visible ─
        await page.getByTestId("login-carol").click();
        await expect(page.getByTestId("badge-principal")).toHaveText("carol");
        await expect(page.getByTestId("badge-role")).toHaveText("reader");

        // Navigate back to the article list.
        await page.evaluate(() => {
            const w = window as unknown as {
                __velaCms: { navigate(path: string): unknown };
            };
            w.__velaCms.navigate("/");
        });

        // Drafts section is absent for carol; Published section
        // renders and shows the newly published article.
        await expect(page.getByTestId("section-published")).toBeVisible({
            timeout: 5_000,
        });
        await expect(page.getByTestId("section-drafts")).toHaveCount(0);

        const carolDrafts = await page.evaluate(() => {
            const w = window as unknown as {
                __velaCms: { getVisibleDraftIds(): string[] };
            };
            return w.__velaCms.getVisibleDraftIds();
        });
        expect(carolDrafts).toEqual([]);

        const carolPublished = await page.evaluate(() => {
            const w = window as unknown as {
                __velaCms: { getVisiblePublishedIds(): string[] };
            };
            return w.__velaCms.getVisiblePublishedIds();
        });
        expect(carolPublished).toContain(newArticleId);

        // Click through to the just-published article's read view.
        await page.getByTestId(`view-${newArticleId}`).click();
        await expect(page.getByTestId("read-content")).toBeVisible({
            timeout: 5_000,
        });

        // Editor for the read view is non-editable — the plan-doc
        // success criterion #4.
        const readEditable = await page.evaluate(() => {
            const w = window as unknown as {
                __velaCms: { getCurrentEditor(): { isEditable(): boolean } | null };
            };
            return w.__velaCms.getCurrentEditor()?.isEditable() ?? true;
        });
        expect(readEditable).toBe(false);

        // Direct navigation to an alice-owned draft as carol lands
        // on either not-found (invalid slug lookup — slugs are
        // published-only in the demo) or access-denied. Either is
        // an acceptable expression of "carol cannot read alice's
        // drafts"; test both possibilities.
        await page.evaluate(() => {
            const w = window as unknown as {
                __velaCms: { navigate(path: string): unknown };
            };
            w.__velaCms.navigate("/edit/art-003");
        });
        // Either access-denied or not-found — draft-editing is
        // gated on edit rule, and carol doesn't pass.
        await page
            .waitForSelector(
                '[data-testid="access-denied"], [data-testid="not-found"]',
                { timeout: 5_000 },
            );

        // No uncaught page errors across the whole flow.
        expect(pageErrors, "no uncaught page errors").toEqual([]);
    });
});
