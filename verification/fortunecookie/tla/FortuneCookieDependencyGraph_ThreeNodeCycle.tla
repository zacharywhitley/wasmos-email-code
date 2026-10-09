----- MODULE FortuneCookieDependencyGraph_ThreeNodeCycle -----
(* Topology: 3-node cycle r0 -> r1 -> r2 -> r0. *)

EXTENDS Naturals, FiniteSets, TLC

CONSTANTS Requests
VARIABLE state
vars == <<state>>

Edges == {<<"r0", "r1">>, <<"r1", "r2">>, <<"r2", "r0">>}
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
