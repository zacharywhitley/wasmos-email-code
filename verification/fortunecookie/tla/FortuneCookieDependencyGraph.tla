---------- MODULE FortuneCookieDependencyGraph ----------
(***************************************************************************)
(* Inter-request dependency topology for FortuneCookie resolver chains.  *)
(*                                                                         *)
(* Base module. Topology-specific sub-modules EXTEND this one and define *)
(* the two constants: `Requests` and `Edges` (a set of 2-tuples).         *)
(*                                                                         *)
(* Invariants (DEP-002, DEP-003, DEP-004 from proposal §8.3):            *)
(*                                                                         *)
(*   NoAllowedInCycle — a request that Allowed has every direct         *)
(*   dependency Allowed. Transitively this forbids any Allowed inside   *)
(*   a dependency cycle.                                                   *)
(*                                                                         *)
(*   FailurePropagates — a request with any dependency in a             *)
(*   non-Allowed terminal state cannot itself be Allowed.                *)
(*                                                                         *)
(* Topology sub-modules:                                                 *)
(*   FortuneCookieDependencyGraph_Acyclic                                *)
(*   FortuneCookieDependencyGraph_TwoNodeCycle                           *)
(*   FortuneCookieDependencyGraph_ThreeNodeCycle                         *)
(*   FortuneCookieDependencyGraph_SharedDep                              *)
(*   FortuneCookieDependencyGraph_InitFailure                            *)
(***************************************************************************)

EXTENDS Naturals, FiniteSets, TLC

CONSTANTS
    Requests,          \* finite set of request ids
    Edges,             \* set of 2-tuples <<parent, child>>
    InitialDenied      \* set of requests pre-denied at Init

VARIABLE state

vars == <<state>>

States == {"waiting", "allowed", "denied", "expired", "cancelled"}
Terminal == {"allowed", "denied", "expired", "cancelled"}
NonAllowedTerminal == {"denied", "expired", "cancelled"}

TypeOK == state \in [Requests -> States]

DependenciesOf(r) == { e[2] : e \in { d \in Edges : d[1] = r } }

AllDepsAllowed(r) == \A c \in DependenciesOf(r) : state[c] = "allowed"

AnyDepNonAllowedTerminal(r) ==
    \E c \in DependenciesOf(r) : state[c] \in NonAllowedTerminal

Init ==
    state = [r \in Requests |-> IF r \in InitialDenied THEN "denied" ELSE "waiting"]

Allow(r) ==
    /\ r \in Requests
    /\ state[r] = "waiting"
    /\ AllDepsAllowed(r)
    /\ state' = [state EXCEPT ![r] = "allowed"]

Deny(r) ==
    /\ r \in Requests
    /\ state[r] = "waiting"
    /\ state' = [state EXCEPT ![r] = "denied"]

Expire(r) ==
    /\ r \in Requests
    /\ state[r] = "waiting"
    /\ state' = [state EXCEPT ![r] = "expired"]

Cancel(r) ==
    /\ r \in Requests
    /\ state[r] = "waiting"
    /\ state' = [state EXCEPT ![r] = "cancelled"]

Next ==
    \/ \E r \in Requests : Allow(r)
    \/ \E r \in Requests : Deny(r)
    \/ \E r \in Requests : Expire(r)
    \/ \E r \in Requests : Cancel(r)

NoAllowedInCycle ==
    \A r \in Requests : state[r] = "allowed" => AllDepsAllowed(r)

FailurePropagates ==
    \A r \in Requests :
        AnyDepNonAllowedTerminal(r) => state[r] # "allowed"

Spec == Init /\ [][Next]_vars

Symmetry == Permutations(Requests)

=============================================================================
