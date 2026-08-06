// The @vela/identity-oidc IdentityProvider implementation.
//
// # Why this file is small
//
// OpenID Connect is a REDIRECT flow. The browser leaves the page,
// authenticates at the OP, and lands back on
// `/identity/oidc/{provider}/callback`. All of the real work — PKCE
// generation, state stashing, id_token verification, session mint —
// happens in the sibling Rust crate `identity-oidc` on the server
// side (per D-015 §"Enforcement at every boundary": the wire-level
// check is server-side; a browser-side "allow" is presentational
// only). This JS package's job is:
//
// - Kick off the redirect. `authenticate({method:"oidc", payload:{provider}})`
//   navigates the browser to `/identity/oidc/{provider}/authorize`.
// - Read the current principal AFTER the callback populated the
//   session cookie. `currentPrincipal()` returns the value the
//   application seeded into `@wasmos/auth` after page load — the
//   session cookie set by the callback is picked up on the next
//   fetch to a protected endpoint, and the app calls
//   `updatePrincipal(...)` from `@wasmos/auth` with the shape it
//   read from the response.
// - Provide a `logout()` that POSTs `/identity/oidc/logout` and
//   clears the local cache.
//
// # Browser-lifecycle constraint
//
// `authenticate` returns a `Promise<never>` — the page unloads
// during the redirect and never resolves. Callers MUST NOT `await`
// it in a "then react" pattern; the "then" runs in a NEW page load
// after the callback lands. This shape mirrors the industry-standard
// "OIDC in a browser" contract (`oidc-client-ts`, `@auth0/auth0-spa-js`,
// …); it's not a quirk of Vela.

import type {
  AuthError,
  AuthRequest,
  IdentityProvider,
  Principal,
} from "@wasmos/auth";
import { getPrincipal, updatePrincipal } from "@wasmos/auth";

/**
 * Payload for `authenticate({method:"oidc", ...})`. The `provider`
 * name matches the short OP name the server registered — Vela's
 * routes dispatch on `/identity/oidc/{provider}/authorize`, so this
 * value is caller-facing.
 */
export interface OidcAuthPayload {
  /** Short OP key registered with the server-side registry. */
  provider: string;
  /** Optional post-callback redirect target. Falls back to the app
   * root (`/`). Same-origin only — the server refuses off-site
   * redirects. */
  returnTo?: string;
}

/**
 * Options passed to [`createOidcProvider`]. All fields have safe
 * defaults; a caller building against the default Vela `install_oidc`
 * mount can construct with `{}`.
 */
export interface OidcProviderOptions {
  /** Where the server mounted the `identity-oidc` routes. Defaults
   * to `/identity/oidc` (matching `install_oidc`'s nest path). */
  baseUrl?: string;
  /**
   * Endpoint that returns the current principal as JSON. When
   * `currentPrincipal()` is called and the cache is cold, the
   * provider optionally hits this endpoint to populate the seed. If
   * unset, `currentPrincipal()` returns whatever the app already
   * seeded via `@wasmos/auth`'s `updatePrincipal` — no network I/O
   * (per the WIT contract that `current-principal` MUST NOT drive
   * I/O).
   */
  principalUrl?: string;
  /** Optional fetch impl override (tests). Defaults to `globalThis.fetch`. */
  fetchImpl?: typeof fetch;
  /**
   * Optional navigate impl override (tests). Defaults to a
   * `window.location.assign` call. Test envs pass a spy.
   */
  navigate?: (url: string) => void;
}

/**
 * OIDC identity provider. Implements the `@wasmos/auth`
 * `IdentityProvider` contract; drop it into an
 * `installAuth({ provider: { identity: <this>, authorization: … } })`
 * bundle.
 */
export interface OidcIdentityProvider extends IdentityProvider {
  /** Trigger an OIDC login for `provider`. Same as calling
   * `authenticate({ method: "oidc", payload: encodePayload({ provider }) })`
   * but skips the payload-round-trip. Returns `Promise<never>`
   * because the page navigates. */
  loginWith(payload: OidcAuthPayload): Promise<never>;
}

/**
 * Build the JS-side OIDC identity provider.
 */
