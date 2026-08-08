// @vela/auth-reactive — primary-role cell.
//
// `roleCell(runtime)` returns a `ReadonlyCell<string | null>`
// resolving to the current principal's primary role, or `null`
// when unauthenticated or no role claim is set.
//
// Claim-URI convention: the primary role is read from the
// `https://schemas.vela.dev/role` claim URI. The identity WIT
// (`wit/deps/wasmos-auth/identity.wit`) documents this same
// `https://schemas.vela.dev/<field>` URL pattern for standard Vela
// claim names. If your provider populates the role under a
// different URI, use `claimCell(runtime, "<your-uri>")` directly.
//
// "Primary role" — when a principal carries multiple `role` claim
// entries, the FIRST occurrence wins. This matches the WIT
// `principal-claim` shape (an ordered `list<principal-claim>`);
// providers order the list to signal priority. Applications
// needing a multi-role view iterate the principal's claims
// directly rather than through this helper.

import type { ReadonlyCell } from "@vela/reactive/graph";
import type { AuthRuntime } from "./principal-cell.js";
import type { ClaimCellHandle } from "./claim-cell.js";
import { claimCell } from "./claim-cell.js";

/**
 * The canonical Vela claim URI for "primary role." Exposed as a
 * named constant so downstream code that populates the claim on
 * the provider side references the same URI without a typo.
 */
export const VELA_ROLE_CLAIM_URI = "https://schemas.vela.dev/role";

/**
 * A `roleCell` handle. Structurally identical to `ClaimCellHandle`
 * — `roleCell(runtime)` is a `claimCell` pinned to the Vela role
 * URI, and the handle inherits the same dispose semantics.
 */
export type RoleCellHandle = ClaimCellHandle;

/**
 * Return a `ReadonlyCell<string | null>` tracking the current
 * principal's primary role. Convenience over
 * `claimCell(runtime, VELA_ROLE_CLAIM_URI)`.
 */
export function roleCell(runtime: AuthRuntime): RoleCellHandle {
  return claimCell(runtime, VELA_ROLE_CLAIM_URI);
}
