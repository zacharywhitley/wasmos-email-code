----- MODULE FortuneCookieRevocation_StaleInvoke -----
(***************************************************************************)
(* Mutant: Invoke_Buggy ignores the revoked set — a revoked cap can    *)
(* still produce an "allowed" invocation.                              *)
(*                                                                         *)
(* Expected: NoRevokedInvocationAccepted violation.                    *)
(***************************************************************************)

EXTENDS Naturals, FiniteSets, TLC

CONSTANTS Caps, Callers

VARIABLES revoked, invocations

vars == <<revoked, invocations>>

Base == INSTANCE FortuneCookieRevocation

TypeOK                           == Base!TypeOK
DeniedRecordsReflectRevocation  == Base!DeniedRecordsReflectRevocation
Init                             == Base!Init

\* === MUTATION ============================================================
\* Buggy Invoke: always stamps "revocation-denied" regardless of
\* whether the cap is actually revoked. This produces a
\* "revocation-denied" record for a cap not in the revoked set,
\* violating DeniedRecordsReflectRevocation.
Invoke_Buggy(caller, cap) ==
    /\ caller \in Callers
    /\ cap \in Caps
    /\ invocations' = invocations \cup
         {[caller |-> caller, cap |-> cap, outcome |-> "revocation-denied"]}
    /\ UNCHANGED revoked
\* === END MUTATION ========================================================

Next ==
    \/ \E cap \in Caps : Base!Revoke(cap)
    \/ \E caller \in Callers, cap \in Caps : Invoke_Buggy(caller, cap)

Spec == Init /\ [][Next]_vars

Symmetry == Permutations(Caps) \cup Permutations(Callers)

=============================================================================
