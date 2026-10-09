----- MODULE FortuneCookieAuthzRequest_DoubleTerminal -----
(***************************************************************************)
(* Mutant: Cancel also fires on already-Allowed requests, overwriting the *)
(* allowed outcome with a cancellation. Violates both LIF-mono           *)
(* (allowed → cancelled is not a legal transition) and                     *)
(* OutcomeCorrespondence (cancelled with outcome = "allowed-outcome").   *)
(*                                                                         *)
(* Expected TLC behavior: OutcomeCorrespondence violation. The state       *)
(* becomes "cancelled" but outcome stays "allowed-outcome".                *)
(***************************************************************************)

EXTENDS Naturals, FiniteSets, TLC

CONSTANTS Requests, Callers, MaxVersion

VARIABLES state, outcome, version

vars == <<state, outcome, version>>

Base == INSTANCE FortuneCookieAuthzRequest

TypeOK                == Base!TypeOK
OutcomeCorrespondence == Base!OutcomeCorrespondence
Init                  == Base!Init

\* === MUTATION ============================================================
\* Buggy Cancel: no InWaiting precondition. Allowed → Cancelled permitted.
Cancel_Buggy(r, c) ==
    /\ r \in Requests
    /\ c \in Callers
    /\ state[r] \in {"waiting", "allowed", "denied"}   \* bug: should be waiting only
    /\ version[r] < MaxVersion
    /\ state'   = [state   EXCEPT ![r] = "cancelled"]
    /\ outcome' = outcome   \* bug: should also clear outcome
    /\ version' = [version EXCEPT ![r] = version[r] + 1]
\* === END MUTATION ========================================================

Next ==
    \/ \E r \in Requests, c \in Callers : Base!SubmitAllowed(r, c)
    \/ \E r \in Requests, c \in Callers : Base!SubmitDenied(r, c)
    \/ \E r \in Requests              : Base!Expire(r)
    \/ \E r \in Requests, c \in Callers : Cancel_Buggy(r, c)

Spec == Init /\ [][Next]_vars

Symmetry ==
    Permutations(Requests) \cup Permutations(Callers)

=============================================================================
