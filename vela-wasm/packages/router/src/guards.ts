// @vela/router — pre-baked guards over the @vela/auth-reactive bridge.
//
// Two common guard shapes ship here so a caller doesn't have to
// hand-roll them:
//
//   requireAuthenticated(runtime, redirectTo?)
//     — allows when the runtime has a current principal, redirects
//       to `/login` (or the caller's alternative) otherwise.
//
//   requireRole(runtime, role, redirectTo?)
//     — allows when the current principal carries the named role
//       under the canonical Vela role claim URI; redirects
//       otherwise. Composes on top of `requireAuthenticated` —
//       unauthenticated ALWAYS fails (via the same redirect path).
//
// These live in a SEPARATE subpath (`@vela/router/guards`) that
// imports from `@vela/auth-reactive` only when actually loaded. The
// package barrel does NOT re-export them. Consequences:
//
//   - A page that never imports `@vela/router/guards` never pays for
//     `@vela/auth-reactive` in its bundle graph.
//   - `@vela/auth-reactive` is an OPTIONAL peer dep of `@vela/router`
//     — installing the router alone doesn't force auth-reactive into
//     `node_modules`.
//   - The router core has NO knowledge of authentication or claim
//     shape. That knowledge lives here, one subpath away, exactly
//     the same way `@vela/reactive` splits `bootstrap` from
//     `derive` / `effect` / `compute`.
//
// The runtime shape this consumes is deliberately the same
// `AuthRuntime` narrow contract `@vela/auth-reactive` exposes:
// `getPrincipal()` + `subscribe(fn)`. Guards don't SUBSCRIBE (they
// read on demand, per navigation), but keeping the type identical
// means a caller passes the same `runtime` handle they already have
// wired for `principalCell` / `roleCell`.

import type { AuthRuntime } from "@vela/auth-reactive";
import { VELA_ROLE_CLAIM_URI } from "@vela/auth-reactive/role-cell";
import type { GuardOutcome, RouteMatch } from "./types.js";

/**
 * Build a guard that requires an authenticated principal. Redirects
 * to `redirectTo` (default `/login`) when unauthenticated.
 *
 * The redirect URL carries the original `RouteMatch.url` as a
 * `?next=<encoded>` query param so a login screen can bounce the
 * user back after successful sign-in. Callers who don't want that
 * bounce can strip the query param on their `/login` route or use
 * a custom guard.
 */
export function requireAuthenticated(
  runtime: AuthRuntime,
  redirectTo = "/login",
): (match: RouteMatch) => GuardOutcome {
  return (match: RouteMatch): GuardOutcome => {
    const principal = runtime.getPrincipal();
    if (principal) return { kind: "allow" };
    return { kind: "redirect", to: withNext(redirectTo, match.url) };
  };
}

/**
 * Build a guard that requires the current principal to carry a
 * specific role under the canonical Vela role claim URI.
 * Unauthenticated OR wrong-role → redirect to `redirectTo` (default
 * `/login`).
 *
 * "Primary role" — when the principal carries multiple role claims,
 * the FIRST occurrence wins. Matches the `roleCell` convention in
 * `@vela/auth-reactive`. Applications needing multi-role logic
 * inspect `principal.claims` directly through a custom guard.
 */
export function requireRole(
  runtime: AuthRuntime,
  role: string,
  redirectTo = "/login",
): (match: RouteMatch) => GuardOutcome {
  return (match: RouteMatch): GuardOutcome => {
    const principal = runtime.getPrincipal();
    if (!principal) {
      return { kind: "redirect", to: withNext(redirectTo, match.url) };
    }
    const claims = principal.claims;
    if (!claims) {
      return {
        kind: "deny",
        reason: `principal ${principal.id} has no claims list`,
      };
    }
    for (const c of claims) {
      if (c.uri === VELA_ROLE_CLAIM_URI && c.value === role) {
        return { kind: "allow" };
      }
    }
    return {
      kind: "deny",
      reason: `principal ${principal.id} does not carry role '${role}'`,
    };
  };
}

/**
 * Append `?next=<encoded originalUrl>` to `redirectTo`, or merge
 * into its existing query string if it already has one.
 *
 * Keeps `redirectTo` verbatim otherwise — no attempt to normalize
 * slashes, decode/re-encode, or resolve against a base. The caller
 * decides the shape of their login route.
 */
function withNext(redirectTo: string, originalUrl: string): string {
  const sep = redirectTo.includes("?") ? "&" : "?";
  return `${redirectTo}${sep}next=${encodeURIComponent(originalUrl)}`;
}
