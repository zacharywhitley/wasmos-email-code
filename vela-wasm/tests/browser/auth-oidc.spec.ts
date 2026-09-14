// tests/browser/auth-oidc.spec.ts
//
// End-to-end spec for the auth-oidc showcase. The auth-oidc example
// pairs a Vite frontend on http://localhost:5303 with an axum
// backend (crates/identity-oidc/examples/auth_oidc_server.rs) on
// 127.0.0.1:8092 that co-hosts a small in-process mock OpenID
// Provider on 127.0.0.1:8192. All three participants — browser, SP,
// mock OP — run on localhost, and Playwright follows cross-origin
// redirects natively.
//
// Golden path (test 1):
//
//   1. Navigate to SP root, verify unauthenticated view.
//   2. Click "Sign in with mock IdP" — full-page redirect to
//      /identity/oidc/mock/authorize → mock OP /authorize.
//   3. Click the mock OP's "Sign in as alice@example.com" button —
//      redirect back to the SP's callback URL.
//   4. Verify the SP now shows the signed-in view: principal id ==
//      "alice@example.com" and issuer starts with "oidc:".
//   5. Click "Call POST /demo/protected" — require!-gated route
//      returns 200 with the principal echoed back.
//   6. Sign out — SP redraws the unauthenticated view.
//
// Edge case (test 2): the SP rejects a callback whose `state` param
// does not match a stashed flow (StateMismatch). Playwright hits the
// callback directly via `page.goto`, bypassing the mock OP; the SP
// responds with a 400 body containing the `state-mismatch` marker.

import { test, expect } from "@playwright/test";

const SP_BASE = "http://localhost:5303";
const SEED_SUBJECT = "alice@example.com";

test.describe("auth-oidc", () => {
  test("golden path — sign in through mock OP + protected call + logout", async ({
    page,
  }) => {
    await page.goto(`${SP_BASE}/`);

    // -- 1. unauthenticated view ---------------------------------
    await expect(page.getByTestId("status")).toContainText(
      "not signed in",
      { timeout: 10_000 },
    );
    await expect(page.getByTestId("btn-sign-in-mock")).toBeVisible();

    // -- 2 + 3. redirect chain through the mock OP ---------------
    // Kick the redirect. `waitForURL` waits until the browser
    // lands on the mock OP's origin.
    await Promise.all([
      page.waitForURL(/^http:\/\/127\.0\.0\.1:8192\/authorize/),
      page.getByTestId("btn-sign-in-mock").click(),
    ]);

    // Confirm the mock OP is showing its consent page.
    await expect(page.getByTestId("mock-op-consent")).toBeVisible();

    // Click through the consent. The browser then goes: mock OP
    // consent → 302 → SP callback (Vite proxies to 8092) → SP
    // 302 → SP root ("/").
    await Promise.all([
      page.waitForURL(`${SP_BASE}/`),
      page.getByTestId("mock-op-consent").click(),
    ]);

    // -- 4. authenticated view -----------------------------------
    await expect(page.getByTestId("status")).toContainText(
      `signed in as ${SEED_SUBJECT}`,
      { timeout: 10_000 },
    );
    const principalPre = page.getByTestId("principal-json");
    await expect(principalPre).toBeVisible();
    const principalText = await principalPre.textContent();
    expect(principalText).toContain(SEED_SUBJECT);
    // Issuer is set by the SP to `oidc:<issuer-url>` — see
    // `principal_from_id_token` in identity-oidc/src/routes.rs.
    expect(principalText).toContain('"issuer": "oidc:');

    // -- 5. protected route --------------------------------------
    await page.getByTestId("btn-protected").click();
    await expect(page.getByTestId("protected-response")).toContainText(
      "HTTP 200",
      { timeout: 5_000 },
    );
    await expect(page.getByTestId("protected-response")).toContainText(
      "hello from the protected route",
    );

    // -- 6. logout -----------------------------------------------
    await page.getByTestId("btn-sign-out").click();
    await expect(page.getByTestId("status")).toContainText("signed out", {
      timeout: 5_000,
    });
    await expect(page.getByTestId("btn-sign-in-mock")).toBeVisible();
  });

  test("callback with bogus state is rejected by the SP", async ({
    page,
  }) => {
    // Hit the callback directly, bypassing the mock OP. The SP has
    // no stashed flow for this state, so it must respond 400 with
    // the `state-mismatch` error kind.
    const resp = await page.goto(
      `${SP_BASE}/identity/oidc/mock/callback?code=irrelevant&state=this-was-never-issued`,
    );
    expect(resp).not.toBeNull();
    expect(resp!.status()).toBe(400);
    const body = await page.content();
    // OidcErrorKind's Display impl uses kebab-case tags; the
    // callback wraps the kind in `oidc(<kind>): <message>` via
    // OidcError::Display. Match on the kind marker so the body
    // wording can drift without breaking the spec.
    expect(body).toContain("state-mismatch");
  });
});
