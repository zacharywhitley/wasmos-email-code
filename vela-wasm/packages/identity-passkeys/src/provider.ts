// The @vela/identity-passkeys IdentityProvider.
//
// Mirrors — deliberately — the shape of the sibling `identity-passkeys`
// Rust crate's `PasskeyAdapter::project()`. Both sides project the
// same passkey-server `Principal` shape onto the same WIT
// `principal` type. Any divergence between the two projections would
// break the promise D-015 makes: a passkey-authenticated browser
// session and a passkey-authenticated server-side handler see the
// SAME `PrincipalRecord` shape.
//
// # Ceremony split
//
// WebAuthn has two flows — registration and assertion. The `authenticate`
// call on `IdentityProvider` is auth-time only (per the WIT
// interface's doc-comment on `identity.authenticate`), so registration
// gets its own top-level `register()` helper on the returned
// provider. Callers that need to enroll a passkey (add-passkey UI, a
// fresh account setup) call `register()`; the sign-in path is
// `authenticate({method:"passkey", payload})`.
//
// # Wire boundary
//
// The provider does not implement WebAuthn — it drives
// `navigator.credentials.{create,get}` and POSTs the results to the
// server-side passkey routes (mounted by
// `crate::install_passkeys` from the sibling Rust crate at
// `/identity/passkeys/*`). The server is authoritative on the
// resulting `Principal`; the provider echoes it back.

import type {
  AuthError,
  AuthRequest,
  IdentityProvider,
  Principal,
} from "@wasmos/auth";

import { decodeChallenge, encodeCredential } from "./encoding.js";

/**
 * Config the caller passes into [`createPasskeyProvider`]. All fields
 * are required — the defaults live on the server, not here, because
 * the browser client has no way to guess the RP id or the mount path
 * without asking the server.
 */
export interface PasskeyProviderConfig {
  /**
   * The RP id the server was configured with (matches
   * `PasskeyConfig.rp_id` on the Rust side). Not sent on the wire —
   * kept only so the projected `Principal.issuer` matches the
   * server's `"passkeys:{rp_id}"` stamp for callers that build a
   * client-side principal record before the first server hop
   * completes.
   */
  rpId: string;
  /**
   * The base path the passkey routes are mounted at. Defaults to
   * `"/identity/passkeys"` — the mount `crate::install_passkeys`
   * uses. Override if the deployment nests routes deeper.
   */
  mountPath?: string;
  /**
   * `fetch`-compatible transport. Defaults to `globalThis.fetch`;
   * pinned so tests can substitute a mock without polluting the
   * global.
   */
  fetch?: typeof fetch;
  /**
   * `navigator.credentials`-compatible browser API. Defaults to
   * `globalThis.navigator.credentials`; pinned so tests can
   * substitute a `SoftPasskey`-shaped mock.
   */
  credentials?: CredentialsContainer;
}

/**
 * Request shape the caller passes to [`PasskeyProvider.register`]. The
 * username is echoed by the server side into
 * `passkey_server::PrincipalId`; a stable id from your identity
 * system is preferable to a display name over the long haul.
 */
export interface RegisterRequest {
  username: string;
}

/**
 * The provider surface. Extends the `@wasmos/auth` `IdentityProvider`
 * contract (mirroring the `wasmos:auth/identity` WIT interface) with
 * a passkey-only `register` helper. See the module docstring for why
 * `register` is not folded into `authenticate`.
 */
export interface PasskeyProvider extends IdentityProvider {
  /**
   * Enroll a new passkey. Runs the two-step WebAuthn registration
   * ceremony against `/identity/passkeys/register/{begin,finish}`.
   * Returns `{tag:"ok"}` on success or `{tag:"err", val: AuthError}`
   * on any failure — network, wire, WebAuthn, or server-side
   * verification.
   *
   * NOT idempotent — every call registers a fresh credential and
   * MUST be gated behind an authenticated / consenting user gesture.
   * A downstream deployment that wants "one credential per user"
   * enforces that in the passkey-server backend via
   * `SessionBackend`, not here.
   */
  register(
    request: RegisterRequest,
  ): Promise<{ tag: "ok" } | { tag: "err"; val: AuthError }>;
}

