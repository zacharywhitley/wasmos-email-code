// The @vela/identity-local browser-side adapter.
//
// Talks JSON to the identity-local Rust crate's mounted routes:
//   POST /identity/local/register   (dev-only)
//   POST /identity/local/login
//   POST /identity/local/logout
//   GET  /identity/local/current
//
// Implements the @wasmos/auth `IdentityProvider` contract (mirroring
// wasmos:auth/identity). Cached principal is populated lazily on the
// first `currentPrincipal()` call via a `GET /identity/local/current`
// probe — the returned Promise is the caller's responsibility to
// await through a one-time `hydrate()` call (or via `authenticate()`
// / `refresh()`, both of which update the cache as a side-effect).
//
// The provider takes an injectable `fetch` so tests can drive it
// without a real network round trip. Production wiring uses the
// browser's `globalThis.fetch`.

import type {
  AuthError,
  AuthRequest,
  IdentityProvider,
  Principal,
} from "@wasmos/auth";

/** Options `createLocalProvider` accepts. */
export interface LocalProviderOptions {
  /**
   * Base URL the mounted Rust routes live under. Defaults to the
   * current origin (`""`), which is what a browser served by the same
   * axum server would use.
   *
   * Explicit setting is for cross-origin dev — a Vite dev server on
   * `:5173` calling an axum server on `:8080` sets `"http://localhost:8080"`.
   */
  baseUrl?: string;
  /**
   * Fetch implementation. Defaults to `globalThis.fetch`. Tests
   * inject a stub; production leaves this unset.
   */
  fetchFn?: typeof fetch;
  /**
   * Whether to include credentials on every request. Defaults to
   * `"same-origin"` — session cookies flow to the same origin the
   * page came from. Cross-origin dev needs `"include"` and the
   * server needs to set the right CORS headers.
   */
  credentials?: RequestCredentials;
}

/** The shape `createLocalProvider` returns. Exposes the standard
 * `IdentityProvider` methods plus a `hydrate()` helper the caller
 * awaits at boot to populate the principal cache. */
export interface LocalProvider extends IdentityProvider {
  /**
   * Fetch the current principal from `/identity/local/current` and
   * seed the cache. Callers awaiting this before `installAuth` see
   * `currentPrincipal()` return the fresh value; skipping it means
   * `currentPrincipal()` returns `undefined` until the first
   * `authenticate` / `refresh` completes.
   *
   * Distinct from `refresh()` because `refresh()` requires an
   * authenticated caller (`GET /current` does not). `hydrate` is the
   * page-load entry point; `refresh` is a session-lifetime extender.
   */
  hydrate(): Promise<Principal | undefined>;
}

/**
 * Build a fresh local-identity provider.
 */
