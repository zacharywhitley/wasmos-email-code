----- MODULE FortuneCookieAuthzRequest_TerminalReopening -----
(***************************************************************************)
(* Mutant: a buggy variant of fc-authz-store::set_state allows transition  *)
(* from a terminal state back to Waiting. Violates FC-0029 §17            *)
(* monotonicity.                                                           *)
(*                                                                         *)
(* Expected TLC behavior: OutcomeCorrespondence violation. Reopening a    *)
(* terminal request to Waiting leaves outcome at the old terminal value   *)
(* (e.g. "allowed-outcome"), so OutcomeCorrespondence fires on            *)
(* state[r] = "waiting" ∧ outcome[r] = "allowed-outcome".                 *)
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
\* Reopen: terminal -> waiting. outcome is left stale.
ReopenToWaiting(r, c) ==
    /\ r \in Requests
    /\ c \in Callers
    /\ state[r] \in {"allowed", "denied", "expired", "cancelled"}
    /\ version[r] < MaxVersion
    /\ state'   = [state   EXCEPT ![r] = "waiting"]
    /\ outcome' = outcome   \* bug: should be reset to "none" if transition were legal; it isn't
    /\ version' = [version EXCEPT ![r] = version[r] + 1]
\* === END MUTATION ========================================================

Next ==
    \/ \E r \in Requests, c \in Callers : Base!SubmitAllowed(r, c)
    \/ \E r \in Requests, c \in Callers : Base!SubmitDenied(r, c)
    \/ \E r \in Requests              : Base!Expire(r)
    \/ \E r \in Requests, c \in Callers : Base!Cancel(r, c)
    \/ \E r \in Requests, c \in Callers : ReopenToWaiting(r, c)

Spec == Init /\ [][Next]_vars

Symmetry ==
    Permutations(Requests) \cup Permutations(Callers)

=============================================================================
