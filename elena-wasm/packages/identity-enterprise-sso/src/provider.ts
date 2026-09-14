// SAML enterprise-SSO identity provider — the JS side.
//
// SAML SSO is a browser-navigation flow, NOT a fetch: the user's UA
// must POST/GET across the SP↔IdP boundary carrying cookies the SP
// set on the login redirect. A background fetch would drop the
// third-party cookie context and defeat the whole handshake.
//
// So `authenticate({method: "saml", payload: {provider}})` triggers a
// full-page navigation to `/identity/saml/{provider}/login`. The
// browser follows the redirect to the IdP, the user completes the
// challenge there, and the IdP POSTs a signed `SAMLResponse` back to
// the SP's ACS route. The Rust `install_saml` router mints the
// wasmos-auth session cookie + a jwt-bridge token, then redirects the
// browser to the post-login URL (default `/`).
//
// This is the same redirect-flow constraint the `@vela/identity-oidc`
// package (PR 5) documents — both providers are browser-navigation
// flows for the same reason (session cookies must be settable on the
// SP's origin as part of the top-level navigation).
//
// After the redirect, `currentPrincipal()` reads the state the runtime
// seeded from a `<script type="application/json" id="__vela_principal__">`
// tag the SP-side template injects (or `undefined` when the caller
// isn't authenticated). That's the same seeding contract the OIDC and
// passkeys providers use.
//
// `logout()` supports two modes side by side:
//   - `logout()` / `logout({ global: false })` — the local-only path.
//     POSTs `/identity/saml/logout`; the Rust router clears the local
//     wasmos-auth session and expires `vela.sid`. The IdP session
//     survives — the user is still signed in at the IdP dashboard.
//     Default behavior; existing callers keep their existing shape.
//   - `logout({ global: true })` — the SP-initiated SLO path (D-015
//     landing 2026-08-08). POSTs `/identity/saml/{provider}/slo/init`
//     to the Rust router; the router immediately revokes the local
//     session (the user experiences "logged out" instantly), mints a
//     signed `LogoutRequest`, records the outstanding correlation
//     entry, and returns a JSON envelope carrying an auto-submit
//     HTML form + form fields + action URL. The JS side navigates
//     the browser to that form, the IdP finishes SLO, and the IdP
//     posts a signed `LogoutResponse` back to the SP's `/slo` route
//     (which correlates via `InResponseTo`). If the SP-init POST
//     fails (network / non-2xx / no provider configured), we FALL
//     BACK to the local-only path — the user's intent was "sign out",
//     so the local session is torn down regardless.
//
// **IdP-initiated SLO** shipped 2026-08-08 on the Rust side (D-015
// follow-up). When the IdP posts a signed `LogoutRequest` to the SP's
// `/slo` endpoint the Rust router tears down the wasmos-auth session,
// expires the `vela.sid` cookie, and returns a signed
// `LogoutResponse` — either as an auto-submit POST form that carries
// the browser back to the IdP's SLO endpoint (POST binding) or as a
// 302 (Redirect binding).
//
// The JS side of the flow: the auto-submit form is a top-level
// navigation the browser follows on its own. When the round-trip
// finishes and the browser lands back on our app, the SP-side URL
// carries `?slo-initiated=1` (a tag the Rust router can be
// configured to append via its `respond_slo` RelayState, or the
// caller's post-logout template can add — see the crate README's
// "Two SLO directions" section). This module's
// [`checkForIdpInitiatedLogout`] helper watches for that query
// parameter and clears any cached principal state so
// `currentPrincipal()` returns `undefined` on the very next call —
// before a downstream `<script id="__vela_principal__">` tag has a
// chance to re-seed a stale value.

import type { IdentityProvider } from "@wasmos/auth";
import type { AuthError, AuthRequest, Principal } from "@wasmos/auth";

