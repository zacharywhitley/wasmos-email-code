// @vela/dashboard — role-gate evaluator.
//
// Turns a list of `CompiledAuthorization` records + a current
// principal into a boolean "may this panel mount?" verdict. Pure
// function; reactive plumbing lives in host.ts.
//
// Semantics (mirrors D-017's caveat AND-of-caveats behaviour, per
// `docs/viz-ir/dashboards.md §Composition with the D-017 policy DSL`):
//
//   - Empty authorization list — no gates → ALLOW.
//   - Unauthenticated principal + any authorization list → DENY.
//     (Fail-closed. A missing principal is the strongest possible
//     signal that no role-based decision can be made in the
//     principal's favour.)
//   - Every clause in the list must pass. Within one clause, the
//     principal's PRIMARY role (per D-017 / role-cell convention:
//     the first `role` claim on the principal) must be a member of
//     the clause's `roles` set.
//
// The primary-role convention mirrors `@vela/auth-reactive`'s
// `roleCell` — a principal carrying multiple `role` claims uses the
// FIRST occurrence for gating decisions. A dashboard needing multi-
// role logic writes a custom gate on top of this pure function.

import type { CompiledAuthorization } from "@wasmos/visualization-ir";
import type { Principal } from "@wasmos/auth";

/** The canonical Vela claim URI for "primary role" — matches
 * `@vela/auth-reactive`'s `VELA_ROLE_CLAIM_URI` verbatim. Kept as a
 * local constant so this module does not depend on
 * `@vela/auth-reactive` (`AuthRuntime` is a peer dep; this pure
 * predicate must be usable in an SSR pass that never touches auth
 * subscriptions). */
export const VELA_ROLE_CLAIM_URI = "https://schemas.vela.dev/role";

/**
 * Return `true` iff `principal` satisfies EVERY authorization
 * clause in `authorization`. An empty list is always satisfied; a
 * `null` / `undefined` principal never satisfies a non-empty list.
 */
export function principalSatisfies(
  principal: Principal | null | undefined,
  authorization: ReadonlyArray<CompiledAuthorization>,
): boolean {
  if (authorization.length === 0) return true;
  if (!principal) return false;
  const primaryRole = primaryRoleOf(principal);
  if (primaryRole === null) return false;
  for (const clause of authorization) {
    if (!clause.roles.includes(primaryRole)) return false;
  }
  return true;
}

/**
 * Extract the primary role from a principal — the FIRST `role` claim
 * on the principal's `claims` list, or `null` when no such claim is
 * present. Matches `@vela/auth-reactive/role-cell`'s convention.
 *
 * Exposed so a caller doing its own gating can share the primary-
 * role definition without reimplementing the claim walk.
 */
export function primaryRoleOf(principal: Principal): string | null {
  const claims = principal.claims;
  if (!claims) return null;
  for (const c of claims) {
    if (c.uri === VELA_ROLE_CLAIM_URI) return c.value;
  }
  return null;
}
