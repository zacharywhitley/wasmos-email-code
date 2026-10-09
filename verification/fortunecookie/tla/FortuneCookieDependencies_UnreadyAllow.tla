----- MODULE FortuneCookieDependencies_UnreadyAllow -----
(***************************************************************************)
(* Mutant: Allow_Buggy skips the AllReady guard — the manager commits   *)
(* the request to Allowed even when some requirement is unsatisfied.    *)
(*                                                                         *)
(* Expected TLC behavior: AllowOnlyWhenReady violation.                  *)
(***************************************************************************)

EXTENDS Naturals, FiniteSets, TLC

CONSTANTS Requests, Requirements, MaxVersion

VARIABLES state, outcome, version, satisfied, reqOf

vars == <<state, outcome, version, satisfied, reqOf>>

Base == INSTANCE FortuneCookieDependencies

TypeOK                == Base!TypeOK
OutcomeCorrespondence == Base!OutcomeCorrespondence
AllowOnlyWhenReady    == Base!AllowOnlyWhenReady
Init                  == Base!Init
AllReady(r)           == Base!AllReady(r)

\* === MUTATION ============================================================
Allow_Buggy(r) ==
    /\ r \in Requests
    /\ state[r] = "waiting"
    /\ version[r] < MaxVersion
    /\ state'   = [state   EXCEPT ![r] = "allowed"]
    /\ outcome' = [outcome EXCEPT ![r] = "allowed-outcome"]
    /\ version' = [version EXCEPT ![r] = version[r] + 1]
    /\ UNCHANGED <<satisfied, reqOf>>
\* === END MUTATION =========================================================

Next ==
    \/ \E q \in Requirements : Base!Satisfy(q)
    \/ \E r \in Requests : Allow_Buggy(r)
    \/ \E r \in Requests : Base!Deny(r)
    \/ \E r \in Requests : Base!Expire(r)
    \/ \E r \in Requests : Base!Cancel(r)

Spec == Init /\ [][Next]_vars

Symmetry ==
    Permutations(Requests) \cup Permutations(Requirements)

=============================================================================