/** Options passed to [`createSamlProvider`]. */
export interface SamlProviderOptions {
  /**
   * The URL prefix the Rust `install_saml` router installed under.
   * Defaults to `"/identity/saml"` — the value hardcoded in the Rust
   * side's route registration. Overridable so a caller running the
   * SP under a subpath (`/app/identity/saml`) can wire it.
   */
  baseUrl?: string;
  /**
   * `id` of the `<script type="application/json">` tag the SP-side
   * template injects the current principal into. Defaults to
   * `"__vela_principal__"` — the string every Vela identity adapter
   * agrees on.
   */
  principalTagId?: string;
  /**
   * Enable IdP-initiated Single Logout wiring. Server-side support
   * shipped 2026-08-08 (see the file-level docs). When `true`:
   *
   * - the SP-side `/slo` endpoint is wired (server-side), and
   *   [`checkForIdpInitiatedLogout`] runs on every
   *   [`currentPrincipal`] / [`refresh`] call, clearing the cached
   *   principal when the URL carries the SLO-initiated marker.
   * - `logout({ global: true })` becomes a supported call — it POSTs
   *   `/identity/saml/{samlProvider}/slo/init` (server-side landed
   *   2026-08-08) and navigates the browser to the auto-submit form
   *   the router returns.
   *
   * Default `false` — callers who haven't turned on the Rust-side
   * `SamlConfig::with_slo_url` should leave this off so the query
   * param check doesn't run on unrelated apps.
   */
  enableSlo?: boolean;
  /**
   * Name of the URL query parameter the Rust SLO handler stamps on
   * the post-logout redirect target. Defaults to `"slo-initiated"`
   * — matches the string the crate README documents.
   */
  sloInitiatedQueryParam?: string;
  /**
   * Short provider tag (peer of `SamlProviderOptions.baseUrl`) —
   * used ONLY by `logout({ global: true })` to target the SP-side
   * SLO init route, `/identity/saml/{samlProvider}/slo/init`.
   *
   * Global logout is a fixed-target flow: at the moment the user
   * clicks "sign out globally" we already know which IdP their
   * session is against (there's exactly one). Requiring the caller
   * to name it once at provider construction keeps `logout()`
   * argument-free at call time — no need to thread the provider name
   * through every button handler.
   *
   * `undefined` = SP-initiated global logout is not wired; a
   * `logout({ global: true })` call falls back to the local-only
   * path (with a warning) so the caller's UX still ends the user's
   * local session cleanly. Set this whenever `enableSlo` is `true`.
   */
  samlProvider?: string;
}

/**
 * Options passed to [`IdentityProvider.logout`]. The interface
 * shape in `@wasmos/auth` types `logout` as zero-argument, but TS
 * accepts an implementation that adds optional parameters — callers
 * that pass an options bag get the new behavior, callers that don't
 * keep the existing shape.
 */
export interface SamlLogoutOptions {
  /**
   * `false` (default) = local-only session teardown. POSTs to
   * `/identity/saml/logout`; the IdP session survives. Existing
   * behavior; existing callers keep it.
   *
   * `true` = SP-initiated Single Logout. POSTs to
   * `/identity/saml/{samlProvider}/slo/init` and navigates the
   * browser to the auto-submit form the Rust router returns. Requires
   * `enableSlo: true` + `samlProvider` set at provider construction.
   * If either is missing (or the network hop fails), falls back to
   * local-only and returns `{ tag: "err", val: { tag: "internal",
   * val: "SLO fallback: ..." } }` — the local session is still torn
   * down but the caller learns SLO didn't finish.
   */
  global?: boolean;
}

/**
 * Return shape from the Rust `/slo/init` route. Mirrors the
 * `SloInitResponseBody` on the Rust side (see `crates/identity-
 * enterprise-sso/src/routes.rs`).
 */
export interface SamlSloInitResponse {
  binding: "post" | "redirect";
  action_url: string;
  request_id: string;
  form_fields: Array<{ name: string; value: string }>;
  auto_submit_html: string | null;
}

/**
 * The payload shape `authenticate` expects for the `"saml"` method.
 * `provider` is the same short caller-chosen tag the Rust routes
 * install under (`/identity/saml/{provider}/…`).
 */
export interface SamlAuthPayload {
  provider: string;
}

