// @vela/authz-dev — in-process authorization provider.
//
// Ships alongside @wasmos/auth as the Phase-1 sibling of the D-013
// AllowAll capability checker for the route/component/state/data
// boundaries. Permissive-by-default per
// docs/vela-fortunecookie-integration.md §"An in-process development
// provider"; optional caller-supplied policy via `withPolicy(policyFn)`
// returns a `DenialReason`-shaped refusal.
//
// Not appropriate for production — the WIT `authority` doc-comment
// notes providers SHOULD refuse to issue non-expiring or
// audience-unbound grants outside the dev provider, and this one
// does neither. Applications that need a stronger provider swap in
// @vela/authz-fortunecookie (Phase-2) via the same
// `installAuth({ provider })` call.

export {
  createDevProvider,
  withPolicy,
} from "./provider.js";
export type {
  DenialReason,
  DevPolicyContext,
  DevPolicyDecision,
  DevPolicyFn,
  DevProvider,
} from "./provider.js";
