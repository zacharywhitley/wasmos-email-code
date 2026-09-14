// examples/auth-passkeys — Vela auth showcase (identity-passkeys).
//
// End-to-end demo of the @vela/identity-passkeys provider talking to
// the axum backend at
// crates/identity-passkeys/examples/auth_passkeys_server.rs.
//
// Wiring:
//   - installAuth({ provider: { identity: passkeys, authorization: dev } })
//   - On boot, hydrate the "signed in" panel from GET /demo/current
//     (the passkey provider itself has no hydrate; we drive it from
//     here so a page refresh with a live vela.sid cookie re-renders).
//   - Register button drives identity.register({username}) — the
//     provider runs /identity/passkeys/register/{begin,finish} against
//     navigator.credentials.create.
//   - Sign-in button drives identity.authenticate({method:"passkey"})
//     — the provider runs /identity/passkeys/assert/{begin,finish}
//     against navigator.credentials.get. The backend response sets
//     the vela.sid cookie so the wasmos-auth session middleware
//     resolves the same session for /demo/*.
//   - Protected button hits POST /demo/protected — the server enforces
//     via the wasmos_auth::require! macro.
//   - Sign-out POSTs /identity/passkeys/logout (revokes the row in
//     the shared SessionStore + expires the cookie).

import { installAuth, useAuth, updatePrincipal } from "@wasmos/auth";
import { createDevProvider } from "@vela/authz-dev";
import { createPasskeyProvider } from "@vela/identity-passkeys";

const status = document.getElementById("status");
const unauthPanel = document.getElementById("unauth-panel");
const authPanel = document.getElementById("auth-panel");
const principalJson = document.getElementById("principal-json");
const protectedOut = document.getElementById("protected-response");

const identity = createPasskeyProvider({
  rpId: "localhost",
  mountPath: "/identity/passkeys",
});
const authorization = createDevProvider();

installAuth({ provider: { identity, authorization } });

function setStatus(msg, kind = "info") {
  if (!status) return;
  status.textContent = msg;
  status.dataset.kind = kind;
}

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

document
  .getElementById("btn-register")
  .addEventListener("click", async () => {
    const username = document.getElementById("reg-username").value;
    if (!username) {
      setStatus("register: username is required", "error");
      return;
    }
    setStatus(`registering passkey for ${username}…`);
    const r = await identity.register({ username });
    if (r.tag === "ok") {
      setStatus(`registered passkey for ${username}; now sign in below`);
    } else {
      setStatus(`register failed: ${r.val.tag} — ${r.val.val ?? ""}`, "error");
    }
  });

document
  .getElementById("btn-sign-in")
  .addEventListener("click", async () => {
    const username = document.getElementById("auth-username").value;
    if (!username) {
      setStatus("sign-in: username is required", "error");
      return;
    }
    setStatus(`signing in as ${username}…`);
    const req = {
      method: "passkey",
      payload: Array.from(new TextEncoder().encode(JSON.stringify({ username }))),
    };
    const r = await identity.authenticate(req);
    if (r.tag === "ok") {
      setStatus(`signed in as ${r.val.id}`);
      renderPrincipal(r.val);
    } else {
      setStatus(`sign-in failed: ${r.val.tag} — ${r.val.val ?? ""}`, "error");
    }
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
    try {
      const resp = await fetch("/identity/passkeys/logout", {
        method: "POST",
        credentials: "same-origin",
      });
      if (!resp.ok && resp.status !== 204) {
        setStatus(`logout: HTTP ${resp.status}`, "error");
      } else {
        setStatus("signed out");
      }
    } catch (e) {
      setStatus(`logout failed: ${e.message ?? e}`, "error");
    }
    // Also clear the provider's cached principal — logout() on the
    // passkey provider is idempotent and clears its own cache.
    await identity.logout();
    renderPrincipal(undefined);
  });

// Boot — hydrate from /demo/current so a page refresh with a live
// vela.sid cookie starts on the "signed in" panel.
(async () => {
  setStatus("hydrating…");
  useAuth(); // touch the runtime so the subscribe channel is warm
  try {
    const resp = await fetch("/demo/current", { credentials: "same-origin" });
    if (resp.status === 200) {
      const body = await resp.json();
      const principal = body.principal;
      setStatus(`resumed session for ${principal.id}`);
      renderPrincipal(principal);
      return;
    }
  } catch (e) {
    // fall through — treat as unauthenticated.
    setStatus(`hydrate: ${e.message ?? e}`, "error");
  }
  setStatus("not signed in — register a passkey or sign in above");
  renderPrincipal(undefined);
})();
