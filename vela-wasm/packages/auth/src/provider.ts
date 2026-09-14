// Provider contract — the JS-side shape any @vela/authz-* provider
// implements. Mirrors `wasmos:auth/authorization-provider` +
// `wasmos:auth/identity` from wit/deps/wasmos-auth/*.wit.
//
// Providers are async (fetch to a session store, upstream policy call);
// callers that only need synchronous browser-side presentational checks
// use the `require()` gate in ./runtime, which caches decisions in the
// state store the middleware seeded.

import type {
  AuthorizationDecision,
  AuthorizationError,
  AuthorizationRequest,
  AuthRequest,
  AuthError,
  Authority,
  Principal,
  Restriction,
} from "./types.js";

/** JS-side counterpart to `wasmos:auth/identity` (see identity.wit). */
export interface IdentityProvider {
  /** Begin an authentication flow. */
  authenticate(
    request: AuthRequest,
  ): Promise<{ tag: "ok"; val: Principal } | { tag: "err"; val: AuthError }>;

  /**
   * Return the caller's current principal, or `undefined` if
   * unauthenticated. MUST NOT drive I/O — the wire-level identity
   * lookup is server-side; this reads the state the runtime seeded.
   */
  currentPrincipal(): Principal | undefined;

  /** Refresh the current principal's credential. */
  refresh(): Promise<
    { tag: "ok"; val: Principal } | { tag: "err"; val: AuthError }
  >;

  /** End the current principal's session. Idempotent. */
  logout(): Promise<{ tag: "ok" } | { tag: "err"; val: AuthError }>;
}

/**
 * JS-side counterpart to `wasmos:auth/authorization-provider` (see
 * authorization-provider.wit). Every provider (`@vela/authz-dev`,
 * `@vela/authz-fortunecookie`, custom) implements this shape.
 *
 * Provider methods return `{tag:"ok",val:...} | {tag:"err",val:...}`
 * — the same envelope the generated WIT bindings produce — so a
 * caller can pattern-match without adapting between styles.
 */
export interface AuthorizationProvider {
  /**
   * Decide whether `request.principal` may perform `request.action`
   * on `request.resource` in the given `request.context`. Returns
   * the full decision (allow/deny + policy id + reason + obligations
   * + any derived grant) or an error when a decision could not be
   * reached.
   *
   * Per D-015 §"Enforcement at every boundary" the authoritative
   * decision happens at the protected server-side boundary; a
   * browser-side `allow` MUST NOT be treated as the authoritative
   * decision.
   */
  authorize(
    request: AuthorizationRequest,
  ): Promise<
    | { tag: "ok"; val: AuthorizationDecision }
    | { tag: "err"; val: AuthorizationError }
  >;

  /**
   * Mint a narrower grant from `authority` under `restriction`. The
   * provider verifies every present field of `restriction` is a
   * proper narrowing of the source before issuing.
   */
  derive(
    authority: Authority,
    restriction: Restriction,
  ): Promise<
    | { tag: "ok"; val: Authority }
    | { tag: "err"; val: AuthorizationError }
  >;
}

/**
 * Bundle a caller-installed provider carries. Passing both the
 * identity + authorization provider together lets `installAuth()`
 * wire both accessor surfaces (`useAuth()` reads identity;
 * `require()` calls authorization) from a single call. Callers that
 * only need authorization (an unauthenticated public app that still
 * evaluates policy) pass `identity: undefined`.
 */
export interface AuthProviderBundle {
  identity?: IdentityProvider;
  authorization: AuthorizationProvider;
}
