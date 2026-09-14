// tests/browser/auth-passkeys.spec.ts
//
// End-to-end spec for the auth-passkeys showcase example. Drives the
// register → assert → protected-call → sign-out cycle against a
// Chromium DevTools "virtual authenticator" so the WebAuthn ceremony
// runs headless with no real biometric hardware in the loop.
//
// # Why CDP virtual authenticator (not `SoftPasskey`)
//
// A real Touch ID / Windows Hello / hardware-key can't be driven by
// Playwright in CI — the ceremony requires an actual authenticator
// gesture. Chromium exposes a DevTools domain (`WebAuthn`) that lets
// the test install an in-process virtual authenticator (`ctap2`,
// `internal` transport, resident-key + UV enabled, automatic user
// presence) which `navigator.credentials.{create,get}` will use as
// if it were a platform authenticator. This is the standard pattern
// for Chromium-based WebAuthn testing; it does NOT require patching
// `navigator.credentials` from the page.
//
// # Coverage vs manual real-authenticator testing
//
// This spec verifies the CEREMONY WIRING (backend routes, cookie
// bridge, session middleware, require! gate) end-to-end. It does
// NOT verify that any given real authenticator (Touch ID, YubiKey,
// Android device via caBLE) round-trips correctly — those live per-
// device and per-browser and are a separate manual QA concern.
//
// # Firefox / WebKit
//
// Skipped — neither implements the CDP `WebAuthn` domain. See the
// task brief's "Firefox / WebKit are OUT of scope" note. The
// `browserName !== 'chromium'` guard below fires before any CDP
// call so a filtered `--project=firefox` invocation stays green.

import { expect, test } from "@playwright/test";

const APP_URL = "http://localhost:5302/";
const USERNAME = "alice";

test.describe("auth-passkeys — register / assert / protected round-trip", () => {
  test.skip(
    ({ browserName }) => browserName !== "chromium",
    "CDP WebAuthn virtual authenticator is Chromium-only",
  );

  test("golden path: register, sign in, protected call, sign out", async ({
    page,
  }) => {
    // Catch any page-error that the app logs — a passkey ceremony
    // that raises DOMException surfaces here so a broken virtual-
    // authenticator setup fails loudly rather than as a mystery
    // timeout on the status text.
    const pageErrors: string[] = [];
    page.on("pageerror", (err) => pageErrors.push(String(err)));

    // 1. Navigate. Verify unauthenticated state.
    await page.goto(APP_URL);
    await expect(page.getByTestId("status")).toContainText(
      /not signed in/i,
      { timeout: 10_000 },
    );
    await expect(page.getByTestId("btn-register-passkey")).toBeVisible();
    await expect(page.getByTestId("btn-sign-in")).toBeVisible();
    await expect(page.getByTestId("btn-protected")).toBeHidden();

    // 2. Add a virtual authenticator via CDP. `ctap2` + `internal`
    //    + resident-key + auto UV covers the passkey shape
    //    passkey-server issues; without `hasResidentKey` the
    //    assert-side authenticator refuses to sign because our
    //    backend's assertion challenge does not force
    //    `allowCredentials` (it does, via
    //    `start_passkey_authentication(&passkeys)`, but resident-
    //    key still lands the credential in the discoverable table
    //    which is closer to how a platform authenticator behaves).
    const cdp = await page.context().newCDPSession(page);
    await cdp.send("WebAuthn.enable");
    const { authenticatorId } = await cdp.send(
      "WebAuthn.addVirtualAuthenticator",
      {
        options: {
          protocol: "ctap2",
          transport: "internal",
          hasResidentKey: true,
          hasUserVerification: true,
          isUserVerified: true,
          automaticPresenceSimulation: true,
        },
      },
    );
    expect(authenticatorId).toBeTruthy();

    // 3. Register a passkey — verify success feedback.
    await page.getByTestId("reg-username").fill(USERNAME);
    await page.getByTestId("btn-register-passkey").click();
    await expect(page.getByTestId("status")).toContainText(
      /registered passkey for alice/i,
      { timeout: 15_000 },
    );

    // Verify the credential landed in the virtual authenticator —
    // catches the "ceremony ran but credential lookup will fail"
    // silent case where addVirtualAuthenticator didn't stick.
    const { credentials } = await cdp.send("WebAuthn.getCredentials", {
      authenticatorId,
    });
    expect(credentials.length).toBeGreaterThan(0);

    // 4. Sign in with the passkey.
    await page.getByTestId("auth-username").fill(USERNAME);
    await page.getByTestId("btn-sign-in").click();
    await expect(page.getByTestId("status")).toContainText(
      /signed in as alice/i,
      { timeout: 15_000 },
    );

    // 5. Verify authenticated state + principal shown. The passkey
    //    provider builds a Principal with issuer "passkeys:localhost"
    //    (matching PasskeyAdapter::project(...) on the Rust side —
    //    D-015's "browser and server see the SAME PrincipalRecord"
    //    promise).
    await expect(page.getByTestId("principal-json")).toBeVisible();
    const principalText = await page
      .getByTestId("principal-json")
      .textContent();
    expect(principalText).toBeTruthy();
    const principal = JSON.parse(principalText!);
    expect(principal.id).toBe(USERNAME);
    expect(principal.issuer).toBe("passkeys:localhost");
    expect(principal.kind).toEqual({ tag: "human-user" });

    // 6. Hit the protected route. The vela.sid cookie was set by
    //    the passkey_cookie_bridge_mw on assert/finish; the session
    //    middleware picks it up and the require! macro clears the
    //    DevProvider policy.
    await page.getByTestId("btn-protected").click();
    await expect(page.getByTestId("protected-response")).toContainText(
      /HTTP 200/,
      { timeout: 10_000 },
    );
    await expect(page.getByTestId("protected-response")).toContainText(
      /hello from the protected route/i,
    );

    // 7. Sign out — verify unauthenticated state returns.
    await page.getByTestId("btn-sign-out").click();
    await expect(page.getByTestId("status")).toContainText(/signed out/i, {
      timeout: 10_000,
    });
    await expect(page.getByTestId("btn-register-passkey")).toBeVisible();
    await expect(page.getByTestId("btn-protected")).toBeHidden();

    // Final safety net — surface any pageerror the run leaked so a
    // subtle regression that keeps the UI green but throws on the
    // console still fails the spec.
    expect(pageErrors, `page errors: ${pageErrors.join(" | ")}`).toEqual([]);
  });
});
