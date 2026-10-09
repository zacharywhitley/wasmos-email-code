----- MODULE FortuneCookieDependencyGraph_SharedDep -----
(* Topology: r0 -> r2 and r1 -> r2 (shared child). r2 commits once; *)
(* both parents see the same Allowed child.                          *)

EXTENDS Naturals, FiniteSets, TLC

CONSTANTS Requests
VARIABLE state
vars == <<state>>

Edges == {<<"r0", "r2">>, <<"r1", "r2">>}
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
