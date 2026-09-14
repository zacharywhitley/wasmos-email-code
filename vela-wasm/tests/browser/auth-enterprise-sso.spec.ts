// tests/browser/auth-enterprise-sso.spec.ts
//
// End-to-end spec for the auth-enterprise-sso showcase. The example
// pairs a Vite frontend on http://localhost:5304 with an axum backend
// (crates/identity-enterprise-sso/examples/auth_enterprise_sso_server.rs)
// on 127.0.0.1:8093 that co-hosts a small in-process SAML IdP on
// 127.0.0.1:8193. All three participants — browser, SP, mock IdP —
// run on localhost, and Playwright follows cross-origin redirects
// natively.
//
// Golden path (test 1):
//
//   1. Navigate to SP root, verify unauthenticated view.
//   2. Click "Sign in with corporate SSO (mock IdP)" — full-page
//      navigation to /identity/saml/mock/login → 302 → mock IdP
//      /idp/sso (renders consent page).
//   3. Click the mock IdP's "Sign in as alice@example.com" button —
//      /idp/consent responds with an auto-submitting SAMLResponse
//      form that POSTs to /identity/saml/mock/acs. The SP verifies
//      the assertion, mints a session, and redirects to `/`.
//   4. Verify the SP now shows the signed-in view: principal id ==
//      "alice@example.com", issuer starts with "saml:", and the
//      Phase-1 attribute allowlist projected `email` +
//      `display_name` claims onto the `PrincipalRecord`.
//   5. Click "Call POST /demo/protected" — require!-gated route
//      returns 200 with the principal echoed back.
//   6. Sign out — SP redraws the unauthenticated view.
//
// Edge case (test 2): replay rejection. The Rust ACS route enforces
// the shared `InMemoryReplayCache` (crates/identity-enterprise-sso/
// src/routes.rs) — any second submission of the same SAMLResponse
// must trip `saml_rs::SamlError::ReplayDetected`. We capture the
// auto-post form's SAMLResponse mid-flight via a `page.route`
// interceptor + a router that lets the first request through, then
// re-issue the same body via `request.post()` directly at the ACS
// URL to verify the SP responds with 4xx (401 in practice — the
// route maps SAML validation errors to InvalidCredentials).

import { test, expect } from "@playwright/test";

const SP_BASE = "http://localhost:5304";
const IDP_BASE = "http://127.0.0.1:8193";
const SEED_SUBJECT = "alice@example.com";