/**
 * Build a SAML identity provider. Instances are cheap; typical setup
 * is one per app at boot:
 *
 * ```ts
 * import { installAuth } from "@wasmos/auth";
 * import { createSamlProvider } from "@vela/identity-enterprise-sso";
 * import { createDevProvider } from "@vela/authz-dev";
 *
 * installAuth({
 *   provider: {
 *     identity: createSamlProvider(),
 *     authorization: createDevProvider(),
 *   },
 * });
 * ```
 *
 * Then wire a login button:
 *
 * ```ts
 * const identity = useAuth();
 * onClick(() => identity.authenticate({
 *   method: "saml",
 *   payload: new TextEncoder().encode(JSON.stringify({ provider: "okta" })),
 * }));
 * ```
 */
export function createSamlProvider(
  options: SamlProviderOptions = {},
): IdentityProvider {
  const baseUrl = (options.baseUrl ?? "/identity/saml").replace(/\/+$/, "");
  const tagId = options.principalTagId ?? "__vela_principal__";
  const enableSlo = options.enableSlo ?? false;
  const sloQueryParam = options.sloInitiatedQueryParam ?? "slo-initiated";
  const samlProvider = options.samlProvider;
  // Collapses concurrent `logout` calls into one — the first click
  // starts the SP-init POST, subsequent clicks await the same
  // promise. Resets to null on completion so a retry after a failure
  // is still possible.
  let logoutInFlight: Promise<
    { tag: "ok" } | { tag: "err"; val: AuthError }
  > | null = null;
  // When the SLO round-trip lands us back on the app, we set this
  // flag on the module state so `currentPrincipal()` returns
  // undefined even if a stale `<script id="__vela_principal__">` tag
  // is still in the DOM (the SP-side template will render
  // `not-authenticated` on the next full page load, but the current
  // in-flight app may still hold the pre-logout DOM). One-shot: the
  // flag flips true when `checkForIdpInitiatedLogout` fires and stays
  // true for the lifetime of this provider instance — the next full
  // page load rebuilds the provider anyway.
  let idpInitiatedLogoutSeen = false;

  /** Look for the SLO-initiated marker on the current URL. */
  function checkForIdpInitiatedLogout(): void {
    if (!enableSlo) return;
    if (typeof window === "undefined") return;
    const q = window.location?.search;
    if (typeof q !== "string" || q.length === 0) return;
    const params = new URLSearchParams(q);
    if (params.has(sloQueryParam)) {
      idpInitiatedLogoutSeen = true;
    }
  }

  return {
    async authenticate(request: AuthRequest) {
      if (request.method !== "saml") {
        return {
          tag: "err" as const,
          val: {
            tag: "unsupported-method" as const,
            val: `expected method=\"saml\"; got ${JSON.stringify(request.method)}`,
          } as AuthError,
        };
      }

      // Decode the payload: the caller packs `{provider: string}` as
      // JSON, matching the `AuthRequest.payload` conventions in the
      // WIT contract (`list<u8>` = opaque bytes, decoded by the
      // provider SDK). See identity.wit#auth-request.
      let payload: SamlAuthPayload;
      try {
        payload = decodePayload(request.payload);
      } catch (e) {
        return {
          tag: "err" as const,
          val: {
            tag: "invalid-credentials" as const,
            val: `payload decode failed: ${asMessage(e)}`,
          } as AuthError,
        };
      }
      if (!payload.provider || typeof payload.provider !== "string") {
        return {
          tag: "err" as const,
          val: {
            tag: "invalid-credentials" as const,
            val: "payload.provider is required and must be a non-empty string",
          } as AuthError,
        };
      }

      // Redirect-flow constraint: assign to `window.location.href`.
      // Never return — the browser is about to navigate away.
      const url = `${baseUrl}/${encodeURIComponent(payload.provider)}/login`;
      navigate(url);

      // Give the caller a shaped "in flight" response back. In
      // practice control never reaches here because the navigation
      // above starts before the `await` unblocks — but the shape must
      // satisfy the IdentityProvider contract on synchronous test
      // harnesses that stub `window.location.href`.
      return {
        tag: "err" as const,
        val: {
          tag: "internal" as const,
          val: "SAML flow triggered — control returned to browser navigation",
        } as AuthError,
      };
    },

    currentPrincipal() {
      checkForIdpInitiatedLogout();
      if (idpInitiatedLogoutSeen) return undefined;
      return readSeededPrincipal(tagId);
    },

    async refresh() {
      // SAML sessions refresh by re-authenticating; there's no
      // OIDC-style refresh token. Return the currently-seeded
      // principal (or `not-authenticated`) — callers that need a
      // fresh assertion drive `authenticate` again.
      checkForIdpInitiatedLogout();
      if (idpInitiatedLogoutSeen) {
        return {
          tag: "err" as const,
          val: { tag: "not-authenticated" as const } as AuthError,
        };
      }
      const p = readSeededPrincipal(tagId);
      if (p) return { tag: "ok" as const, val: p };
      return {
        tag: "err" as const,
        val: { tag: "not-authenticated" as const } as AuthError,
      };
    },

    async logout(logoutOptions?: SamlLogoutOptions) {
      // Concurrent-call collapse — a double-click on "sign out"
      // fires two calls; both await the same in-flight promise.
      if (logoutInFlight) return logoutInFlight;
      const promise = performLogout(logoutOptions);
      logoutInFlight = promise;
      try {
        return await promise;
      } finally {
        logoutInFlight = null;
      }
    },
  };

  // -------------------------------------------------------------------
  // Logout implementation — extracted so the provider closure can
  // wrap it in the in-flight guard above.
  // -------------------------------------------------------------------

  async function performLogout(
    logoutOptions?: SamlLogoutOptions,
  ): Promise<{ tag: "ok" } | { tag: "err"; val: AuthError }> {
    const global = logoutOptions?.global === true;
    if (!global) {
      return performLocalLogout();
    }

    // Global (SP-initiated) SLO. Requires wiring at construction —
    // fall back to local-only with a warning if either is missing.
    if (!enableSlo || !samlProvider) {
      const local = await performLocalLogout();
      if (local.tag === "err") return local;
      return {
        tag: "err" as const,
        val: {
          tag: "internal" as const,
          val:
            "SLO fallback: global logout requires enableSlo: true + samlProvider set; falling back to local-only",
        } as AuthError,
      };
    }

    // Fire the SP-init POST.
    let init: SamlSloInitResponse;
    try {
      const resp = await fetch(
        `${baseUrl}/${encodeURIComponent(samlProvider)}/slo/init`,
        {
          method: "POST",
          credentials: "include",
        },
      );
      if (!resp.ok) {
        // Server rejected — no session, provider not configured,
        // etc. Fall back to local-only so the user's local session
        // still clears; surface the SLO failure to the caller.
        const local = await performLocalLogout();
        if (local.tag === "err") return local;
        return {
          tag: "err" as const,
          val: {
            tag: "internal" as const,
            val: `SLO fallback: /slo/init returned HTTP ${resp.status}`,
          } as AuthError,
        };
      }
      init = (await resp.json()) as SamlSloInitResponse;
    } catch (e) {
      // Network failure — local session must still be torn down.
      // The Rust /slo/init handler tears down IMMEDIATELY on receive,
      // but we can't tell whether the request reached the server, so
      // we fire the local logout defensively.
      const local = await performLocalLogout();
      if (local.tag === "err") return local;
      return {
        tag: "err" as const,
        val: {
          tag: "provider-unavailable" as const,
          val: `SLO fallback: /slo/init network failure: ${asMessage(e)}`,
        } as AuthError,
      };
    }

    // Bail out if the shape is malformed — same fail-open pattern.
    if (
      typeof init.action_url !== "string" ||
      init.action_url.length === 0
    ) {
      return {
        tag: "err" as const,
        val: {
          tag: "internal" as const,
          val: "SLO fallback: /slo/init returned malformed envelope",
        } as AuthError,
      };
    }

    // Navigate the browser to the IdP's SLO endpoint. Prefer the
    // auto-submit HTML (POST binding) — the Rust router already
    // rendered a form the browser can submit inline. When it's
    // present we `document.open() + document.write()` it into the
    // current window, which triggers the auto-submit and hands the
    // browser off to the IdP.
    if (init.binding === "post" && init.auto_submit_html) {
      writeAutoSubmitHtml(init.auto_submit_html);
      return { tag: "ok" as const };
    }
    // Redirect binding — action_url already carries the SAMLRequest
    // query string; just navigate.
    if (init.binding === "redirect") {
      navigate(init.action_url);
      return { tag: "ok" as const };
    }
    // Unknown binding — fall through to local-only with a warning.
    return {
      tag: "err" as const,
      val: {
        tag: "internal" as const,
        val: `SLO fallback: /slo/init returned unsupported binding ${JSON.stringify(init.binding)}`,
      } as AuthError,
    };
  }

  async function performLocalLogout(): Promise<
    { tag: "ok" } | { tag: "err"; val: AuthError }
  > {
    try {
      const resp = await fetch(`${baseUrl}/logout`, {
        method: "POST",
        credentials: "include",
      });
      if (!resp.ok && resp.status !== 204) {
        return {
          tag: "err" as const,
          val: {
            tag: "internal" as const,
            val: `logout POST failed: HTTP ${resp.status}`,
          } as AuthError,
        };
      }
      return { tag: "ok" as const };
    } catch (e) {
      return {
        tag: "err" as const,
        val: {
          tag: "provider-unavailable" as const,
          val: `logout POST failed: ${asMessage(e)}`,
        } as AuthError,
      };
    }
  }
}

