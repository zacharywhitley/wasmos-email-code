// examples/auth-oidc — Vela auth showcase (identity-oidc).
//
// End-to-end demo of the @vela/identity-oidc provider talking to the
// axum backend at crates/identity-oidc/examples/auth_oidc_server.rs,
// which co-hosts a small in-process mock OpenID Provider on port
// 8192 so the showcase runs fully offline.
//
// Wiring:
//   - installAuth({ provider: { identity: oidc, authorization: dev } })
//   - "Sign in with mock IdP" triggers a full-page redirect to
//     /identity/oidc/mock/authorize → mock OP /authorize → back to
//     /identity/oidc/mock/callback (Vite proxies to :8092).
//   - On page load, hydrate by GET /demo/current which returns
//     `{ principal }` on 200 or 204 when signed out.
//   - The protected button POSTs /demo/protected — the server
//     enforces via the wasmos_auth::require! macro.
//   - Sign out POSTs /identity/oidc/logout.

import { installAuth, useAuth, updatePrincipal } from "@wasmos/auth";
import { createDevProvider } from "@vela/authz-dev";
import { createOidcProvider } from "@vela/identity-oidc";

const status = document.getElementById("status");
const unauthPanel = document.getElementById("unauth-panel");
const authPanel = document.getElementById("auth-panel");
const principalJson = document.getElementById("principal-json");
const protectedOut = document.getElementById("protected-response");

const identity = createOidcProvider({
  baseUrl: "/identity/oidc",
  // Hydrate from the SP's `/demo/current` on load. The provider
  // will call this endpoint on refresh() (or when we invoke it
  // explicitly), populating @wasmos/auth's principal cache.
  principalUrl: "/demo/current",
});
const authorization = createDevProvider();

installAuth({ provider: { identity, authorization } });

function setStatus(msg, kind = "info") {
  if (!status) return;
  status.textContent = msg;
  status.dataset.kind = kind;
}

function renderPrincipal() {
  const p = identity.currentPrincipal();
  if (p) {
    updatePrincipal(p);
    unauthPanel.hidden = true;
    authPanel.hidden = false;
    principalJson.textContent = JSON.stringify(p, null, 2);
  } else {
    updatePrincipal(undefined);
    unauthPanel.hidden = false;
    authPanel.hidden = true;
    principalJson.textContent = "";
    protectedOut.textContent = "";
  }
}

/**
 * Hydrate the principal from the SP. `/demo/current` returns
 * `{ principal: {...} }` on 200 or a 204 on no session. The
 * provider's own refresh() expects the endpoint to return the
 * Principal directly, so we drive the fetch ourselves and hand
 * the value to updatePrincipal().
 */
async function hydrate() {
  try {
    const resp = await fetch("/demo/current", {
      credentials: "same-origin",
    });
    if (resp.status === 204) {
      updatePrincipal(undefined);
      return undefined;
    }
    if (!resp.ok) {
      setStatus(
        `hydrate failed: HTTP ${resp.status}`,
        "error",
      );
      updatePrincipal(undefined);
      return undefined;
    }
    const body = await resp.json();
    const p = body?.principal;
    if (p) {
      updatePrincipal(p);
      return p;
    }
    updatePrincipal(undefined);
    return undefined;
  } catch (e) {
    setStatus(`hydrate failed: ${e.message ?? e}`, "error");
    updatePrincipal(undefined);
    return undefined;
  }
}

document
  .getElementById("btn-sign-in-mock")
  .addEventListener("click", async () => {
    setStatus("redirecting to mock IdP…");
    // Full-page redirect. The provider's authenticate() also works
    // but returns Promise<never>; loginWith() is the ergonomic
    // path for a button click.
    await identity.loginWith({
      provider: "mock",
      returnTo: "/",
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
      renderPrincipal();
    } else {
      setStatus(
        `logout failed: ${r.val.tag} — ${r.val.val ?? ""}`,
        "error",
      );
      // Even on failure we clear the client — the intent was "log out".
      renderPrincipal();
    }
  });

// Hydrate on boot. Since OIDC is a redirect flow, the callback
// landed on THIS page load (after `window.location.assign` fired
// on the previous page load) — the session cookie is set, we
// just need to read the principal.
(async () => {
  setStatus("hydrating…");
  const p = await hydrate();
  useAuth(); // touch the runtime so the subscribe channel is warm
  if (p) {
    setStatus(`signed in as ${p.id}`);
  } else {
    setStatus("not signed in — pick a provider above");
  }
  renderPrincipal();
})();
