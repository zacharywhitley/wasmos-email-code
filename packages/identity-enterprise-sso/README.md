# `@vela/identity-enterprise-sso`

Browser-side identity provider for SAML 2.0 enterprise SSO. Peer of `@vela/identity-local` / `@vela/identity-passkeys` / `@vela/identity-oidc`; plugs into `@wasmos/auth`'s `IdentityProvider` contract.

Server side lives in [`crates/identity-enterprise-sso`](../../crates/identity-enterprise-sso/README.md) — this package is the thin browser adapter.

## What it does

- **`authenticate({method: "saml", payload: {provider: "okta"}})`** — full-page navigation to `/identity/saml/okta/login`. SAML SSO is a browser-navigation flow (not a fetch); the redirect goes to the IdP, the IdP posts a signed assertion back to the SP's ACS route, the Rust router mints the wasmos-auth session cookie, and the browser lands on `/` (or wherever the app configured).
- **`currentPrincipal()`** — reads the current principal from a `<script type="application/json" id="__vela_principal__">` tag the SP-side template injects on each page render.
- **`refresh()`** — SAML has no OIDC-style refresh token; returns the seeded principal (or `not-authenticated`).
- **`logout()`** — POSTs `/identity/saml/logout` for the plain server-side session clear. IdP-initiated SLO is triggered by the IdP, not by this method — see the two logout modes below.

## Two logout modes, side by side

| Mode | Who initiates | What this package does |
|------|--------------|------------------------|
| **Local logout** | The app (user clicks "Sign out") | `logout()` POSTs `/identity/saml/logout`; server clears the wasmos-auth session and expires the cookie. **The IdP session survives** — the user is still signed into the IdP dashboard and would be silently re-authenticated by the next click of "Sign in with SSO". |
| **IdP-initiated SLO** | The IdP (user clicks "Sign out of all applications" in the IdP dashboard) | The IdP posts a signed `LogoutRequest` to this SP's `/slo` endpoint; the Rust router tears down the local session, expires the cookie, and returns a signed `LogoutResponse` on the same binding. When the IdP redirects the browser back to your app, set `enableSlo: true` on the provider and the JS side reacts to the `?slo-initiated=1` marker by clearing any cached principal so the very next `currentPrincipal()` returns `undefined`. |

**SP-initiated SLO** (SP kicks off the LogoutRequest so the IdP also ends the session) is a separate follow-up on the Rust side. The `saml-rs::Sp::start_slo` primitive is available today via the crate's public `SamlProvider::sp` handle; a dedicated `/slo/init` axum route is deferred.

## Wire

```ts
import { installAuth } from "@wasmos/auth";
import { createSamlProvider } from "@vela/identity-enterprise-sso";
import { createDevProvider } from "@vela/authz-dev";

installAuth({
  provider: {
    identity: createSamlProvider({
      enableSlo: true, // reacts to `?slo-initiated=1` on the URL
    }),
    authorization: createDevProvider(),
  },
});

// Login — a top-level navigation to /identity/saml/okta/login
document.querySelector("#sign-in").addEventListener("click", () => {
  useAuth().authenticate({
    method: "saml",
    payload: Array.from(
      new TextEncoder().encode(JSON.stringify({ provider: "okta" })),
    ),
  });
});
```

## Options

| Option | Default | Purpose |
|--------|---------|---------|
| `baseUrl` | `"/identity/saml"` | URL prefix the Rust `install_saml` router mounted under. |
| `principalTagId` | `"__vela_principal__"` | `id` of the `<script type="application/json">` tag the SP-side template seeds. |
| `enableSlo` | `false` | Reacts to the SLO-initiated marker on the current URL — see the two-logout-modes table above. |
| `sloInitiatedQueryParam` | `"slo-initiated"` | Query-string flag the SP stamps on the post-logout redirect to signal an IdP-initiated logout completed. |

## Tests

`pnpm -F @vela/identity-enterprise-sso test` — 22 tests (happy path + payload validation + principal seeding + SLO-marker handling).

## References

- [D-015 — Authentication, authorization, and capability model as first-class Vela architecture](../../docs/decisions.md#d-015)
- [`crates/identity-enterprise-sso` README](../../crates/identity-enterprise-sso/README.md) — the server side of the same flow.
