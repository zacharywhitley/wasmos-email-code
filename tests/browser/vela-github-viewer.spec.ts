// tests/browser/vela-github-viewer.spec.ts
//
// End-to-end Playwright spec for the Phase-3 read-only GitHub-viewer
// demo — the fourth Phase-3 rewrite per
// docs/vela-phase-3-github-viewer.md. Drives the golden path against
// the examples/vela-github-viewer Vite dev server (port 5317):
//
//   1. Mount as alice (member, boot default) → repo list filters to
//      the two publics (wasmos/vela + wasmos/kernel); the private
//      wasmos/private-tools does NOT appear (repo-visibility gate).
//   2. Navigate wasmos/vela → repo landing renders with file tree +
//      README (headings from the Markdown parser).
//   3. Click a .ts file → file view renders with @vela/code-render's
//      Shiki-shaped syntax highlighting (contains .shiki wrapper).
//   4. Navigate a specific commit → unified diff renders with
//      .diff-add + .diff-del class markers from @vela/code-render's
//      diff().
//   5. Navigate to /wasmos/private-tools as alice (not a
//      collaborator) → the deliberate 404-like empty state renders
//      (data-testid="not-found"), matching GitHub's UX where
//      not-found ≡ unauthorized.
//   6. Sign in as carol (sole private-tools collaborator) → same
//      navigation renders the repo header + tree normally.
//
// Test hooks:
//   - <html data-vela-github-viewer-ready> — the example's main.mjs
//     sets this once boot completes.
//   - data-testid="main" on the main content pane.
//   - data-testid="repo-list" on the repo-list wrapper.
//   - data-testid="repo-card-<repo_id>" on each repo card.
//   - data-testid="repo-layout" on the repo landing wrapper.
//   - data-testid="tree-list" + "tree-row-<path>" on the file tree.
//   - data-testid="readme-pane" on the README preview.
//   - data-testid="code-host" on the file view's rendered code.
//   - data-testid="diff-pane-<path>" + "diff-host-<path>" on the
//     commit view's diffs.
//   - data-testid="not-found" on the 404-shape empty state.
//   - data-testid="repo-header" on the header of an accessible repo.
//   - data-testid="issue-list", "issue-row-<n>", "issue-body",
//     "comment-<id>" for issue subroutes.
//   - data-testid="badge-principal" / "badge-role" on the auth badge.
//   - data-testid="login-alice" / "login-bob" / "login-carol" /
//     "logout" on the auth buttons.
//   - window.__velaGithubViewer — the runtime handle a spec can drive
//     without simulating DOM interactions where it doesn't need to.
//     Surface: `navigate(path)`, `getVisibleRepoIds()`,
//     `getCurrentPattern()`, `getCommitChanges(sha)`,
//     `getRepoIds()`.
//
// Non-goals in this spec (deferred / covered elsewhere):
//   - Cross-engine (firefox / webkit) execution. Written to be
//     engine-neutral; enabling firefox / webkit is a follow-up per
//     playwright.config.ts's projects matrix. Chromium is the
//     shipping-required run.
//   - Full issue-body Markdown assertions (a smoke assertion on issue
//     list + one comment presence is enough; the code-render
//     interactions matter more).

import { expect, test } from "@playwright/test";

const FRONTEND = "http://127.0.0.1:5317";

