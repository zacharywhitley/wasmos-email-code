----- MODULE FortuneCookieDependencyGraph_TwoNodeCycle -----
(* Topology: 2-node cycle r0 <-> r1. Neither can reach Allowed under *)
(* NoAllowedInCycle; TLC checks the invariant is preserved.          *)

EXTENDS Naturals, FiniteSets, TLC

CONSTANTS Requests
VARIABLE state
vars == <<state>>

Edges == {<<"r0", "r1">>, <<"r1", "r0">>}
InitialDenied == {}

Base == INSTANCE FortuneCookieDependencyGraph

TypeOK            == Base!TypeOK
NoAllowedInCycle  == Base!NoAllowedInCycle
FailurePropagates == Base!FailurePropagates
Init              == Base!Init
Next              == Base!Next
Spec              == Base!Spec
Symmetry          == Base!Symmetry

=============================================================================
