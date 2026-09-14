// examples/auth-enterprise-sso — Vela auth showcase (identity-enterprise-sso).
//
// End-to-end demo of the @vela/identity-enterprise-sso provider
// talking to the axum backend at
// crates/identity-enterprise-sso/examples/auth_enterprise_sso_server.rs,
// which co-hosts a small in-process SAML IdP on port 8193 so the
// showcase runs fully offline.
//
// Wiring:
//   - installAuth({ provider: { identity: saml, authorization: dev } })
//   - "Sign in with corporate SSO (mock IdP)" triggers a full-page
//     navigation to /identity/saml/mock/login → mock IdP /idp/sso →
//     consent → auto-post SAMLResponse to /identity/saml/mock/acs.
//     The SP validates + mints a session, then redirects the browser
//     to `/`.
//   - On page load, hydrate by GET /demo/current which returns
//     `{ principal }` on 200 or 204 when signed out.
//   - The protected button POSTs /demo/protected — the server
//     enforces via the wasmos_auth::require! macro.
//   - Sign out POSTs /identity/saml/logout.

import { installAuth, useAuth, updatePrincipal } from "@wasmos/auth";
import { createDevProvider } from "@vela/authz-dev";
import { createSamlProvider } from "@vela/identity-enterprise-sso";

const status = document.getElementById("status");
const unauthPanel = document.getElementById("unauth-panel");
const authPanel = document.getElementById("auth-panel");
const principalJson = document.getElementById("principal-json");
const protectedOut = document.getElementById("protected-response");

const identity = createSamlProvider({
  baseUrl: "/identity/saml",
});
const authorization = createDevProvider();

installAuth({ provider: { identity, authorization } });

function setStatus(msg, kind = "info") {
  if (!status) return;
  status.textContent = msg;
  status.dataset.kind = kind;
}

/**
 * Render the signed-in / signed-out UI off the current cached
 * principal (updated by `hydrate()` on boot + `logout` locally).
 */
function renderPrincipal(principal) {
  if (principal) {
    updatePrincipal(principal);
    unauthPanel.hidden = true;
    authPanel.hidden = false;
    principalJson.textContent = JSON.stringify(principal, null, 2);
  } else {
    updatePrincipal(undefined);
    unauthPanel.hidden = false;
    authPanel.hidden = true;
    principalJson.textContent = "";
    protectedOut.textContent = "";
  }
}

/**
 * Hydrate the principal from the SP's `/demo/current` endpoint.
 * Mirrors the auth-oidc example — the SAML provider's `authenticate`
 * fires a full-page navigation and returns via a browser redirect,
 * so the cookie is set by the time this page loads. The provider's
 * own `currentPrincipal()` reads a seeded `<script>` tag which this
 * SP doesn't inject; a plain `/demo/current` fetch is the offline
 * equivalent.
 */
async function hydrate() {
  try {
    const resp = await fetch("/demo/current", {
      credentials: "same-origin",
    });
    if (resp.status === 204) {
      return undefined;
    }
    if (!resp.ok) {
      setStatus(`hydrate failed: HTTP ${resp.status}`, "error");
      return undefined;
    }
    const body = await resp.json();
    return body?.principal;
  } catch (e) {
    setStatus(`hydrate failed: ${e.message ?? e}`, "error");
    return undefined;
  }
}

document
  .getElementById("btn-sign-in-mock")
  .addEventListener("click", async () => {
    setStatus("redirecting to mock SAML IdP…");
    // authenticate() drives the full-page navigation to
    // /identity/saml/{provider}/login. Never awaits meaningfully —
    // the browser is about to leave.
    const payload = new TextEncoder().encode(
      JSON.stringify({ provider: "mock" }),
    );
    await identity.authenticate({
      method: "saml",
      payload: Array.from(payload),
    });
  });

document
  .getElementById("btn-protected")
  .addEventListener("click", async () => {
    setStatus("calling /demo/protected…");
    try {
      const resp = await fetch("/demo/protected", {
        method: "POST",
        credentials: "same-origin",
      });
      const text = await resp.text();
      protectedOut.textContent = `HTTP ${resp.status}\n${text}`;
      setStatus(`/demo/protected → HTTP ${resp.status}`);
    } catch (e) {
      setStatus(`fetch failed: ${e.message ?? e}`, "error");
    }
  });

document
  .getElementById("btn-sign-out")
  .addEventListener("click", async () => {
    setStatus("signing out…");
    const r = await identity.logout();
    if (r.tag === "ok") {
      setStatus("signed out");
      renderPrincipal(undefined);
    } else {
      setStatus(
        `logout failed: ${r.val.tag} — ${r.val.val ?? ""}`,
        "error",
      );
      // Even on failure we clear the client — the intent was "log out".
      renderPrincipal(undefined);
    }
  });

// Boot: hydrate on load. The SAML ACS route redirected the browser
// to `/` after minting the session cookie — the cookie is already
// set on this page load; we just read the principal.
(async () => {
  setStatus("hydrating…");
  const p = await hydrate();
  useAuth(); // touch the runtime so the subscribe channel is warm
  if (p) {
    setStatus(`signed in as ${p.id}`);
  } else {
    setStatus("not signed in — pick a provider above");
  }
  renderPrincipal(p);
})();