// ---------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------

/**
 * Decode `AuthRequest.payload` (opaque bytes per the WIT contract —
 * `list<u8>` maps to `number[]` in the generated JS bindings) into a
 * typed [`SamlAuthPayload`]. Callers pack JSON.
 */
function decodePayload(bytes: number[]): SamlAuthPayload {
  const buf = new Uint8Array(bytes);
  const text = new TextDecoder().decode(buf);
  const parsed: unknown = JSON.parse(text);
  if (
    typeof parsed !== "object" ||
    parsed === null ||
    typeof (parsed as { provider: unknown }).provider !== "string"
  ) {
    throw new Error("payload must be JSON of shape {provider: string}");
  }
  return parsed as SamlAuthPayload;
}

/**
 * Read the principal the SP-side template seeded. Returns
 * `undefined` when the tag isn't present, is empty, or fails to
 * parse — the same fail-closed contract the other identity
 * adapters follow.
 *
 * The tag payload shape mirrors `@wasmos/protocol/auth`'s
 * `Principal`:
 *
 * ```html
 * <script type="application/json" id="__vela_principal__">
 *   {"id":"alice@example.com","kind":{"tag":"human-user"},
 *    "issuer":"saml:https://idp.example.com/metadata",
 *    "claims":[{"uri":"https://schemas.vela.dev/email","value":"alice@example.com"}]}
 * </script>
 * ```
 */
