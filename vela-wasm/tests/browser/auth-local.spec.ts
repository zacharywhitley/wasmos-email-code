// tests/browser/auth-local.spec.ts
//
// End-to-end Playwright spec for the examples/auth-local showcase.
// Drives the golden path for the @vela/identity-local provider:
//
//   1. Load the Vite frontend (127.0.0.1:5301) and verify the
//      unauthenticated panel renders (sign-in form visible, principal
//      panel hidden).
//   2. Sign in with the seeded `alice` / `sekret` credentials via the
//      HTML form. Verify the auth panel renders the principal
//      envelope (id + kind + issuer) the backend hands back.
//   3. Trigger the require!-guarded route via the "protected" button
//      — assert HTTP 200 and the message the axum handler returns.
//   4. Sign out and verify the unauthenticated panel returns.
//   5. Fail-closed check: after logout, hit /demo/protected directly
//      via `page.request` (still routed through the Vite proxy so the
//      browser context's cookies are considered) — assert the
//      Principal extractor rejects with 401 rather than serving the
//      route to nobody.
//
// Plus one edge case: wrong-password login attempt must surface an
// error to the status region AND leave no session cookie set (the
// browser sees no vela.sid), matching the identity-local provider's
// `invalid-credentials` result variant.
//
// Both servers are managed by playwright.config.ts (see the
// "auth-local" entry in the SPECS map): a cargo-run axum backend on
// 8090 and a Vite frontend on 5301. reuseExistingServer is true off
// CI so re-running the spec iteratively doesn't restart cargo.

import { expect, test } from "@playwright/test";

const FRONTEND = "http://127.0.0.1:5301";
// wasmos_auth::session::SESSION_COOKIE_NAME
const SESSION_COOKIE = "vela.sid";

test.describe("auth-local — golden path", () => {
    test.beforeEach(async ({ context }) => {
        // Cookies persist between tests via the shared browser
        // context if `--workers=1` reuses one — clear so every test
        // starts unauthenticated regardless of predecessor state.
        await context.clearCookies();
    });

    test("unauth → password login → protected call → logout → protected fails closed", async ({
        page,
    }) => {
        // Track unexpected page errors so a JS explosion during
        // hydrate/login/logout surfaces as a test failure rather
        // than a mysteriously-still-hidden panel.
        const pageErrors: string[] = [];
        page.on("pageerror", (err) => pageErrors.push(String(err)));

        // ─── 1. Boot on the unauthenticated panel ────────────────
        await page.goto(FRONTEND);

        // The frontend flips the status to "not signed in — pick a
        // flow above" once `identity.hydrate()` resolves against a
        // fresh cookie jar. Waiting on that message means the JS
        // finished booting AND the initial GET /identity/local/current
        // returned 204.
        const status = page.getByTestId("status");
        await expect(status).toHaveText(/not signed in/i, { timeout: 15_000 });

        const unauthPanel = page.locator("#unauth-panel");
        const authPanel = page.locator("#auth-panel");
        await expect(unauthPanel).toBeVisible();
        await expect(authPanel).toBeHidden();
        await expect(page.getByTestId("btn-sign-in")).toBeVisible();

        // ─── 2. Sign in with the seeded credentials ──────────────
        await page.locator("#login-username").fill("alice");
        await page.locator("#login-password").fill("sekret");
        await page.getByTestId("btn-sign-in").click();

        // Server stamps the session cookie in the login response.
        // Status text switches to "signed in as <id>" once the
        // provider resolves ok.
        await expect(status).toHaveText(/signed in as /i, { timeout: 10_000 });
        await expect(authPanel).toBeVisible();
        await expect(unauthPanel).toBeHidden();

        // Principal envelope rendered in the pre block. The
        // identity-local provider returns a principal with an id,
        // kind, and issuer; assert on the shape rather than the
        // literal ID so an unrelated change in the seed metadata
        // doesn't drag this spec red.
        const principalPre = page.getByTestId("principal-json");
        const principalText = await principalPre.textContent();
        expect(principalText, "principal panel rendered").toBeTruthy();
        const principal = JSON.parse(principalText ?? "{}") as {
            id?: string;
            kind?: string;
            issuer?: string;
        };
        expect(principal.id, "principal.id present").toBeTruthy();
        expect(principal.kind, "principal.kind present").toBeTruthy();
        expect(principal.issuer, "principal.issuer present").toBeTruthy();

        // Session cookie is on the frontend origin (Vite proxied the
        // Set-Cookie through). This is what the "protected while
        // logged out" step later asserts is gone.
        const cookiesAfterLogin = await page.context().cookies();
        expect(
            cookiesAfterLogin.some((c) => c.name === SESSION_COOKIE),
            "session cookie present after login",
        ).toBe(true);

        // ─── 3. Hit the require!-guarded route ───────────────────
        await page.getByTestId("btn-protected").click();
        const protectedResp = page.getByTestId("protected-response");
        await expect(protectedResp).toContainText("HTTP 200", { timeout: 10_000 });
        await expect(protectedResp).toContainText(
            "hello from the protected route",
        );

        // ─── 4. Log out ──────────────────────────────────────────
        await page.getByTestId("btn-sign-out").click();
        await expect(status).toHaveText(/signed out/i, { timeout: 10_000 });
        await expect(unauthPanel).toBeVisible();
        await expect(authPanel).toBeHidden();

        const cookiesAfterLogout = await page.context().cookies();
        expect(
            cookiesAfterLogout.some((c) => c.name === SESSION_COOKIE),
            "session cookie cleared after logout",
        ).toBe(false);

        // ─── 5. Fail-closed: /demo/protected while logged out ────
        //
        // Use page.request rather than the button so we bypass the
        // frontend's own "should the button even be visible?" gating
        // and hit the require! macro directly. page.request shares
        // the browser context's cookies, so the (now-empty) cookie
        // jar is what the axum handler sees — same as an outside
        // attacker replaying without a session.
        const unauthProbe = await page.request.get(
            `${FRONTEND}/demo/protected`,
        );
        expect(
            unauthProbe.status(),
            "protected route fails closed for an unauthenticated caller",
        ).toBe(401);

        expect(pageErrors, "no page errors during the golden path").toEqual([]);
    });
});

test.describe("auth-local — edge cases", () => {
    test.beforeEach(async ({ context }) => {
        await context.clearCookies();
    });

    test("wrong password is rejected and does not mint a session cookie", async ({
        page,
    }) => {
        await page.goto(FRONTEND);
        const status = page.getByTestId("status");
        await expect(status).toHaveText(/not signed in/i, { timeout: 15_000 });

        await page.locator("#login-username").fill("alice");
        // Deliberately wrong. The identity-local backend maps this to
        // a 401 which the provider surfaces as
        // `AuthError::invalid-credentials`, and the page writes
        // "sign-in failed: invalid-credentials — …" into the status
        // region with data-kind="error".
        await page.locator("#login-password").fill("not-the-password");
        await page.getByTestId("btn-sign-in").click();

        await expect(status).toHaveText(/sign-in failed/i, { timeout: 10_000 });
        await expect(status).toHaveAttribute("data-kind", "error");

        // Failed login must not switch the visible panel.
        await expect(page.locator("#unauth-panel")).toBeVisible();
        await expect(page.locator("#auth-panel")).toBeHidden();

        // And no session cookie may be set — the failed /login must
        // not stamp a partial state the browser then replays.
        const cookies = await page.context().cookies();
        expect(
            cookies.some((c) => c.name === SESSION_COOKIE),
            "no session cookie after failed login",
        ).toBe(false);
    });
});
