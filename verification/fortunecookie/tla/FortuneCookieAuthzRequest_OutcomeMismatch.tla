----- MODULE FortuneCookieAuthzRequest_OutcomeMismatch -----
(***************************************************************************)
(* Mutant: SubmitAllowed stamps the state as "allowed" but leaves outcome *)
(* as "none" — the §46 (state ↔ outcome) correspondence rule from         *)
(* fc-authz-store/src/lib.rs lines 573–576 is skipped.                     *)
(*                                                                         *)
(* Expected TLC behavior: OutcomeCorrespondence violation on the first   *)
(* step that takes any request to "allowed" without setting outcome.      *)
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
\* Buggy SubmitAllowed: writes state but forgets outcome.
SubmitAllowed_Buggy(r, c) ==
    /\ r \in Requests
    /\ c \in Callers
    /\ state[r] = "waiting"
    /\ version[r] < MaxVersion
    /\ state'   = [state   EXCEPT ![r] = "allowed"]
    /\ outcome' = outcome   \* bug: should be "allowed-outcome"
    /\ version' = [version EXCEPT ![r] = version[r] + 1]
\* === END MUTATION ========================================================

Next ==
    \/ \E r \in Requests, c \in Callers : SubmitAllowed_Buggy(r, c)
    \/ \E r \in Requests, c \in Callers : Base!SubmitDenied(r, c)
    \/ \E r \in Requests              : Base!Expire(r)
    \/ \E r \in Requests, c \in Callers : Base!Cancel(r, c)

Spec == Init /\ [][Next]_vars

Symmetry ==
    Permutations(Requests) \cup Permutations(Callers)

=============================================================================
