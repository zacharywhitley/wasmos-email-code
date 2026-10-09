----- MODULE FortuneCookieDependencyGraph_InitFailure -----
(* Topology: r0 depends on r1; r1 is pre-Denied at Init. r0 must      *)
(* never reach Allowed — FailurePropagates holds.                     *)

EXTENDS Naturals, FiniteSets, TLC

CONSTANTS Requests
VARIABLE state
vars == <<state>>

Edges == {<<"r0", "r1">>}
InitialDenied == {"r1"}

Base == INSTANCE FortuneCookieDependencyGraph

TypeOK            == Base!TypeOK
NoAllowedInCycle  == Base!NoAllowedInCycle
FailurePropagates == Base!FailurePropagates
Init              == Base!Init
Next              == Base!Next
Spec              == Base!Spec
Symmetry          == Base!Symmetry

=============================================================================
