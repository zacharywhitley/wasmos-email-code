// examples/auth-local — Vela auth showcase (identity-local).
//
// End-to-end demo of the @vela/identity-local provider talking to the
// axum backend at crates/identity-local/examples/auth_local_server.rs.
//
// Wiring:
//   - installAuth({ provider: { identity: local, authorization: dev } })
//   - hydrate on load via `identity.currentPrincipal()` (the provider
//     drives `GET /identity/local/current` inside `hydrate()`).
//   - Register / login forms POST to /identity/local/{register,login}.
//   - Logout POSTs to /identity/local/logout.
//   - The "protected" button hits GET /demo/protected — the server
//     enforces via the wasmos_auth::require! macro.
//   - The "vela dev --as alice" button hits POST /demo/dev-login-as/alice,
//     the identity_local::dev_login short-circuit exposed on this
//     example server.

import { installAuth, useAuth, updatePrincipal } from "@wasmos/auth";
import { createDevProvider } from "@vela/authz-dev";
import { createLocalProvider } from "@vela/identity-local";

const status = document.getElementById("status");
const unauthPanel = document.getElementById("unauth-panel");
const authPanel = document.getElementById("auth-panel");
const principalJson = document.getElementById("principal-json");
const protectedOut = document.getElementById("protected-response");

const identity = createLocalProvider({
  // Same origin — Vite proxies /identity/* to the axum backend.
  baseUrl: "",
  credentials: "same-origin",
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

document
  .getElementById("login-form")
  .addEventListener("submit", async (ev) => {
    ev.preventDefault();
    const username = document.getElementById("login-username").value;
    const password = document.getElementById("login-password").value;
    setStatus("signing in…");
    const req = {
      method: "password",
      payload: Array.from(
        new TextEncoder().encode(JSON.stringify({ username, password })),
      ),
    };
    const r = await identity.authenticate(req);
    if (r.tag === "ok") {
      setStatus(`signed in as ${r.val.id}`);
      renderPrincipal();
    } else {
      setStatus(`sign-in failed: ${r.val.tag} — ${r.val.val ?? ""}`, "error");
    }
  });

document
  .getElementById("register-form")
  .addEventListener("submit", async (ev) => {
    ev.preventDefault();
    const username = document.getElementById("register-username").value;
    const password = document.getElementById("register-password").value;
    setStatus("registering…");
    try {
      const resp = await fetch("/identity/local/register", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ username, password }),
        credentials: "same-origin",
      });
      if (resp.status === 201) {
        setStatus(`user ${username} created; sign in below`);
      } else if (resp.status === 409) {
        setStatus(`user ${username} already exists`, "error");
      } else if (resp.status === 404) {
        setStatus("register is disabled (dev_mode = false)", "error");
      } else {
        setStatus(`register failed: HTTP ${resp.status}`, "error");
      }
    } catch (e) {
      setStatus(`register failed: ${e.message ?? e}`, "error");
    }
  });

document
  .getElementById("dev-login")
  .addEventListener("click", async () => {
    setStatus("running vela dev --as alice…");
    try {
      const resp = await fetch("/demo/dev-login-as/alice", {
        method: "POST",
        credentials: "same-origin",
      });
      if (!resp.ok) {
        setStatus(`dev-login failed: HTTP ${resp.status}`, "error");
        return;
      }
      // Hydrate the client-side cache; the server just set the session
      // cookie, so /identity/local/current now returns the principal.
      const p = await identity.hydrate();
      if (p) {
        setStatus(`dev-login: signed in as ${p.id}`);
        renderPrincipal();
      } else {
        setStatus("dev-login set cookie but /current returned no principal", "error");
      }
    } catch (e) {
      setStatus(`dev-login failed: ${e.message ?? e}`, "error");
    }
  });

document
  .getElementById("btn-protected")
  .addEventListener("click", async () => {
    setStatus("calling /demo/protected…");
    try {
      const resp = await fetch("/demo/protected", {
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
      setStatus(`logout failed: ${r.val.tag} — ${r.val.val ?? ""}`, "error");
      // Even on failure we clear the client — the intent was "log out".
      renderPrincipal();
    }
  });

// Hydrate on boot. If a session cookie already exists (e.g. because
// the browser was previously signed in), we start on the authenticated
// panel; otherwise the login form.
(async () => {
  setStatus("hydrating…");
  const p = await identity.hydrate();
  useAuth(); // touch the runtime so the subscribe channel is warm
  if (p) {
    setStatus(`resumed session for ${p.id}`);
  } else {
    setStatus("not signed in — pick a flow above");
  }
  renderPrincipal();
})();