export function createOidcProvider(
  opts: OidcProviderOptions = {},
): OidcIdentityProvider {
  const baseUrl = trimTrailingSlash(opts.baseUrl ?? "/identity/oidc");
  const fetchFn = opts.fetchImpl ?? ((...args) => globalThis.fetch(...args));
  const navigate =
    opts.navigate ??
    ((url: string) => {
      // `window.location.assign` participates in the browser
      // back-forward stack; the app can navigate back to the
      // pre-login page. Use `.replace` if the app wants to erase
      // the intermediate step from history.
      window.location.assign(url);
    });

  async function authenticate(
    request: AuthRequest,
  ): Promise<{ tag: "ok"; val: Principal } | { tag: "err"; val: AuthError }> {
    if (request.method !== "oidc" && request.method !== "oidc-authorization-code") {
      return {
        tag: "err",
        val: { tag: "unsupported-method", val: `identity-oidc handles method "oidc"; got ${JSON.stringify(request.method)}` },
      };
    }
    let payload: OidcAuthPayload;
    try {
      payload = decodePayload(request.payload);
    } catch (e) {
      return {
        tag: "err",
        val: {
          tag: "invalid-credentials",
          val: `identity-oidc payload could not be decoded: ${(e as Error).message}`,
        },
      };
    }
    // Navigate away. In real browsers the promise below never resolves
    // because the page unloads first; in tests the navigate spy is
    // synchronous so we return an "err" that signals the flow did
    // start — the test asserts on the navigate call, not on the
    // return value.
    await loginWith(payload);
    // Unreachable in a real browser; kept for type coverage.
    return {
      tag: "err",
      val: {
        tag: "internal",
        val: "identity-oidc: navigate returned control (test env?)",
      },
    };
  }

  async function loginWith(payload: OidcAuthPayload): Promise<never> {
    const target = buildAuthorizeUrl(baseUrl, payload);
    navigate(target);
    // eslint-disable-next-line @typescript-eslint/no-empty-function
    return new Promise<never>(() => {});
  }

  function currentPrincipal(): Principal | undefined {
    // Per the WIT `identity.current-principal` contract, this MUST
    // NOT drive I/O. Read the value the `@wasmos/auth` runtime
    // already holds. A provider adapter that WANTS to trigger a
    // fresh fetch calls `refresh()` explicitly.
    return getPrincipal();
  }

  async function refresh(): Promise<
    { tag: "ok"; val: Principal } | { tag: "err"; val: AuthError }
  > {
    // The server-side session middleware auto-renews the session
    // cookie's expiry on each hit; a JS-driven "refresh" only needs
    // to re-read the seeded principal if the caller supplied a
    // `principalUrl`. Otherwise this is a no-op that echoes the
    // cached value.
    if (!opts.principalUrl) {
      const p = getPrincipal();
      if (!p) {
        return { tag: "err", val: { tag: "not-authenticated" } };
      }
      return { tag: "ok", val: p };
    }
    try {
      const resp = await fetchFn(opts.principalUrl, {
        credentials: "same-origin",
      });
      if (resp.status === 401) {
        updatePrincipal(undefined);
        return { tag: "err", val: { tag: "not-authenticated" } };
      }
      if (!resp.ok) {
        return {
          tag: "err",
          val: {
            tag: "provider-unavailable",
            val: `${opts.principalUrl} returned ${resp.status}`,
          },
        };
      }
      const val = (await resp.json()) as Principal;
      updatePrincipal(val);
      return { tag: "ok", val };
    } catch (e) {
      return {
        tag: "err",
        val: {
          tag: "provider-unavailable",
          val: `identity-oidc refresh failed: ${(e as Error).message}`,
        },
      };
    }
  }

  async function logout(): Promise<
    { tag: "ok" } | { tag: "err"; val: AuthError }
  > {
    try {
      const resp = await fetchFn(`${baseUrl}/logout`, {
        method: "POST",
        credentials: "same-origin",
      });
      // Server returns 204 on success. Even on a non-204 response
      // we clear the client-side cache — the local user's intent
      // was "sign out".
      updatePrincipal(undefined);
      if (!resp.ok && resp.status !== 204) {
        return {
          tag: "err",
          val: {
            tag: "provider-unavailable",
            val: `${baseUrl}/logout returned ${resp.status}`,
          },
        };
      }
      return { tag: "ok" };
    } catch (e) {
      // Clear the cache even if the network hop failed — the client
      // now sees itself as signed out.
      updatePrincipal(undefined);
      return {
        tag: "err",
        val: {
          tag: "provider-unavailable",
          val: `identity-oidc logout failed: ${(e as Error).message}`,
        },
      };
    }
  }

  return {
    authenticate,
    currentPrincipal,
    refresh,
    logout,
    loginWith,
  };
}

/**
 * Build the `/identity/oidc/{provider}/authorize` URL with an
 * optional `return_to` query. Public so a caller that wants to
 * render a plain `<a href="…">Sign in with X</a>` link (rather than
 * going through the JS provider) can call it directly.
 */
export function buildAuthorizeUrl(
  baseUrl: string,
  payload: OidcAuthPayload,
): string {
  const base = trimTrailingSlash(baseUrl);
  const provider = encodeURIComponent(payload.provider);
  const q = payload.returnTo
    ? `?return_to=${encodeURIComponent(payload.returnTo)}`
    : "";
  return `${base}/${provider}/authorize${q}`;
}

/**
 * Encode an [`OidcAuthPayload`] to bytes for the `AuthRequest.payload`
 * field. Callers that build `AuthRequest` themselves use this to
 * round-trip through the provider-neutral WIT record.
 */
export function encodePayload(p: OidcAuthPayload): number[] {
  const text = JSON.stringify(p);
  return Array.from(new TextEncoder().encode(text));
}

function decodePayload(bytes: number[] | Uint8Array): OidcAuthPayload {
  const buf = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
  const text = new TextDecoder().decode(buf);
  const val = JSON.parse(text) as Partial<OidcAuthPayload>;
  if (typeof val.provider !== "string" || val.provider.length === 0) {
    throw new Error("payload missing `provider`");
  }
  return { provider: val.provider, returnTo: val.returnTo };
}

function trimTrailingSlash(s: string): string {
  return s.endsWith("/") ? s.slice(0, -1) : s;
}