test.describe("vela-github-viewer — golden path", () => {
    test("repo visibility, file view highlighting, commit diff, private-repo 404-shape", async ({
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
                    "data-vela-github-viewer-ready",
                ),
            null,
            { timeout: 15_000 },
        );

        await expect(page.getByTestId("main")).toBeVisible();
        await expect(page.getByTestId("badge-principal")).toHaveText("alice");
        await expect(page.getByTestId("badge-role")).toHaveText("member");

        // Repo list shows the two publics; the private is absent.
        await expect(page.getByTestId("repo-card-wasmos/vela")).toBeVisible();
        await expect(
            page.getByTestId("repo-card-wasmos/kernel"),
        ).toBeVisible();
        await expect(
            page.getByTestId("repo-card-wasmos/private-tools"),
        ).toHaveCount(0);

        const visibleAsAlice = await page.evaluate(() => {
            const w = window as unknown as {
                __velaGithubViewer: {
                    getVisibleRepoIds(): string[];
                };
            };
            return w.__velaGithubViewer.getVisibleRepoIds();
        });
        expect(visibleAsAlice).toEqual([
            "wasmos/kernel",
            "wasmos/vela",
        ]);

        // ── 2. Navigate wasmos/vela → repo landing ────────────────
        await page.evaluate(() => {
            const w = window as unknown as {
                __velaGithubViewer: { navigate(path: string): unknown };
            };
            w.__velaGithubViewer.navigate("/wasmos/vela");
        });
        await expect(page.getByTestId("repo-layout")).toBeVisible({
            timeout: 5_000,
        });
        await expect(page.getByTestId("tree-list")).toBeVisible();
        // File tree includes the expected entries.
        await expect(
            page.getByTestId("tree-row-README.md"),
        ).toBeVisible();
        await expect(
            page.getByTestId("tree-row-src/greet.ts"),
        ).toBeVisible();
        // README rendered with a heading from the Markdown parser.
        const readmeHtml = await page
            .getByTestId("readme-pane")
            .innerHTML();
        expect(readmeHtml).toContain("<h1>");

        // ── 3. Click a .ts file → syntax-highlighted file view ────
        await page.evaluate(() => {
            const w = window as unknown as {
                __velaGithubViewer: { navigate(path: string): unknown };
            };
            w.__velaGithubViewer.navigate(
                "/wasmos/vela/blob/main/src/greet.ts",
            );
        });
        await expect(page.getByTestId("code-host")).toBeVisible({
            timeout: 10_000,
        });
        const codeHtml = await page.getByTestId("code-host").innerHTML();
        // Shiki wraps its output in a `.shiki` class per the v1 API.
        expect(codeHtml).toContain("shiki");
        // The rendered code contains per-token color spans.
        expect(codeHtml).toMatch(/<span[^>]*style="color:/);
        // Language attribute matches the .ts extension detector.
        await expect(page.getByTestId("code-host")).toHaveAttribute(
            "data-language",
            "typescript",
        );

        // ── 4. Navigate a commit → unified diff with add/del ─────
        await page.evaluate(() => {
            const w = window as unknown as {
                __velaGithubViewer: { navigate(path: string): unknown };
            };
            w.__velaGithubViewer.navigate("/wasmos/vela/commit/vela-c004");
        });
        // The diff pane for the changed file appears; diff-host has
        // the code-render output.
        await expect(
            page.getByTestId("diff-pane-src/greet.ts"),
        ).toBeVisible({ timeout: 10_000 });
        const addCount = await page.locator(".diff-add").count();
        const delCount = await page.locator(".diff-del").count();
        expect(addCount).toBeGreaterThan(0);
        expect(delCount).toBeGreaterThan(0);
        // Context lines also present (unchanged surrounding lines).
        const ctxCount = await page.locator(".diff-context").count();
        expect(ctxCount).toBeGreaterThan(0);

        // ── 5. Alice navigates /wasmos/private-tools → not-found ─
        await page.evaluate(() => {
            const w = window as unknown as {
                __velaGithubViewer: { navigate(path: string): unknown };
            };
            w.__velaGithubViewer.navigate("/wasmos/private-tools");
        });
        await expect(page.getByTestId("not-found")).toBeVisible({
            timeout: 5_000,
        });
        // The repo-header must NOT render — that's what confirms the
        // deliberate 404-shape (a rendered header would leak the
        // repo's existence to a non-collaborator).
        await expect(page.getByTestId("repo-header")).toHaveCount(0);

        // ── 6. Carol (sole collaborator) sees private-tools ──────
        await page.getByTestId("login-carol").click();
        await expect(page.getByTestId("badge-principal")).toHaveText("carol");
        await expect(page.getByTestId("badge-role")).toHaveText("admin");

        // Repo list expands to include private-tools for carol.
        const visibleAsCarol = await page.evaluate(() => {
            const w = window as unknown as {
                __velaGithubViewer: { getVisibleRepoIds(): string[] };
            };
            return w.__velaGithubViewer.getVisibleRepoIds();
        });
        expect(visibleAsCarol).toContain("wasmos/private-tools");

        // Re-navigate — the same URL now renders the repo landing
        // instead of the not-found state.
        await page.evaluate(() => {
            const w = window as unknown as {
                __velaGithubViewer: { navigate(path: string): unknown };
            };
            w.__velaGithubViewer.navigate("/wasmos/private-tools");
        });
        await expect(page.getByTestId("repo-header")).toBeVisible({
            timeout: 5_000,
        });
        await expect(page.getByTestId("not-found")).toHaveCount(0);

        // No uncaught page errors across the whole flow.
        expect(pageErrors, "no uncaught page errors").toEqual([]);
    });
});