test.describe("auth-enterprise-sso", () => {
  test("golden path — sign in through mock IdP + protected call + logout", async ({
    page,
  }) => {
    await page.goto(`${SP_BASE}/`);

    // -- 1. unauthenticated view ---------------------------------
    await expect(page.getByTestId("status")).toContainText(
      "not signed in",
      { timeout: 10_000 },
    );
    await expect(page.getByTestId("btn-sign-in-mock")).toBeVisible();

    // -- 2. redirect chain to the mock IdP -----------------------
    await Promise.all([
      page.waitForURL(new RegExp(`^${IDP_BASE.replace(/\./g, "\\.")}/idp/sso`)),
      page.getByTestId("btn-sign-in-mock").click(),
    ]);
    await expect(page.getByTestId("mock-idp-consent")).toBeVisible();

    // -- 3. consent + auto-post back to SP -----------------------
    // Clicking the consent link takes the browser to
    // /idp/consent?flow_id=... which returns the auto-submit form
    // page. The form's inline <script> fires document.forms[0].submit()
    // which posts to the SP's ACS URL; the ACS returns 302 to `/`.
    await Promise.all([
      page.waitForURL(`${SP_BASE}/`),
      page.getByTestId("mock-idp-consent").click(),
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
    // Issuer is stamped `saml:<idp_entity_id>` — see
    // `principal_from_sso_session` in identity-enterprise-sso/src/
    // principal.rs.
    expect(principalText).toContain('"issuer": "saml:');
    // Attribute allowlist projection — `email` + `display_name`
    // land on the Phase-1 Vela claim URIs. See principal.rs
    // `map_attribute_name` for the mapping table.
    expect(principalText).toContain("https://schemas.vela.dev/email");
    expect(principalText).toContain("https://schemas.vela.dev/display_name");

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

  test("replay of the same SAMLResponse is rejected by the SP", async ({
    page,
  }) => {
    // Capture the SP-bound POST body via `page.route`. Let the
    // legitimate request through, then re-issue the same body
    // directly at the ACS URL and verify the SP rejects it.
    let capturedBody: string | undefined;
    let capturedContentType: string | undefined;
    let capturedCookieHeader: string | undefined;

    await page.route(
      "**/identity/saml/mock/acs",
      async (route, request) => {
        // Only capture the first POST (the legitimate one).
        if (
          request.method() === "POST" &&
          capturedBody === undefined
        ) {
          capturedBody = request.postData() ?? undefined;
          capturedContentType =
            request.headers()["content-type"] ??
            "application/x-www-form-urlencoded";
          capturedCookieHeader = request.headers()["cookie"];
        }
        // Continue with the actual request so the golden flow lands
        // the browser in the signed-in state (proves the CAPTURED
        // body was legitimate on the first pass).
        await route.continue();
      },
    );

    await page.goto(`${SP_BASE}/`);
    await Promise.all([
      page.waitForURL(new RegExp(`^${IDP_BASE.replace(/\./g, "\\.")}/idp/sso`)),
      page.getByTestId("btn-sign-in-mock").click(),
    ]);
    await Promise.all([
      page.waitForURL(`${SP_BASE}/`),
      page.getByTestId("mock-idp-consent").click(),
    ]);
    // The first submission MUST have succeeded — confirms our
    // captured body was a real, valid, freshly-signed SAMLResponse
    // (i.e. the replay attempt below is being rejected by the
    // ReplayCache and not by e.g. a signature-mismatch off a
    // half-captured body).
    await expect(page.getByTestId("status")).toContainText(
      `signed in as ${SEED_SUBJECT}`,
      { timeout: 10_000 },
    );

    // Sanity-check the capture actually happened.
    expect(capturedBody).toBeDefined();

    // Re-issue the SAME SAMLResponse to the SP's ACS URL directly.
    // The pending cookie was `take()`n by the first flow, so the SP
    // will fail either on `PendingNotFound` OR on the replay cache
    // (both are 4xx). Any 2xx = the replay defence is broken.
    const replayResp = await page.request.post(
      `${SP_BASE}/identity/saml/mock/acs`,
      {
        headers: {
          "content-type":
            capturedContentType ?? "application/x-www-form-urlencoded",
          // Include the captured Cookie header so the SP sees the
          // same session context the browser saw — this narrows the
          // failure surface to the response-side replay/pending
          // guards (rather than an unrelated cookie-missing 400).
          ...(capturedCookieHeader
            ? { cookie: capturedCookieHeader }
            : {}),
        },
        data: capturedBody as string,
        maxRedirects: 0,
      },
    );

    // 401 = the ACS route saw the replayed body and either the
    // ReplayCache or the PendingStore fail-closed path rejected it.
    // Both map to InvalidCredentials → 401 in the route (see
    // identity-enterprise-sso/src/routes.rs::acs_handler).
    expect(replayResp.status()).toBeGreaterThanOrEqual(400);
    expect(replayResp.status()).toBeLessThan(500);
    // Being explicit for the common case — the two protections stack
    // (pending cookie consumed + assertion id in the replay cache);
    // saml-rs's error message contains "ReplayDetected" when the
    // replay cache is what tripped, but the ACS route can also fire
    // `PendingNotFound` first — accept either 400 or 401.
    expect([400, 401]).toContain(replayResp.status());
  });
});