/**
 * Build a fresh passkey provider. Every call yields an independent
 * provider — the module-level `installAuth({ provider })` picks the
 * most-recently-registered one, so a `vela dev --as <name>` swap
 * still works via a fresh `installAuth` call.
 */
export function createPasskeyProvider(
  cfg: PasskeyProviderConfig,
): PasskeyProvider {
  // Snapshot config at build time so tests can rebuild with a fresh
  // fetch mock without accidentally seeing the previous run's.
  const mountPath = cfg.mountPath ?? "/identity/passkeys";
  const doFetch =
    cfg.fetch ??
    (globalThis.fetch as typeof fetch | undefined) ??
    ((): never => {
      throw new Error(
        "createPasskeyProvider: no fetch available (pass cfg.fetch or run in an environment with globalThis.fetch)",
      );
    });
  const credentials =
    cfg.credentials ?? globalThis.navigator?.credentials;

  let current: Principal | undefined;

  async function register(
    request: RegisterRequest,
  ): Promise<{ tag: "ok" } | { tag: "err"; val: AuthError }> {
    if (!credentials) {
      return {
        tag: "err",
        val: {
          tag: "unsupported-method",
          val: "navigator.credentials unavailable — pass cfg.credentials or run in a WebAuthn-capable browser",
        },
      };
    }
    try {
      // /register/begin returns { reg_challenge_id, challenge }.
      const beginResp = await postJson(doFetch, `${mountPath}/register/begin`, {
        username: request.username,
      });
      if (!beginResp.ok) {
        return {
          tag: "err",
          val: {
            tag: "provider-unavailable",
            val: `register/begin: HTTP ${beginResp.status}`,
          },
        };
      }
      const begin = (await beginResp.json()) as {
        reg_challenge_id: string;
        challenge: unknown;
      };
      const decoded = decodeChallenge(begin.challenge as object);
      // eslint-disable-next-line @typescript-eslint/no-explicit-any -- WebAuthn shape.
      const publicKey = (decoded as any).publicKey ?? decoded;
      const cred = (await credentials.create({
        publicKey,
      })) as PublicKeyCredential | null;
      if (!cred) {
        return {
          tag: "err",
          val: {
            tag: "invalid-credentials",
            val: "navigator.credentials.create returned null",
          },
        };
      }
      const finishResp = await postJson(
        doFetch,
        `${mountPath}/register/finish`,
        {
          reg_challenge_id: begin.reg_challenge_id,
          credential: encodeCredential(cred),
        },
      );
      if (!finishResp.ok) {
        return {
          tag: "err",
          val: {
            tag: "invalid-credentials",
            val: `register/finish: HTTP ${finishResp.status}`,
          },
        };
      }
      return { tag: "ok" };
    } catch (e) {
      return {
        tag: "err",
        val: { tag: "internal", val: describeError(e) },
      };
    }
  }

  async function authenticate(
    request: AuthRequest,
  ): Promise<{ tag: "ok"; val: Principal } | { tag: "err"; val: AuthError }> {
    if (request.method !== "passkey") {
      return {
        tag: "err",
        val: {
          tag: "unsupported-method",
          val: `identity-passkeys handles method="passkey" only; got ${JSON.stringify(request.method)}`,
        },
      };
    }
    if (!credentials) {
      return {
        tag: "err",
        val: {
          tag: "unsupported-method",
          val: "navigator.credentials unavailable — pass cfg.credentials or run in a WebAuthn-capable browser",
        },
      };
    }
    // The payload wraps a JSON body `{ username: string }` as UTF-8
    // bytes — the AuthRequest wire shape is `list<u8>`, and the JS
    // consumer packs the username via TextEncoder before calling.
    let username: string;
    try {
      const bytes = new Uint8Array(request.payload);
      const decoded = new TextDecoder().decode(bytes);
      const parsed = JSON.parse(decoded) as { username?: unknown };
      if (typeof parsed.username !== "string") {
        return {
          tag: "err",
          val: {
            tag: "invalid-credentials",
            val: "authenticate: payload missing string 'username'",
          },
        };
      }
      username = parsed.username;
    } catch (e) {
      return {
        tag: "err",
        val: {
          tag: "invalid-credentials",
          val: `authenticate: payload not JSON-decodable: ${describeError(e)}`,
        },
      };
    }
    try {
      const beginResp = await postJson(doFetch, `${mountPath}/assert/begin`, {
        username,
      });
      if (beginResp.status === 404) {
        return {
          tag: "err",
          val: { tag: "unknown-principal", val: username },
        };
      }
      if (!beginResp.ok) {
        return {
          tag: "err",
          val: {
            tag: "provider-unavailable",
            val: `assert/begin: HTTP ${beginResp.status}`,
          },
        };
      }
      const begin = (await beginResp.json()) as {
        auth_challenge_id: string;
        challenge: unknown;
      };
      const decoded = decodeChallenge(begin.challenge as object);
      // eslint-disable-next-line @typescript-eslint/no-explicit-any -- WebAuthn shape.
      const publicKey = (decoded as any).publicKey ?? decoded;
      const cred = (await credentials.get({
        publicKey,
      })) as PublicKeyCredential | null;
      if (!cred) {
        return {
          tag: "err",
          val: {
            tag: "invalid-credentials",
            val: "navigator.credentials.get returned null",
          },
        };
      }
      const finishResp = await postJson(
        doFetch,
        `${mountPath}/assert/finish`,
        {
          auth_challenge_id: begin.auth_challenge_id,
          credential: encodeCredential(cred),
        },
      );
      if (finishResp.status === 401) {
        return {
          tag: "err",
          val: {
            tag: "invalid-credentials",
            val: "assert/finish: assertion did not verify",
          },
        };
      }
      if (!finishResp.ok) {
        return {
          tag: "err",
          val: {
            tag: "provider-unavailable",
            val: `assert/finish: HTTP ${finishResp.status}`,
          },
        };
      }
      const finish = (await finishResp.json()) as {
        session_token: string;
        expires_at_ms: number;
        principal_id: string;
      };
      // Build the JS-side Principal mirror of the Rust-side
      // projection. `crate::mapping::project_principal` (Rust) and
      // this block MUST produce identical shapes for the same
      // upstream fields — the D-015 promise is that a browser
      // session and a server handler both see the SAME PrincipalRecord.
      const principal: Principal = {
        id: finish.principal_id,
        kind: { tag: "human-user" },
        issuer: `passkeys:${cfg.rpId}`,
        claims: [
          {
            uri: "session_expires_at_ms",
            value: String(finish.expires_at_ms),
          },
          // The finish response does not echo the credential id
          // (passkey-server hides it inside the mint call); a
          // downstream refresh via `refresh()` re-fetches the
          // principal from the server which does have it.
        ],
      };
      current = principal;
      return { tag: "ok", val: principal };
    } catch (e) {
      return {
        tag: "err",
        val: { tag: "internal", val: describeError(e) },
      };
    }
  }

  function currentPrincipal(): Principal | undefined {
    return current;
  }

  async function refresh(): Promise<
    { tag: "ok"; val: Principal } | { tag: "err"; val: AuthError }
  > {
    // The passkey ceremony is not refreshable — the server-side
    // session TTL is the authority. Return the current principal
    // unchanged when there is one (idempotent per the WIT interface's
    // `refresh` doc-comment) or `not-authenticated` otherwise.
    if (current) return { tag: "ok", val: current };
    return { tag: "err", val: { tag: "not-authenticated" } };
  }

  async function logout(): Promise<
    { tag: "ok" } | { tag: "err"; val: AuthError }
  > {
    // Passkey sessions are cookie-carried; the server-side
    // revocation lives on the Vela `SessionStore` behind
    // /identity/passkeys — a downstream deployment that ships a
    // `/logout` route revokes there. Idempotent from the WIT
    // interface's perspective: even without a session we return
    // `{tag:"ok"}`.
    current = undefined;
    return { tag: "ok" };
  }

  return {
    register,
    authenticate,
    currentPrincipal,
    refresh,
    logout,
  };
}

async function postJson(
  doFetch: typeof fetch,
  url: string,
  body: unknown,
): Promise<Response> {
  return doFetch(url, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(body),
    credentials: "include",
  });
}

function describeError(e: unknown): string {
  if (e instanceof Error) return `${e.name}: ${e.message}`;
  return String(e);
}
