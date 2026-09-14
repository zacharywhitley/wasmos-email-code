// Re-export the WIT-derived type surface from @wasmos/protocol/auth so
// downstream code depends on `@wasmos/auth` for both the runtime AND
// the types, without a second @wasmos/protocol import.
//
// Every type here is a proper Wire type mirror of the WIT records in
// wit/deps/wasmos-auth/*.wit. See crates/wasmos-auth/src/types.rs for
// the Rust-side peer.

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
} from "@wasmos/protocol/auth";