function readSeededPrincipal(tagId: string): Principal | undefined {
  if (typeof document === "undefined") return undefined;
  const el = document.getElementById(tagId);
  if (!el || el.tagName !== "SCRIPT" || el.textContent === null) {
    return undefined;
  }
  try {
    const raw = el.textContent.trim();
    if (raw.length === 0) return undefined;
    return JSON.parse(raw) as Principal;
  } catch {
    return undefined;
  }
}

/** Extracted so tests can stub `window.location.href`. */
function navigate(url: string): void {
  if (typeof window === "undefined") return;
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  const loc: any = window.location;
  if (typeof loc?.assign === "function") {
    loc.assign(url);
    return;
  }
  loc.href = url;
}

/**
 * Write an auto-submit HTML page into the current window. The Rust
 * `/slo/init` route already rendered a `<form>` + `onload` submit
 * script; loading it into the browser lets the browser take over —
 * one navigation to the IdP's SLO endpoint via POST, no JS mediation
 * of the SAML payload.
 *
 * Extracted so tests can stub the DOM write.
 */
function writeAutoSubmitHtml(html: string): void {
  if (typeof document === "undefined") return;
  // Prefer `document.open() + write() + close()` — the classic
  // "replace the current page" idiom that fires the form's onload.
  try {
    document.open();
    document.write(html);
    document.close();
  } catch {
    // fall through — the failure mode is that the browser stays on
    // the current page. The caller's local session is already gone
    // (revoked at /slo/init receive on the server side), so the UX
    // is graceful even if the IdP hop can't be triggered.
  }
}

function asMessage(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}