export function createLocalProvider(
  opts: LocalProviderOptions = {},
): LocalProvider {
  const baseUrl = opts.baseUrl ?? "";
  const doFetch = opts.fetchFn ?? globalThis.fetch;
  const credentials: RequestCredentials = opts.credentials ?? "same-origin";

  let cache: Principal | undefined;

  async function postJson<Body>(
    path: string,
    body: Body,
  ): Promise<Response> {
    return doFetch(`${baseUrl}${path}`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(body),
      credentials,
    });
  }

  async function getPath(path: string): Promise<Response> {
    return doFetch(`${baseUrl}${path}`, {
      method: "GET",
      credentials,
    });
  }

  /** Parse the `{principal: {...}}` envelope the Rust routes return. */
  async function parsePrincipalEnvelope(
    resp: Response,
  ): Promise<Principal | undefined> {
    if (resp.status === 204) return undefined;
    if (!resp.ok) return undefined;
    const j = (await resp.json()) as { principal?: Principal };
    return j.principal;
  }

  /**
   * Map an HTTP response from `/login` (or a network failure) onto
   * the discriminated-union return shape of `IdentityProvider.authenticate`.
   */
  function mapLoginResponse(
    resp: Response | undefined,
    p: Principal | undefined,
    err?: unknown,
  ):
    | { tag: "ok"; val: Principal }
    | { tag: "err"; val: AuthError } {
    if (err !== undefined) {
      return {
        tag: "err",
        val: {
          tag: "provider-unavailable",
          val: `fetch failed: ${String(err)}`,
        },
      };
    }
    if (!resp) {
      return {
        tag: "err",
        val: {
          tag: "provider-unavailable",
          val: "no response from provider",
        },
      };
    }
    if (resp.status === 401) {
      return {
        tag: "err",
        val: { tag: "invalid-credentials", val: "invalid credentials" },
      };
    }
    if (resp.status === 400) {
      return {
        tag: "err",
        val: { tag: "invalid-credentials", val: "malformed request" },
      };
    }
    if (!resp.ok) {
      return {
        tag: "err",
        val: {
          tag: "internal",
          val: `server returned ${resp.status}`,
        },
      };
    }
    if (!p) {
      return {
        tag: "err",
        val: {
          tag: "internal",
          val: "server response missing principal",
        },
      };
    }
    return { tag: "ok", val: p };
  }

  const provider: LocalProvider = {
    async authenticate(request: AuthRequest) {
      // `identity-local` supports the `"password"` method
      // exclusively. Anything else is `unsupported-method`.
      if (request.method !== "password") {
        return {
          tag: "err" as const,
          val: {
            tag: "unsupported-method" as const,
            val: `identity-local supports only method="password"; got ${JSON.stringify(request.method)}`,
          },
        };
      }
      // `payload` is opaque bytes packed by the provider SDK per the
      // WIT contract; here we accept both the raw JSON-encoded form
      // (a UTF-8 encoding of `{"username":"...","password":"..."}`)
      // AND the more ergonomic browser-side shape where the caller
      // built a `PasswordCredential`-style record and expects the
      // adapter to serialise it. `createLocalProvider().authenticate`
      // handles both.
      let creds: { username: string; password: string };
      try {
        const text = new TextDecoder().decode(
          Uint8Array.from(request.payload),
        );
        creds = JSON.parse(text) as { username: string; password: string };
        if (
          typeof creds.username !== "string" ||
          typeof creds.password !== "string"
        ) {
          throw new Error("payload missing username/password");
        }
      } catch (e) {
        return {
          tag: "err" as const,
          val: {
            tag: "invalid-credentials" as const,
            val: `unparseable payload: ${String(e)}`,
          },
        };
      }
      let resp: Response | undefined;
      let err: unknown;
      try {
        resp = await postJson("/identity/local/login", creds);
      } catch (e) {
        err = e;
      }
      const p = resp ? await parsePrincipalEnvelope(resp) : undefined;
      const result = mapLoginResponse(resp, p, err);
      if (result.tag === "ok") cache = result.val;
      return result;
    },

    currentPrincipal() {
      return cache;
    },

    async refresh() {
      // `identity-local` sessions are extended by the server on
      // access (the cookie's Max-Age is set at mint time; there's no
      // token to renew). `refresh` re-reads `/current` so callers
      // that want to detect a server-side revocation get a fresh
      // view. If `/current` reports `undefined`, the caller must
      // re-authenticate.
      let resp: Response | undefined;
      let err: unknown;
      try {
        resp = await getPath("/identity/local/current");
      } catch (e) {
        err = e;
      }
      if (err !== undefined || !resp) {
        return {
          tag: "err" as const,
          val: {
            tag: "provider-unavailable" as const,
            val: `fetch failed: ${String(err ?? "no response")}`,
          },
        };
      }
      if (resp.status === 204) {
        cache = undefined;
        return {
          tag: "err" as const,
          val: { tag: "not-authenticated" as const },
        };
      }
      const p = await parsePrincipalEnvelope(resp);
      if (!p) {
        return {
          tag: "err" as const,
          val: {
            tag: "internal" as const,
            val: "malformed principal envelope from /current",
          },
        };
      }
      cache = p;
      return { tag: "ok" as const, val: p };
    },

    async logout() {
      let resp: Response | undefined;
      let err: unknown;
      try {
        resp = await postJson("/identity/local/logout", {});
      } catch (e) {
        err = e;
      }
      // The route returns 204 on success. Any other status is either
      // idempotent OK (session already gone) or a provider outage.
      cache = undefined;
      if (err !== undefined) {
        return {
          tag: "err" as const,
          val: {
            tag: "provider-unavailable" as const,
            val: `fetch failed: ${String(err)}`,
          },
        };
      }
      if (!resp || !resp.ok) {
        // Non-2xx on logout is still treated as OK per the
        // `logout is idempotent` clause in identity.wit.
        return { tag: "ok" as const };
      }
      return { tag: "ok" as const };
    },

    async hydrate() {
      let resp: Response | undefined;
      try {
        resp = await getPath("/identity/local/current");
      } catch {
        return undefined;
      }
      const p = await parsePrincipalEnvelope(resp);
      cache = p;
      return p;
    },
  };

  return provider;
}

/**
 * Build an `AuthRequest` for `createLocalProvider().authenticate`.
 * Convenience so callers don't have to hand-pack the JSON payload
 * into a `number[]` themselves.
 */
export function passwordRequest(
  username: string,
  password: string,
): AuthRequest {
  const bytes = new TextEncoder().encode(
    JSON.stringify({ username, password }),
  );
  return {
    method: "password",
    payload: Array.from(bytes),
  };
}
