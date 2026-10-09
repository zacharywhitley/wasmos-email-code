----- MODULE FortuneCookieDependencyGraph_Acyclic -----
(* Topology: linear chain r0 -> r1 -> r2. All three can reach Allowed *)
(* in dependency order.                                                *)

EXTENDS Naturals, FiniteSets, TLC

CONSTANTS Requests

VARIABLE state

vars == <<state>>

Edges == {<<"r0", "r1">>, <<"r1", "r2">>}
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
