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
// `logout()` POSTs to `/identity/saml/logout` — server-side session
// clear. IdP-side Single Logout (SLO) is optional per the PR-6 brief;
// callers that need it set `enableSlo: true` in the constructor and
// the logout POST is redirected to the IdP's SLO endpoint by the Rust
// side (currently a TODO — see the ACS route's docs).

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
   * Enable IdP-side Single Logout on `logout()`. Server-side support
   * lands in a follow-up; today the flag is a no-op above the plain
   * session-clear POST. Kept in the shape so a caller wiring against
   * an SLO-capable IdP doesn't need to re-open this contract when
   * the server side ships.
   */
  enableSlo?: boolean;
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
  // `enableSlo` is currently a documented-but-inert flag — see the
  // file-level docs for the follow-up work.
  const _slo = options.enableSlo ?? false;
  void _slo;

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
      return readSeededPrincipal(tagId);
    },

    async refresh() {
      // SAML sessions refresh by re-authenticating; there's no
      // OIDC-style refresh token. Return the currently-seeded
      // principal (or `not-authenticated`) — callers that need a
      // fresh assertion drive `authenticate` again.
      const p = readSeededPrincipal(tagId);
      if (p) return { tag: "ok" as const, val: p };
      return {
        tag: "err" as const,
        val: { tag: "not-authenticated" as const } as AuthError,
      };
    },

    async logout() {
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
    },
  };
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

function asMessage(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}
