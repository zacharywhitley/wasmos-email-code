// @wasmos/auth — JS runtime for Vela's auth surface.
//
// See ./runtime.ts for the runtime commentary + ./provider.ts for
// the provider contract. This entry re-exports the public surface;
// __resetForTests is deliberately excluded from the barrel.

export {
  getPrincipal,
  getProvider,
  installAuth,
  require,
  subscribe,
  updatePrincipal,
  useAuth,
  __resetForTests,
} from "./runtime.js";
export type {
  AuthorizeOutcome,
  PresentationalDecision,
  UseAuthResult,
} from "./runtime.js";
export type {
  AuthorizationProvider,
  AuthProviderBundle,
  IdentityProvider,
} from "./provider.js";
export type {
  AuthError,
  AuthRequest,
  Authority,
  AuthorizationDecision,
  AuthorizationError,
  AuthorizationRequest,
  Caveat,
  ContextEntry,
  DelegationConstraints,
  Effect,
  Obligation,
  Principal,
  PrincipalClaim,
  PrincipalKind,
  Restriction,
} from "./types.js";
